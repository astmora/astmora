package ai.astmora.workbench

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.Surface
import androidx.compose.runtime.Immutable
import androidx.core.app.NotificationCompat
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import org.json.JSONObject as OrgJsonObject

@Immutable
data class RemoteSessionSpec(
    val deviceId: String,
    val deviceName: String,
    val isPhoneTarget: Boolean,
    val hostPlatform: String,
    val h264Supported: Boolean,
    val overrideBaseUrl: String = "",
    val linkLabel: String = "",
) {
    val normalizedOverrideBaseUrl: String
        get() = overrideBaseUrl.trim().trimEnd('/').lowercase()

    fun matches(other: RemoteSessionSpec): Boolean =
        deviceId == other.deviceId && normalizedOverrideBaseUrl == other.normalizedOverrideBaseUrl

    fun matchesDevice(
        controlDeviceId: String?,
        directBaseUrl: String?,
        name: String,
    ): Boolean {
        val cleanDirect = directBaseUrl.orEmpty().trim().trimEnd('/').lowercase()
        if (normalizedOverrideBaseUrl.isNotBlank() && cleanDirect.isNotBlank()) {
            if (normalizedOverrideBaseUrl == cleanDirect) return true
        }
        if (!controlDeviceId.isNullOrBlank() && controlDeviceId == deviceId) {
            return true
        }
        return name.trim().equals(deviceName.trim(), ignoreCase = true)
    }
}

enum class RemoteMiniMode {
    PREVIEW,
    PILL,
}

@Immutable
internal data class RemoteSessionSnapshot(
    val sessionId: Long,
    val spec: RemoteSessionSpec,
    val status: RemoteStreamStatus = RemoteStreamStatus.Connecting,
    val statusMessage: String = "",
    val screenW: Int = 1920,
    val screenH: Int = 1080,
    val decodedFps: Int = 0,
    val usingH264: Boolean = true,
    val firstFrameRendered: Boolean = false,
    val reqFps: Int = 60,
    val reqBitrateMbps: Int = 14,
    val displays: List<ControlDisplayOption> = emptyList(),
    val selectedDisplay: String = "auto",
    val virtualSessions: List<RemoteVirtualSession> = emptyList(),
    val selectedDisplayId: Int = 0,
    val takeover: RemoteTakeoverState = RemoteTakeoverState(),
    val inBackground: Boolean = false,
    val inSystemPip: Boolean = false,
    val miniMode: RemoteMiniMode = RemoteMiniMode.PREVIEW,
    val remoteAndroidUi: Boolean = false,
    val touchMode: Int = RemoteTouchController.MODE_DIRECT,
    val landscapeLocked: Boolean = false,
) {
    val isActive: Boolean
        get() = status != RemoteStreamStatus.Closed

    val shouldShowInAppOverlay: Boolean
        get() = isActive && inBackground && !inSystemPip
}

/**
 * 进程级远程控制会话管理器：
 * - 将 `RemoteScreenStreamClient`（WebSocket）与 `H264SurfaceDecoder` 的生命周期从 `RemoteDesktopActivity` 抽离；
 * - 支持「挂起到后台（实时悬浮小窗 / 精简胶囊）」继续使用 Astmora 聊天、文件、设置等全部功能，零断连、零重新握手；
 * - 支持 Android 原生系统画中画（PiP）与后台常驻通知栏快捷恢复/断开；
 * - 后台胶囊态自动降帧省电（桌面 5fps / 手机 1fps），切回小窗或全屏瞬间恢复原帧率并拉取 IDR 关键帧。
 */
internal object RemoteControlSessionManager {
    private const val CHANNEL_ID = "astmora_remote_control_session"
    private const val NOTIFICATION_ID = 4399
    internal const val ACTION_DISCONNECT = "ai.astmora.action.REMOTE_CONTROL_DISCONNECT"

    private val mainHandler = Handler(Looper.getMainLooper())
    private val lock = Any()

    private var appContext: Context? = null
    private var nextSessionId = 1L
    private var streamClient: RemoteScreenStreamClient? = null
    private var decoder: H264SurfaceDecoder? = null
    private var lastSentEffectiveFps = 60

    @Volatile
    private var activeToastListener: ((String) -> Unit)? = null

    @Volatile
    private var activeDisconnectListener: (() -> Unit)? = null

    private val _session = MutableStateFlow<RemoteSessionSnapshot?>(null)
    val session: StateFlow<RemoteSessionSnapshot?> = _session.asStateFlow()

    private val _latestJpeg = MutableStateFlow<Bitmap?>(null)
    val latestJpeg: StateFlow<Bitmap?> = _latestJpeg.asStateFlow()

    fun current(): RemoteSessionSnapshot? = _session.value

    fun setForegroundCallbacks(
        onToast: ((String) -> Unit)?,
        onDisconnectedExternally: (() -> Unit)?,
    ) {
        activeToastListener = onToast
        activeDisconnectListener = onDisconnectedExternally
    }

    fun clearForegroundCallbacks(
        onToast: ((String) -> Unit)?,
        onDisconnectedExternally: (() -> Unit)?,
    ) {
        if (activeToastListener === onToast) activeToastListener = null
        if (activeDisconnectListener === onDisconnectedExternally) activeDisconnectListener = null
    }

    fun openOrReuse(
        context: Context,
        spec: RemoteSessionSpec,
        initialFps: Int,
        initialBitrateMbps: Int,
    ): RemoteSessionSnapshot {
        val appCtx = context.applicationContext
        appContext = appCtx
        synchronized(lock) {
            val existing = _session.value
            if (existing != null && existing.isActive && existing.spec.matches(spec) && streamClient != null && decoder != null) {
                val updated = existing.copy(
                    spec = spec,
                    inBackground = false,
                    inSystemPip = false,
                )
                _session.value = updated
                applyEffectiveFpsLocked(updated)
                cancelNotificationLocked(appCtx)
                return updated
            }

            closeLocked(notifyListener = false)

            val sid = nextSessionId++
            val usingH264 = spec.h264Supported
            val initW = if (spec.isPhoneTarget) 1080 else 1920
            val initH = if (spec.isPhoneTarget) 2400 else 1080
            val remoteAndroidUi = spec.isPhoneTarget ||
                spec.hostPlatform.equals("android", ignoreCase = true) ||
                spec.hostPlatform.equals("harmonyos", ignoreCase = true)
            val safeFps = initialFps.coerceIn(1, 120)
            val safeBitrate = initialBitrateMbps.coerceIn(2, 40)
            lastSentEffectiveFps = safeFps

            val initialSnapshot = RemoteSessionSnapshot(
                sessionId = sid,
                spec = spec,
                status = RemoteStreamStatus.Connecting,
                statusMessage = "建立低延迟视频流",
                screenW = initW,
                screenH = initH,
                decodedFps = 0,
                usingH264 = usingH264,
                firstFrameRendered = false,
                reqFps = safeFps,
                reqBitrateMbps = safeBitrate,
                inBackground = false,
                inSystemPip = false,
                miniMode = RemoteMiniMode.PREVIEW,
                remoteAndroidUi = remoteAndroidUi,
                touchMode = RemoteTouchController.MODE_DIRECT,
            )
            _session.value = initialSnapshot
            _latestJpeg.value = null

            val newDecoder = H264SurfaceDecoder(
                onNeedKeyframe = {
                    synchronized(lock) {
                        if (_session.value?.sessionId == sid) {
                            streamClient?.requestKeyframe()
                        }
                    }
                },
                onFrameRendered = { w, h, fps ->
                    mainHandler.post {
                        updateSnapshotIfMatch(sid) { cur ->
                            cur.copy(
                                screenW = if (w > 0) w else cur.screenW,
                                screenH = if (h > 0) h else cur.screenH,
                                decodedFps = fps,
                                usingH264 = true,
                                status = RemoteStreamStatus.Live,
                                statusMessage = "",
                                firstFrameRendered = true,
                            )
                        }
                    }
                },
                onFallbackToJpeg = { reason ->
                    mainHandler.post {
                        val switched = updateSnapshotIfMatch(sid) { cur ->
                            cur.copy(usingH264 = false)
                        }
                        if (switched) {
                            synchronized(lock) {
                                if (_session.value?.sessionId == sid) {
                                    streamClient?.switchToJpegFallback()
                                }
                            }
                            activeToastListener?.invoke("已切换 JPEG 画面：$reason")
                        }
                    }
                },
            )
            newDecoder.setTargetFrameRate(safeFps)
            decoder = newDecoder

            val newClient = RemoteScreenStreamClient(
                context = appCtx,
                deviceId = spec.deviceId,
                isPhoneTarget = spec.isPhoneTarget,
                preferH264 = usingH264,
                overrideBaseUrl = spec.overrideBaseUrl,
                initialFps = safeFps,
                initialBitrateKbps = safeBitrate * 1000,
                onStatus = { nextStatus, msg ->
                    mainHandler.post {
                        updateSnapshotIfMatch(sid) { cur ->
                            cur.copy(
                                status = nextStatus,
                                statusMessage = msg,
                            )
                        }
                        refreshNotificationIfNeeded(appCtx)
                    }
                },
                onMeta = { nextMeta ->
                    mainHandler.post {
                        updateSnapshotIfMatch(sid) { cur ->
                            val nw = nextMeta.screenWidth.takeIf { it > 0 } ?: nextMeta.imageWidth
                            val nh = nextMeta.screenHeight.takeIf { it > 0 } ?: nextMeta.imageHeight
                            val nextH264 = when {
                                nextMeta.codec.equals("jpeg", ignoreCase = true) -> false
                                nextMeta.codec.equals("h264", ignoreCase = true) -> true
                                else -> cur.usingH264
                            }
                            val nextDisplay = if (nextMeta.display.isNotBlank() && cur.selectedDisplay == "auto") {
                                nextMeta.display
                            } else {
                                cur.selectedDisplay
                            }
                            cur.copy(
                                screenW = if (nw > 0) nw else cur.screenW,
                                screenH = if (nh > 0) nh else cur.screenH,
                                usingH264 = nextH264,
                                selectedDisplay = nextDisplay,
                            )
                        }
                    }
                },
                onDisplaysAndControl = { nextDisplays, nextTakeover ->
                    mainHandler.post {
                        updateSnapshotIfMatch(sid) { cur ->
                            cur.copy(
                                displays = if (nextDisplays.isNotEmpty()) nextDisplays else cur.displays,
                                takeover = nextTakeover,
                            )
                        }
                    }
                },
                onVirtualSessions = { sessions ->
                    mainHandler.post {
                        updateSnapshotIfMatch(sid) { cur ->
                            cur.copy(virtualSessions = sessions)
                        }
                    }
                },
                onH264Packet = { keyframe, w, h, ptsUs, annexB ->
                    val dec = synchronized(lock) {
                        if (_session.value?.sessionId == sid) decoder else null
                    }
                    dec?.feedPacket(keyframe, w, h, ptsUs, annexB)
                },
                onJpegBitmap = { bmp ->
                    mainHandler.post {
                        if (_session.value?.sessionId != sid) return@post
                        _latestJpeg.value = bmp
                        updateSnapshotIfMatch(sid) { cur ->
                            val nextW = if (bmp.width > 0 && (cur.screenW <= 0 || cur.spec.isPhoneTarget)) bmp.width else cur.screenW
                            val nextH = if (bmp.height > 0 && (cur.screenH <= 0 || cur.spec.isPhoneTarget)) bmp.height else cur.screenH
                            cur.copy(
                                usingH264 = false,
                                status = RemoteStreamStatus.Live,
                                statusMessage = "",
                                firstFrameRendered = true,
                                screenW = nextW,
                                screenH = nextH,
                            )
                        }
                    }
                },
                onInputError = { msg ->
                    mainHandler.post {
                        if (_session.value?.sessionId == sid) {
                            activeToastListener?.invoke(msg)
                        }
                    }
                },
            )
            streamClient = newClient
            newClient.start()
            cancelNotificationLocked(appCtx)
            return initialSnapshot
        }
    }

    fun resumeToForeground(context: Context): RemoteSessionSnapshot? {
        val appCtx = context.applicationContext
        appContext = appCtx
        synchronized(lock) {
            val cur = _session.value ?: return null
            if (!cur.isActive || streamClient == null || decoder == null) return null
            val updated = cur.copy(
                inBackground = false,
                inSystemPip = false,
            )
            _session.value = updated
            applyEffectiveFpsLocked(updated)
            cancelNotificationLocked(appCtx)
            return updated
        }
    }

    fun enterAppBackground(context: Context, mode: RemoteMiniMode = RemoteMiniMode.PREVIEW) {
        val appCtx = context.applicationContext
        appContext = appCtx
        synchronized(lock) {
            val cur = _session.value ?: return
            if (!cur.isActive) return
            val updated = cur.copy(
                inBackground = true,
                inSystemPip = false,
                miniMode = mode,
            )
            _session.value = updated
            applyEffectiveFpsLocked(updated)
            postNotificationLocked(appCtx, updated)
        }
    }

    fun setMiniMode(context: Context, mode: RemoteMiniMode) {
        val appCtx = context.applicationContext
        appContext = appCtx
        synchronized(lock) {
            val cur = _session.value ?: return
            if (!cur.isActive || cur.miniMode == mode) return
            val updated = cur.copy(miniMode = mode)
            _session.value = updated
            applyEffectiveFpsLocked(updated)
            if (updated.inBackground) {
                postNotificationLocked(appCtx, updated)
            }
        }
    }

    fun setSystemPip(context: Context, inPip: Boolean) {
        val appCtx = context.applicationContext
        appContext = appCtx
        synchronized(lock) {
            val cur = _session.value ?: return
            if (!cur.isActive) return
            val updated = cur.copy(
                inSystemPip = inPip,
                inBackground = if (inPip) false else cur.inBackground,
            )
            _session.value = updated
            applyEffectiveFpsLocked(updated)
            if (inPip) {
                postNotificationLocked(appCtx, updated)
            } else if (!updated.inBackground) {
                cancelNotificationLocked(appCtx)
            }
        }
    }

    fun attachSurface(surface: Surface) {
        synchronized(lock) {
            decoder?.attachSurface(surface)
        }
    }

    fun detachSurface(
        expectedSurface: Surface? = null,
        releaseAfterDetach: Boolean = false,
    ) {
        val dec = synchronized(lock) { decoder }
        if (dec != null) {
            dec.detachSurface(expectedSurface, releaseAfterDetach)
        } else if (releaseAfterDetach && expectedSurface != null) {
            runCatching { expectedSurface.release() }
        }
    }

    fun resetForDisplaySwitch() {
        synchronized(lock) {
            decoder?.resetForDisplaySwitch()
        }
    }

    fun setStreamParams(fps: Int?, bitrateMbps: Int?) {
        synchronized(lock) {
            val cur = _session.value ?: return
            val nextFps = fps?.coerceIn(5, 120) ?: cur.reqFps
            val nextBr = bitrateMbps?.coerceIn(2, 40) ?: cur.reqBitrateMbps
            val updated = cur.copy(reqFps = nextFps, reqBitrateMbps = nextBr)
            _session.value = updated
            val effFps = computeEffectiveFps(updated)
            decoder?.setTargetFrameRate(effFps)
            lastSentEffectiveFps = effFps
            streamClient?.setStreamParams(
                fps = if (fps != null) effFps else null,
                bitrateKbps = bitrateMbps?.times(1000),
            )
        }
    }

    fun selectDesktopDisplay(display: String) {
        synchronized(lock) {
            val cur = _session.value ?: return
            _session.value = cur.copy(selectedDisplay = display.ifBlank { "auto" })
            decoder?.resetForDisplaySwitch()
            streamClient?.selectDesktopDisplay(display)
        }
    }

    fun selectPhoneDisplay(displayId: Int) {
        synchronized(lock) {
            val cur = _session.value ?: return
            _session.value = cur.copy(selectedDisplayId = displayId.coerceAtLeast(0))
            streamClient?.selectPhoneDisplay(displayId)
        }
    }

    fun setTouchMode(mode: Int) {
        synchronized(lock) {
            val cur = _session.value ?: return
            _session.value = cur.copy(touchMode = mode)
        }
    }

    fun setRemoteAndroidUi(androidUi: Boolean) {
        synchronized(lock) {
            val cur = _session.value ?: return
            _session.value = cur.copy(remoteAndroidUi = androidUi)
        }
    }

    fun setLandscapeLocked(locked: Boolean) {
        synchronized(lock) {
            val cur = _session.value ?: return
            _session.value = cur.copy(landscapeLocked = locked)
        }
    }

    fun sendInput(payload: OrgJsonObject) {
        synchronized(lock) {
            streamClient?.sendInput(payload)
        }
    }

    fun sendControl(mode: String, display: String? = null, reason: String? = null) {
        synchronized(lock) {
            streamClient?.sendControl(mode, display, reason)
        }
    }

    fun requestKeyframe() {
        synchronized(lock) {
            streamClient?.requestKeyframe()
        }
    }

    fun requestRefresh() {
        synchronized(lock) {
            streamClient?.requestRefresh()
        }
    }

    fun reconnectNow() {
        synchronized(lock) {
            val cur = _session.value ?: return
            _session.value = cur.copy(
                status = RemoteStreamStatus.Connecting,
                statusMessage = "尝试恢复画面",
            )
            streamClient?.reconnectNow()
        }
    }

    fun disconnect(context: Context? = null) {
        val ctx = context?.applicationContext ?: appContext
        synchronized(lock) {
            closeLocked(notifyListener = true)
            if (ctx != null) {
                cancelNotificationLocked(ctx)
            }
        }
    }

    private fun closeLocked(notifyListener: Boolean) {
        val client = streamClient
        val dec = decoder
        streamClient = null
        decoder = null
        _session.value = null
        _latestJpeg.value = null
        client?.close()
        dec?.release()
        if (notifyListener) {
            val listener = activeDisconnectListener
            if (listener != null) {
                mainHandler.post { listener() }
            }
        }
    }

    private fun computeEffectiveFps(snapshot: RemoteSessionSnapshot): Int = when {
        snapshot.spec.isPhoneTarget && !snapshot.usingH264 -> when {
            snapshot.inBackground && snapshot.miniMode == RemoteMiniMode.PILL -> 1
            snapshot.inBackground && snapshot.miniMode == RemoteMiniMode.PREVIEW -> minOf(snapshot.reqFps, 6)
            else -> snapshot.reqFps
        }
        snapshot.inBackground && snapshot.miniMode == RemoteMiniMode.PILL -> 5
        snapshot.inBackground && snapshot.miniMode == RemoteMiniMode.PREVIEW -> minOf(snapshot.reqFps, 24)
        snapshot.inSystemPip -> minOf(snapshot.reqFps, 30)
        else -> snapshot.reqFps
    }

    private fun applyEffectiveFpsLocked(snapshot: RemoteSessionSnapshot) {
        val eff = computeEffectiveFps(snapshot)
        decoder?.setTargetFrameRate(eff)
        if (eff != lastSentEffectiveFps) {
            lastSentEffectiveFps = eff
            streamClient?.setStreamParams(fps = eff, bitrateKbps = null)
        }
    }

    private fun updateSnapshotIfMatch(
        sessionId: Long,
        transform: (RemoteSessionSnapshot) -> RemoteSessionSnapshot,
    ): Boolean {
        synchronized(lock) {
            val cur = _session.value ?: return false
            if (cur.sessionId != sessionId) return false
            _session.value = transform(cur)
            return true
        }
    }

    private fun refreshNotificationIfNeeded(context: Context) {
        synchronized(lock) {
            val cur = _session.value ?: return
            if (cur.inBackground || cur.inSystemPip) {
                postNotificationLocked(context, cur)
            }
        }
    }

    private var lastNotificationSignature: String? = null
    private var lastNotificationPostedAtMs: Long = 0L

    private fun postNotificationLocked(context: Context, snapshot: RemoteSessionSnapshot) {
        runCatching {
            val modeDesc = when {
                snapshot.inSystemPip -> "画中画运行中"
                snapshot.miniMode == RemoteMiniMode.PREVIEW -> "小窗后台运行中"
                else -> "后台挂起中"
            }
            val stateDesc = when (snapshot.status) {
                RemoteStreamStatus.Live -> "连接已保持 · 点击立即回到全屏操控"
                RemoteStreamStatus.WaitingApproval -> "等待对方点击确认远程控制授权…"
                RemoteStreamStatus.Connecting -> "正在重连中 · 点击查看画面"
                RemoteStreamStatus.Error -> snapshot.statusMessage.ifBlank { "连接波动 · 正在自动重连" }
                RemoteStreamStatus.Closed -> "连接已结束"
            }
            val title = "${snapshot.spec.deviceName} · $modeDesc"
            val sig = "$title\u0000$stateDesc"
            val nowMs = System.currentTimeMillis()
            if (sig == lastNotificationSignature) return
            if (nowMs - lastNotificationPostedAtMs < 2_000L && lastNotificationSignature != null) return

            val nm = context.getSystemService(NotificationManager::class.java) ?: return
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                val existing = nm.getNotificationChannel(CHANNEL_ID)
                if (existing == null) {
                    val ch = NotificationChannel(
                        CHANNEL_ID,
                        "远程控制后台保活",
                        NotificationManager.IMPORTANCE_LOW,
                    ).apply {
                        description = "远程控制挂起到后台或画中画时保持连接并支持快捷恢复"
                        setShowBadge(false)
                    }
                    nm.createNotificationChannel(ch)
                }
            }

            val resumeIntent = RemoteDesktopActivity.resumeIntent(context)
            val resumePi = PendingIntent.getActivity(
                context,
                43991,
                resumeIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )

            val disconnectIntent = Intent(context, RemoteControlActionReceiver::class.java).apply {
                action = ACTION_DISCONNECT
            }
            val disconnectPi = PendingIntent.getBroadcast(
                context,
                43992,
                disconnectIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )

            val notification = NotificationCompat.Builder(context, CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_stat_astmora)
                .setContentTitle(title)
                .setContentText(stateDesc)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setPriority(NotificationCompat.PRIORITY_LOW)
                .setCategory(NotificationCompat.CATEGORY_SERVICE)
                .setContentIntent(resumePi)
                .addAction(R.drawable.ic_lucide_monitor_smartphone, "恢复全屏", resumePi)
                .addAction(R.drawable.ic_lucide_phone_off, "断开", disconnectPi)
                .build()

            nm.notify(NOTIFICATION_ID, notification)
            lastNotificationSignature = sig
            lastNotificationPostedAtMs = nowMs
        }
    }

    private fun cancelNotificationLocked(context: Context) {
        lastNotificationSignature = null
        lastNotificationPostedAtMs = 0L
        runCatching {
            val nm = context.getSystemService(NotificationManager::class.java)
            nm?.cancel(NOTIFICATION_ID)
        }
    }
}

class RemoteControlActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent?) {
        if (intent?.action == RemoteControlSessionManager.ACTION_DISCONNECT) {
            RemoteControlSessionManager.disconnect(context)
        }
    }
}
