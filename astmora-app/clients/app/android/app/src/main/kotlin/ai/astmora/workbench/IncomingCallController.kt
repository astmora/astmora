package ai.astmora.workbench

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Person
import android.content.Context
import android.content.Intent
import android.graphics.drawable.Icon
import android.media.AudioAttributes
import android.media.AudioManager
import android.media.Ringtone
import android.media.RingtoneManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.provider.Settings
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

data class IncomingVoiceCall(
    val callId: String,
    val kind: String = "hub", // "hub" | "group"
    val agentId: String,
    val agentName: String,
    val sessionId: String,
    val reason: String,
    val openingLine: String,
    val urgency: String = "normal",
    val groupId: String = "",
    val groupName: String = "",
    val roomId: String = "",
    val participantCount: Int = 0,
    val receivedAtMs: Long = System.currentTimeMillis(),
) {
    val isUrgent: Boolean
        get() = urgency.equals("urgent", ignoreCase = true)

    val isGroupCall: Boolean
        get() = kind.equals("group", ignoreCase = true) && groupId.isNotBlank()
}

/**
 * Coordinates proactive incoming voice calls pushed from Astmora Server (`type = "voice_call"`):
 * - Plays native phone ringtone + vibration pattern
 * - Posts an Android CallStyle + FullScreenIntent notification (works on lock screen & background)
 * - Launches [IncomingCallActivity] and syncs answer/decline state across all devices
 */
object IncomingCallController {
    private const val TAG = "AstmoraIncomingCall"
    const val CHANNEL_ID = "astmora_incoming_call_v1"
    const val NOTIFICATION_ID = 0x4100_0001
    const val ACTION_ANSWER_CALL = "ai.astmora.workbench.ACTION_ANSWER_VOICE_CALL"
    const val ACTION_DECLINE_CALL = "ai.astmora.workbench.ACTION_DECLINE_VOICE_CALL"

    const val EXTRA_CALL_ID = "call_id"
    const val EXTRA_AGENT_ID = "reply_agent"
    const val EXTRA_AGENT_NAME = "agent_name"
    const val EXTRA_SESSION_ID = "reply_session"
    const val EXTRA_REASON = "call_reason"
    const val EXTRA_OPENING_LINE = "opening_line"
    const val EXTRA_URGENCY = "call_urgency"
    const val EXTRA_CALL_KIND = "call_kind"
    const val EXTRA_GROUP_ID = "group_id"
    const val EXTRA_GROUP_NAME = "group_name"
    const val EXTRA_ROOM_ID = "room_id"
    const val EXTRA_PARTICIPANT_COUNT = "participant_count"

    private const val FAILSAFE_RING_TIMEOUT_MS = 65_000L

    private val lock = Any()
    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    private val _activeCall = MutableStateFlow<IncomingVoiceCall?>(null)
    val activeCall: StateFlow<IncomingVoiceCall?> = _activeCall.asStateFlow()

    private var activeRingtone: Ringtone? = null
    private var activeVibrator: Vibrator? = null
    private var failsafeRunnable: Runnable? = null

    @JvmStatic
    fun handleWebSocketEvent(
        context: Context,
        event: String,
        callId: String,
        agentId: String,
        agentName: String,
        sessionId: String,
        reason: String,
        openingLine: String,
        urgency: String,
        kind: String = "hub",
        groupId: String = "",
        groupName: String = "",
        roomId: String = "",
        participantCount: Int = 0,
    ) {
        val cleanEvent = event.trim().lowercase()
        val cleanCallId = callId.trim()
        if (cleanCallId.isEmpty()) return

        when (cleanEvent) {
            "ringing" -> {
                val cleanKind = kind.trim().ifEmpty { "hub" }
                val cleanGroupName = groupName.trim().ifEmpty { agentName.trim() }
                val call = IncomingVoiceCall(
                    callId = cleanCallId,
                    kind = cleanKind,
                    agentId = agentId.trim().ifEmpty { INTELLIGENCE_HUB_AGENT_ID },
                    agentName = if (cleanKind.equals("group", ignoreCase = true)) {
                        cleanGroupName.ifEmpty { "群语音通话" }
                    } else {
                        agentName.trim().ifEmpty { "智能中枢" }
                    },
                    sessionId = sessionId.trim().ifEmpty { "main" },
                    reason = reason.trim().ifEmpty {
                        if (cleanKind.equals("group", ignoreCase = true)) "邀请你加入群语音通话" else "智能中枢主动来电"
                    },
                    openingLine = openingLine.trim(),
                    urgency = urgency.trim().ifEmpty { "normal" },
                    groupId = groupId.trim(),
                    groupName = cleanGroupName,
                    roomId = roomId.trim(),
                    participantCount = participantCount,
                )
                onIncomingCall(context.applicationContext, call)
            }
            "answered", "declined", "cancelled", "missed" -> {
                dismissCall(context.applicationContext, cleanCallId)
            }
        }
    }

    fun onIncomingCall(context: Context, call: IncomingVoiceCall) {
        val appCtx = context.applicationContext
        synchronized(lock) {
            val existing = _activeCall.value
            if (existing?.callId == call.callId) return
            stopRingingLocked()
            _activeCall.value = call
            startRingingLocked(appCtx, call.isUrgent)
            scheduleFailsafeLocked(appCtx, call.callId)
        }

        ensureCallNotificationChannel(appCtx)
        postIncomingCallNotification(appCtx, call)

        // When the app is foreground or overlay permission is granted, launch the full-screen call screen directly
        val canDirectLaunch = AstmoraBridgeService.isUserViewingApp(appCtx) ||
            Settings.canDrawOverlays(appCtx)
        if (canDirectLaunch) {
            runCatching {
                appCtx.startActivity(buildFullScreenCallIntent(appCtx, call))
            }.onFailure { err ->
                Log.w(TAG, "Direct IncomingCallActivity launch deferred to fullScreenIntent", err)
            }
        }
    }

    fun answerCall(context: Context, call: IncomingVoiceCall) {
        val appCtx = context.applicationContext
        dismissCall(appCtx, call.callId)

        ioScope.launch {
            runCatching {
                WorkbenchApi.respondVoiceCall(call.callId, action = "answer", resolvedBy = "android")
            }.onFailure { err ->
                Log.w(TAG, "respondVoiceCall(answer) failed: ${err.message}")
            }
        }

        val openMain = Intent(appCtx, MainActivity::class.java).apply {
            action = Intent.ACTION_VIEW
            addFlags(
                Intent.FLAG_ACTIVITY_NEW_TASK or
                    Intent.FLAG_ACTIVITY_CLEAR_TOP or
                    Intent.FLAG_ACTIVITY_SINGLE_TOP,
            )
            if (call.isGroupCall) {
                putExtra("open_group_voice_call", true)
                putExtra(EXTRA_GROUP_ID, call.groupId)
                putExtra(EXTRA_GROUP_NAME, call.groupName.ifBlank { call.agentName })
                putExtra(EXTRA_CALL_ID, call.callId)
            } else {
                putExtra("open_voice_call", true)
                putExtra(EXTRA_AGENT_ID, call.agentId)
                putExtra(EXTRA_SESSION_ID, call.sessionId)
                putExtra(EXTRA_CALL_ID, call.callId)
                putExtra(EXTRA_OPENING_LINE, call.openingLine)
                putExtra(EXTRA_AGENT_NAME, call.agentName)
            }
        }
        runCatching {
            appCtx.startActivity(openMain)
        }.onFailure { err ->
            Log.e(TAG, "Failed to open MainActivity for answered voice call", err)
        }
    }

    fun declineCall(context: Context, callId: String) {
        val appCtx = context.applicationContext
        dismissCall(appCtx, callId)
        if (callId.isBlank()) return
        ioScope.launch {
            runCatching {
                WorkbenchApi.respondVoiceCall(callId, action = "decline", resolvedBy = "android")
            }.onFailure { err ->
                Log.w(TAG, "respondVoiceCall(decline) failed: ${err.message}")
            }
        }
    }

    fun dismissCall(context: Context, callId: String? = null) {
        val appCtx = context.applicationContext
        synchronized(lock) {
            val current = _activeCall.value
            if (callId != null && current != null && current.callId != callId) {
                return
            }
            _activeCall.value = null
            stopRingingLocked()
        }
        cancelNotification(appCtx)
    }

    fun buildFullScreenCallIntent(context: Context, call: IncomingVoiceCall): Intent {
        return Intent(context, IncomingCallActivity::class.java).apply {
            action = Intent.ACTION_VIEW
            addFlags(
                Intent.FLAG_ACTIVITY_NEW_TASK or
                    Intent.FLAG_ACTIVITY_SINGLE_TOP or
                    Intent.FLAG_ACTIVITY_CLEAR_TOP,
            )
            putExtra(EXTRA_CALL_ID, call.callId)
            putExtra(EXTRA_CALL_KIND, call.kind)
            putExtra(EXTRA_AGENT_ID, call.agentId)
            putExtra(EXTRA_AGENT_NAME, call.agentName)
            putExtra(EXTRA_SESSION_ID, call.sessionId)
            putExtra(EXTRA_REASON, call.reason)
            putExtra(EXTRA_OPENING_LINE, call.openingLine)
            putExtra(EXTRA_URGENCY, call.urgency)
            putExtra(EXTRA_GROUP_ID, call.groupId)
            putExtra(EXTRA_GROUP_NAME, call.groupName)
            putExtra(EXTRA_ROOM_ID, call.roomId)
            putExtra(EXTRA_PARTICIPANT_COUNT, call.participantCount)
        }
    }

    internal fun parseCallFromIntent(intent: Intent?): IncomingVoiceCall? {
        if (intent == null) return null
        val callId = intent.getStringExtra(EXTRA_CALL_ID)?.trim().orEmpty()
        if (callId.isEmpty()) return null
        val kind = intent.getStringExtra(EXTRA_CALL_KIND)?.trim().orEmpty().ifEmpty { "hub" }
        val groupName = intent.getStringExtra(EXTRA_GROUP_NAME)?.trim().orEmpty()
        return IncomingVoiceCall(
            callId = callId,
            kind = kind,
            agentId = intent.getStringExtra(EXTRA_AGENT_ID)?.trim().orEmpty()
                .ifEmpty { INTELLIGENCE_HUB_AGENT_ID },
            agentName = intent.getStringExtra(EXTRA_AGENT_NAME)?.trim().orEmpty()
                .ifEmpty { groupName.ifEmpty { "智能中枢" } },
            sessionId = intent.getStringExtra(EXTRA_SESSION_ID)?.trim().orEmpty()
                .ifEmpty { "main" },
            reason = intent.getStringExtra(EXTRA_REASON)?.trim().orEmpty()
                .ifEmpty { if (kind == "group") "邀请你加入群语音通话" else "智能中枢主动来电" },
            openingLine = intent.getStringExtra(EXTRA_OPENING_LINE)?.trim().orEmpty(),
            urgency = intent.getStringExtra(EXTRA_URGENCY)?.trim().orEmpty()
                .ifEmpty { "normal" },
            groupId = intent.getStringExtra(EXTRA_GROUP_ID)?.trim().orEmpty(),
            groupName = groupName,
            roomId = intent.getStringExtra(EXTRA_ROOM_ID)?.trim().orEmpty(),
            participantCount = intent.getIntExtra(EXTRA_PARTICIPANT_COUNT, 0),
        )
    }

    private fun ensureCallNotificationChannel(context: Context) {
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        val existing = manager.getNotificationChannel(CHANNEL_ID)
        if (existing != null) return
        val channel = NotificationChannel(
            CHANNEL_ID,
            "智能中枢语音来电",
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = "智能中枢主动发起实时语音来电时的全屏提醒与振铃"
            lockscreenVisibility = Notification.VISIBILITY_PUBLIC
            setBypassDnd(true)
            enableVibration(true)
            // Sound is controlled explicitly by RingtoneManager so it loops & stops deterministically
            setSound(null, null)
        }
        manager.createNotificationChannel(channel)
    }

    private fun postIncomingCallNotification(context: Context, call: IncomingVoiceCall) {
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        if (!manager.areNotificationsEnabled()) return

        val fullScreenPending = PendingIntent.getActivity(
            context,
            ("call_fs:${call.callId}").hashCode() and 0x7fffffff,
            buildFullScreenCallIntent(context, call),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val answerIntent = Intent(context, IncomingCallActionReceiver::class.java).apply {
            action = ACTION_ANSWER_CALL
            putExtra(EXTRA_CALL_ID, call.callId)
            putExtra(EXTRA_CALL_KIND, call.kind)
            putExtra(EXTRA_AGENT_ID, call.agentId)
            putExtra(EXTRA_AGENT_NAME, call.agentName)
            putExtra(EXTRA_SESSION_ID, call.sessionId)
            putExtra(EXTRA_REASON, call.reason)
            putExtra(EXTRA_OPENING_LINE, call.openingLine)
            putExtra(EXTRA_URGENCY, call.urgency)
            putExtra(EXTRA_GROUP_ID, call.groupId)
            putExtra(EXTRA_GROUP_NAME, call.groupName)
            putExtra(EXTRA_ROOM_ID, call.roomId)
            putExtra(EXTRA_PARTICIPANT_COUNT, call.participantCount)
        }
        val answerPending = PendingIntent.getBroadcast(
            context,
            ("call_ans:${call.callId}").hashCode() and 0x7fffffff,
            answerIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val declineIntent = Intent(context, IncomingCallActionReceiver::class.java).apply {
            action = ACTION_DECLINE_CALL
            putExtra(EXTRA_CALL_ID, call.callId)
        }
        val declinePending = PendingIntent.getBroadcast(
            context,
            ("call_dec:${call.callId}").hashCode() and 0x7fffffff,
            declineIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val title = when {
            call.isGroupCall -> "群语音通话 · ${call.groupName.ifBlank { call.agentName }}"
            call.isUrgent -> "紧急来电 · ${call.agentName}"
            else -> "${call.agentName} · 语音来电"
        }
        val contentText = call.reason.ifBlank { call.openingLine.ifBlank { "点击接听实时语音通话" } }

        val builder = Notification.Builder(context, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_astmora)
            .setColor(0xFF10B981.toInt())
            .setContentTitle(title)
            .setContentText(contentText)
            .setCategory(Notification.CATEGORY_CALL)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setOngoing(true)
            .setAutoCancel(false)
            .setContentIntent(fullScreenPending)
            .setFullScreenIntent(fullScreenPending, true)

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val caller = Person.Builder()
                .setName(call.agentName)
                .setImportant(true)
                .setIcon(Icon.createWithResource(context, R.drawable.ic_lucide_audio_lines))
                .build()
            builder.setStyle(
                Notification.CallStyle.forIncomingCall(caller, declinePending, answerPending)
                    .setIsVideo(false),
            )
        } else {
            @Suppress("DEPRECATION")
            builder
                .setPriority(Notification.PRIORITY_MAX)
                .addAction(
                    Notification.Action.Builder(
                        Icon.createWithResource(context, R.drawable.ic_lucide_phone_off),
                        "挂断",
                        declinePending,
                    ).build(),
                )
                .addAction(
                    Notification.Action.Builder(
                        Icon.createWithResource(context, R.drawable.ic_lucide_phone),
                        "接听",
                        answerPending,
                    ).build(),
                )
        }

        runCatching {
            manager.notify(NOTIFICATION_ID, builder.build())
        }.onFailure { err ->
            Log.e(TAG, "Failed to post incoming call notification", err)
        }
    }

    private fun cancelNotification(context: Context) {
        runCatching {
            context.getSystemService(NotificationManager::class.java)?.cancel(NOTIFICATION_ID)
        }
    }

    private fun startRingingLocked(context: Context, urgent: Boolean) {
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        val ringerMode = am?.ringerMode ?: AudioManager.RINGER_MODE_NORMAL

        if (ringerMode == AudioManager.RINGER_MODE_NORMAL) {
            runCatching {
                val uri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
                    ?: RingtoneManager.getDefaultUri(RingtoneManager.TYPE_NOTIFICATION)
                val ringtone = RingtoneManager.getRingtone(context, uri)
                if (ringtone != null) {
                    ringtone.audioAttributes = AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_NOTIFICATION_RINGTONE)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                        .build()
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                        ringtone.isLooping = true
                    }
                    ringtone.play()
                    activeRingtone = ringtone
                }
            }.onFailure { err ->
                Log.w(TAG, "Failed to start ringtone: ${err.message}")
            }
        }

        if (ringerMode != AudioManager.RINGER_MODE_SILENT || urgent) {
            runCatching {
                val vibrator = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    context.getSystemService(VibratorManager::class.java)?.defaultVibrator
                } else {
                    @Suppress("DEPRECATION")
                    context.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
                }
                if (vibrator != null && vibrator.hasVibrator()) {
                    val pattern = if (urgent) {
                        longArrayOf(0, 600, 300, 600, 300, 800, 700)
                    } else {
                        longArrayOf(0, 750, 650, 750, 1200)
                    }
                    vibrator.vibrate(VibrationEffect.createWaveform(pattern, 0))
                    activeVibrator = vibrator
                }
            }.onFailure { err ->
                Log.w(TAG, "Failed to start call vibration: ${err.message}")
            }
        }
    }

    private fun stopRingingLocked() {
        failsafeRunnable?.let { mainHandler.removeCallbacks(it) }
        failsafeRunnable = null
        runCatching { activeRingtone?.stop() }
        activeRingtone = null
        runCatching { activeVibrator?.cancel() }
        activeVibrator = null
    }

    private fun scheduleFailsafeLocked(context: Context, callId: String) {
        val runnable = Runnable {
            dismissCall(context, callId)
        }
        failsafeRunnable = runnable
        mainHandler.postDelayed(runnable, FAILSAFE_RING_TIMEOUT_MS)
    }
}
