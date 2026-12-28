package ai.astmora.workbench

import android.Manifest
import android.app.ActivityManager
import android.app.AlertDialog
import android.app.PendingIntent
import android.app.PictureInPictureParams
import android.app.RemoteAction
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.Icon
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.text.InputType
import android.text.TextUtils
import android.util.Rational
import android.util.TypedValue
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.ViewConfiguration
import android.view.WindowInsets
import android.view.WindowManager
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.EditText
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject as OrgJsonObject
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * 原生沉浸式全屏远控界面（支持后台挂起小窗 + 精简胶囊 + Android 系统画中画）：
 * - 真全屏挖孔适配 `SurfaceView` 零拷贝硬件 H.264 直出（自动降级 JPEG `ImageView`）；
 * - 底层 WebSocket 与解码器由进程级 `RemoteControlSessionManager` 持有，退回工作台或切走其他功能零断连、零重新握手；
 * - 控台面板提供「挂起小窗」「挂起后台」「系统画中画」一键切换，支持边聊 Agent / 看文件边挂着电脑画面。
 */
class RemoteDesktopActivity : ComponentActivity(), SurfaceHolder.Callback {
    companion object {
        private const val EXTRA_RESUME_ACTIVE = "resume_active"
        private const val EXTRA_DEVICE_ID = "device_id"
        private const val EXTRA_DEVICE_NAME = "device_name"
        private const val EXTRA_IS_PHONE = "is_phone"
        private const val EXTRA_HOST_PLATFORM = "host_platform"
        private const val EXTRA_H264_SUPPORTED = "h264_supported"
        private const val EXTRA_BASE_URL = "override_base_url"
        private const val EXTRA_LINK_LABEL = "link_label"

        private const val PREFS_NAME = "astmora_remote_viewer_prefs"
        private const val PREF_FIT_MODE = "fit_mode"
        private const val PREF_FPS = "fps"
        private const val PREF_BITRATE_MBPS = "bitrate_mbps"
        private const val PREF_AUTO_CLIPBOARD = "auto_clipboard_sync"
        private const val MAX_CLIPBOARD_CHARS = 200_000

        private val FPS_OPTIONS = intArrayOf(30, 60, 90)
        private val BITRATE_OPTIONS_MBPS = intArrayOf(4, 8, 14, 24)

        private const val MOD_OFF = 0
        private const val MOD_ONCE = 1
        private const val MOD_LOCKED = 2

        fun resumeIntent(context: Context): Intent =
            Intent(context, RemoteDesktopActivity::class.java).apply {
                putExtra(EXTRA_RESUME_ACTIVE, true)
                addFlags(
                    Intent.FLAG_ACTIVITY_NEW_TASK or
                        Intent.FLAG_ACTIVITY_SINGLE_TOP or
                        Intent.FLAG_ACTIVITY_REORDER_TO_FRONT,
                )
            }

        fun resumeActive(context: Context) {
            if (RemoteControlSessionManager.current()?.isActive != true) return
            context.startActivity(resumeIntent(context))
        }

        fun launch(
            context: Context,
            device: ControlDeviceItem,
            overrideBaseUrl: String = "",
            linkLabel: String = "",
        ) {
            launchDirect(
                context = context,
                deviceId = device.id,
                deviceName = device.name,
                isPhone = device.isPhone,
                hostPlatform = device.hostPlatform,
                h264Supported = device.h264Supported,
                overrideBaseUrl = overrideBaseUrl,
                linkLabel = linkLabel,
            )
        }

        fun launchDirect(
            context: Context,
            deviceId: String,
            deviceName: String,
            isPhone: Boolean = false,
            hostPlatform: String = "",
            h264Supported: Boolean = !isPhone,
            overrideBaseUrl: String = "",
            linkLabel: String = "",
        ) {
            val intent = Intent(context, RemoteDesktopActivity::class.java).apply {
                putExtra(EXTRA_RESUME_ACTIVE, false)
                putExtra(EXTRA_DEVICE_ID, deviceId)
                putExtra(EXTRA_DEVICE_NAME, deviceName)
                putExtra(EXTRA_IS_PHONE, isPhone)
                putExtra(EXTRA_HOST_PLATFORM, hostPlatform)
                putExtra(EXTRA_H264_SUPPORTED, h264Supported)
                putExtra(EXTRA_BASE_URL, overrideBaseUrl)
                putExtra(EXTRA_LINK_LABEL, linkLabel)
                // Always open in its own dedicated Task window (taskAffinity=ai.astmora.remote)
                // so Android Recents / Split-Screen / Freeform show TWO independent windows like Windows.
                addFlags(
                    Intent.FLAG_ACTIVITY_NEW_TASK or
                        Intent.FLAG_ACTIVITY_SINGLE_TOP or
                        Intent.FLAG_ACTIVITY_REORDER_TO_FRONT,
                )
            }
            context.startActivity(intent)
        }
    }

    private val uiHandler = Handler(Looper.getMainLooper())
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    private var boundSessionId = -1L
    private var deviceId = ""
    private var deviceName = ""
    private var isPhoneTarget = false
    private var hostPlatform = ""
    private var h264Supported = true
    private var overrideBaseUrl = ""
    private var linkLabel = ""

    private var remoteAndroidUi = false
    private var fitMode = RemoteViewportMath.FIT_CONTAIN
    private var reqFps = 60
    private var reqBitrateMbps = 14
    private var landscapeLocked = false
    private var autoClipboardSync = true
    private var lastAutoLocalClip: String? = null
    private var lastAutoRemoteClip: String? = null
    private var clipboardSeeded = false
    private var clipboardSeedTargetKey = ""
    private var clipboardPollJob: Job? = null
    private var clipboardCopyPullJob: Job? = null
    private var clipboardPushInFlight = false
    private var clipboardPullInFlight = false
    private var clipboardManagerRef: ClipboardManager? = null
    private val primaryClipChangedListener = ClipboardManager.OnPrimaryClipChangedListener {
        if (autoClipboardSync && streamStatus == RemoteStreamStatus.Live && hasWindowFocus()) {
            scope.launch { syncLocalClipboardToRemoteAuto() }
        }
    }

    private var screenW = 1920
    private var screenH = 1080
    private var decodedFps = 0
    private var usingH264 = true
    private var firstFrameRendered = false
    private var streamStatus = RemoteStreamStatus.Connecting
    private var displays: List<ControlDisplayOption> = emptyList()
    private var selectedDisplay = "auto"
    private var virtualSessions: List<RemoteVirtualSession> = emptyList()
    private var selectedDisplayId = 0
    private var takeover = RemoteTakeoverState()

    private var rootW = 0
    private var rootH = 0
    private var safeTopInset = 0
    private var safeLeftInset = 0
    private var safeRightInset = 0
    private var safeBottomInset = 0
    private var orbInitialized = false
    private var toolbarExpanded = false
    private var keyBarVisible = false
    private var lastBackPressMs = 0L
    private var lastPointerMoveSentMs = 0L

    private var attachedSurface: Surface? = null
    private var leavingIntentionally = false
    private var wasInPipMode = false
    private var lastPipAspectRatio: Rational? = null

    private var modCtrl = MOD_OFF
    private var modAlt = MOD_OFF
    private var modShift = MOD_OFF
    private var modWin = MOD_OFF

    private lateinit var rootLayout: FrameLayout
    private lateinit var surfaceView: SurfaceView
    private lateinit var jpegImageView: ImageView
    private lateinit var cursorOverlay: RemoteCursorOverlayView
    private lateinit var imeView: ImeBridgeView

    private lateinit var connectingCard: LinearLayout
    private lateinit var connectingTitle: TextView
    private lateinit var connectingSub: TextView
    private lateinit var connectingActionRow: LinearLayout

    private lateinit var zoomResetBtn: Button
    private lateinit var keyBarScroll: HorizontalScrollView
    private lateinit var ctrlModBtn: Button
    private lateinit var altModBtn: Button
    private lateinit var shiftModBtn: Button
    private lateinit var winModBtn: Button

    private lateinit var floatingOrb: LinearLayout
    private lateinit var orbDot: View
    private lateinit var orbLabel: TextView
    private lateinit var voiceOrb: LinearLayout
    private lateinit var voiceOrbLabel: TextView
    private lateinit var liveVoiceBar: LinearLayout
    private lateinit var liveVoiceStatusText: TextView
    private lateinit var liveVoiceActionsRow: LinearLayout
    private lateinit var sheetBackdrop: FrameLayout
    private lateinit var sheetTitleView: TextView
    private lateinit var hudText: TextView
    private lateinit var layoutSwitchChip: TextView
    private lateinit var pcControlsGroup: LinearLayout
    private lateinit var androidControlsGroup: LinearLayout
    private lateinit var desktopTuningGroup: LinearLayout
    private lateinit var modeDirectSeg: TextView
    private lateinit var modeTrackpadSeg: TextView
    private lateinit var fitContainSeg: TextView
    private lateinit var fitCoverSeg: TextView
    private lateinit var fitStretchSeg: TextView
    private lateinit var rightClickBtn: Button
    private lateinit var keyBarBtn: Button
    private lateinit var takeoverBtn: Button
    private lateinit var autoClipboardBtn: Button
    private val fpsButtons = arrayOfNulls<Button>(FPS_OPTIONS.size)
    private val bitrateButtons = arrayOfNulls<Button>(BITRATE_OPTIONS_MBPS.size)

    private lateinit var touchController: RemoteTouchController
    private var liveVoiceClient: MeshLiveVoiceClient? = null
    private var liveVoiceJob: kotlinx.coroutines.Job? = null
    private var liveVoiceClearJob: kotlinx.coroutines.Job? = null
    private var liveVoiceDismissedText: String = ""

    private val micPermissionLauncher: ActivityResultLauncher<String> =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            if (granted) {
                ensureLiveVoiceClient().toggleVoiceListening(this)
            } else {
                Toast.makeText(this, "需要麦克风权限才能使用语音控屏", Toast.LENGTH_SHORT).show()
            }
        }

    private val toastCallback: (String) -> Unit = { msg ->
        Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()
    }

    private val externalDisconnectCallback: () -> Unit = {
        leavingIntentionally = true
        updatePipParams(autoEnter = false)
        if (!isFinishing && !isDestroyed) {
            finishAndRemoveTask()
        }
    }

    private val orbDimTask = Runnable {
        if (!toolbarExpanded && !isInPictureInPictureMode && ::floatingOrb.isInitialized) {
            floatingOrb.animate().alpha(0.38f).setDuration(260).start()
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        applyDisplayCutoutEdgeToEdge()

        val prefs = getSharedPreferences(PREFS_NAME, MODE_PRIVATE)
        fitMode = prefs.getInt(PREF_FIT_MODE, RemoteViewportMath.FIT_CONTAIN)
            .takeIf { it == RemoteViewportMath.FIT_COVER || it == RemoteViewportMath.FIT_STRETCH }
            ?: RemoteViewportMath.FIT_CONTAIN
        autoClipboardSync = prefs.getBoolean(PREF_AUTO_CLIPBOARD, true)
        clipboardManagerRef = (getSystemService(CLIPBOARD_SERVICE) as? ClipboardManager)?.also { cm ->
            runCatching { cm.addPrimaryClipChangedListener(primaryClipChangedListener) }
        }

        val snapshot = resolveAndBindSession(intent)
        if (snapshot == null) {
            finish()
            return
        }

        buildUi()
        applyImmersiveMode()
        initTouchController()
        applySnapshotToUi(snapshot, forceLayout = true)
        if (landscapeLocked) {
            requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        }
        RemoteControlSessionManager.setForegroundCallbacks(toastCallback, externalDisconnectCallback)
        observeSessionFlows()
        updateTaskWindowLabel()
        updatePipParams(autoEnter = false)

        onBackPressedDispatcher.addCallback(
            this,
            object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() {
                    handleBackNavigation()
                }
            },
        )
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        leavingIntentionally = false
        val prevSid = boundSessionId
        val snapshot = resolveAndBindSession(intent)
        if (snapshot == null) {
            finish()
            return
        }
        if (snapshot.sessionId != prevSid) {
            initTouchController()
            val curSurface = attachedSurface
            if (curSurface != null && curSurface.isValid) {
                RemoteControlSessionManager.attachSurface(curSurface)
            }
        }
        applySnapshotToUi(snapshot, forceLayout = true)
        updateTaskWindowLabel()
        updatePipParams(autoEnter = false)
    }

    override fun onResume() {
        super.onResume()
        leavingIntentionally = false
        if (wasInPipMode && !isInPictureInPictureMode) {
            wasInPipMode = false
            RemoteControlSessionManager.setSystemPip(this, false)
            applyPipChromeVisibility(inPip = false)
        }
        if (!isInPictureInPictureMode) {
            RemoteControlSessionManager.resumeToForeground(this)?.let { snap ->
                applySnapshotToUi(snap, forceLayout = false)
            }
            applyImmersiveMode()
            updatePipParams(autoEnter = false)
        }
    }

    override fun onMultiWindowModeChanged(
        isInMultiWindowMode: Boolean,
        newConfig: Configuration,
    ) {
        super.onMultiWindowModeChanged(isInMultiWindowMode, newConfig)
        applyImmersiveMode()
        updateSurfaceLayout()
    }

    override fun onPictureInPictureModeChanged(
        isInPictureInPictureMode: Boolean,
        newConfig: Configuration,
    ) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
        if (isInPictureInPictureMode) {
            wasInPipMode = true
            setToolbarExpanded(false)
            if (keyBarVisible) toggleKeyBar()
            if (::touchController.isInitialized) {
                touchController.resetZoom()
            }
            RemoteControlSessionManager.setSystemPip(this, true)
            applyPipChromeVisibility(inPip = true)
            updateSurfaceLayout()
        } else {
            applyPipChromeVisibility(inPip = false)
            updateSurfaceLayout()
            if (!isFinishing) {
                applyImmersiveMode()
            }
        }
    }

    override fun onStop() {
        super.onStop()
        stopClipboardPollLoop()
        if (autoClipboardSync && streamStatus == RemoteStreamStatus.Live && deviceId.isNotBlank()) {
            scope.launch { syncRemoteClipboardToLocalAuto() }
        }
        if (isChangingConfigurations || leavingIntentionally) return
        if (wasInPipMode && !isInPictureInPictureMode) {
            // User explicitly dismissed the system PiP window: park session as low-power background pill.
            wasInPipMode = false
            leavingIntentionally = true
            RemoteControlSessionManager.enterAppBackground(this, RemoteMiniMode.PILL)
            finishAndRemoveTask()
            return
        }
        if (!isInPictureInPictureMode && !isInMultiWindowMode && RemoteControlSessionManager.current()?.isActive == true) {
            // Dual-window switch: user moved focus to Window 1 (Astmora) or another app while keeping
            // Window 2 alive in Recents. Throttle power & show subtle recovery pill/notification.
            RemoteControlSessionManager.enterAppBackground(this, RemoteMiniMode.PILL)
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus && !isInPictureInPictureMode) {
            applyImmersiveMode()
        }
        if (hasFocus && autoClipboardSync && streamStatus == RemoteStreamStatus.Live) {
            scope.launch { syncLocalClipboardToRemoteAuto() }
            ensureClipboardPollLoop()
        } else if (!hasFocus) {
            stopClipboardPollLoop()
        }
    }

    override fun onDestroy() {
        uiHandler.removeCallbacksAndMessages(null)
        stopClipboardPollLoop()
        clipboardCopyPullJob?.cancel()
        clipboardManagerRef?.let { cm ->
            runCatching { cm.removePrimaryClipChangedListener(primaryClipChangedListener) }
        }
        clipboardManagerRef = null
        liveVoiceClearJob?.cancel()
        liveVoiceJob?.cancel()
        liveVoiceClient?.close()
        liveVoiceClient = null
        if (::touchController.isInitialized) {
            touchController.cancelAll()
        }
        val surface = attachedSurface
        attachedSurface = null
        if (surface != null) {
            RemoteControlSessionManager.detachSurface(expectedSurface = surface, releaseAfterDetach = false)
        }
        RemoteControlSessionManager.clearForegroundCallbacks(toastCallback, externalDisconnectCallback)
        scope.cancel()
        super.onDestroy()
    }

    private fun resolveAndBindSession(intent: Intent): RemoteSessionSnapshot? {
        val resumeOnly = intent.getBooleanExtra(EXTRA_RESUME_ACTIVE, false)
        val snapshot = if (resumeOnly) {
            RemoteControlSessionManager.resumeToForeground(this)
        } else {
            val id = intent.getStringExtra(EXTRA_DEVICE_ID).orEmpty().trim()
            if (id.isEmpty()) {
                RemoteControlSessionManager.resumeToForeground(this)
            } else {
                val isPhone = intent.getBooleanExtra(EXTRA_IS_PHONE, false)
                val h264Cap = intent.getBooleanExtra(EXTRA_H264_SUPPORTED, !isPhone)
                val prefs = getSharedPreferences(PREFS_NAME, MODE_PRIVATE)
                val prefFps = prefs.getInt(PREF_FPS, if (isPhone && !h264Cap) 10 else 60).coerceIn(5, 120)
                val prefBitrate = prefs.getInt(PREF_BITRATE_MBPS, 14).coerceIn(2, 40)
                val spec = RemoteSessionSpec(
                    deviceId = id,
                    deviceName = intent.getStringExtra(EXTRA_DEVICE_NAME).orEmpty().ifBlank { id },
                    isPhoneTarget = isPhone,
                    hostPlatform = intent.getStringExtra(EXTRA_HOST_PLATFORM).orEmpty().trim().lowercase(),
                    h264Supported = h264Cap,
                    overrideBaseUrl = intent.getStringExtra(EXTRA_BASE_URL).orEmpty().trim(),
                    linkLabel = intent.getStringExtra(EXTRA_LINK_LABEL).orEmpty().trim(),
                )
                RemoteControlSessionManager.openOrReuse(
                    context = this,
                    spec = spec,
                    initialFps = prefFps,
                    initialBitrateMbps = prefBitrate,
                )
            }
        } ?: return null

        boundSessionId = snapshot.sessionId
        deviceId = snapshot.spec.deviceId
        deviceName = snapshot.spec.deviceName
        isPhoneTarget = snapshot.spec.isPhoneTarget
        hostPlatform = snapshot.spec.hostPlatform
        h264Supported = snapshot.spec.h264Supported
        overrideBaseUrl = snapshot.spec.overrideBaseUrl
        linkLabel = snapshot.spec.linkLabel
        remoteAndroidUi = snapshot.remoteAndroidUi
        reqFps = snapshot.reqFps
        reqBitrateMbps = snapshot.reqBitrateMbps
        landscapeLocked = snapshot.landscapeLocked
        screenW = snapshot.screenW
        screenH = snapshot.screenH
        usingH264 = snapshot.usingH264
        firstFrameRendered = snapshot.firstFrameRendered
        return snapshot
    }

    private fun observeSessionFlows() {
        scope.launch {
            RemoteControlSessionManager.session.collect { snap ->
                if (snap == null) {
                    if (!leavingIntentionally && !isFinishing && !isDestroyed) {
                        leavingIntentionally = true
                        updatePipParams(autoEnter = false)
                        finish()
                    }
                    return@collect
                }
                if (snap.sessionId != boundSessionId) return@collect
                applySnapshotToUi(snap, forceLayout = false)
            }
        }
        scope.launch {
            RemoteControlSessionManager.latestJpeg.collect { bmp ->
                if (bmp != null && ::jpegImageView.isInitialized) {
                    jpegImageView.setImageBitmap(bmp)
                }
            }
        }
    }

    private fun applySnapshotToUi(snap: RemoteSessionSnapshot, forceLayout: Boolean) {
        if (!::rootLayout.isInitialized) return
        val sizeChanged = forceLayout || snap.screenW != screenW || snap.screenH != screenH
        screenW = snap.screenW.coerceAtLeast(1)
        screenH = snap.screenH.coerceAtLeast(1)
        decodedFps = snap.decodedFps
        usingH264 = snap.usingH264
        firstFrameRendered = snap.firstFrameRendered
        streamStatus = snap.status
        reqFps = snap.reqFps
        reqBitrateMbps = snap.reqBitrateMbps
        displays = snap.displays
        selectedDisplay = snap.selectedDisplay
        virtualSessions = snap.virtualSessions
        selectedDisplayId = snap.selectedDisplayId
        takeover = snap.takeover
        remoteAndroidUi = snap.remoteAndroidUi
        landscapeLocked = snap.landscapeLocked

        sheetTitleView.text = snap.spec.deviceName
        desktopTuningGroup.visibility = if (usingH264) View.VISIBLE else View.GONE
        if (::touchController.isInitialized) {
            touchController.setRealtimePhoneTouch(isPhoneTarget && usingH264 && selectedDisplayId == 0)
        }

        if (usingH264) {
            if (surfaceView.visibility != View.VISIBLE) {
                surfaceView.visibility = View.VISIBLE
                jpegImageView.visibility = View.GONE
            }
        } else {
            if (jpegImageView.visibility != View.VISIBLE) {
                surfaceView.visibility = View.GONE
                jpegImageView.visibility = View.VISIBLE
            }
            RemoteControlSessionManager.latestJpeg.value?.let { bmp ->
                jpegImageView.setImageBitmap(bmp)
            }
        }

        if (!isInPictureInPictureMode) {
            when (streamStatus) {
                RemoteStreamStatus.WaitingApproval -> {
                    showConnectingCard(
                        "等待 $deviceName 确认授权…",
                        snap.statusMessage.ifBlank { "跨组设备需要对方点击确认后才允许远程操控" },
                        showActions = true,
                    )
                }
                RemoteStreamStatus.Connecting -> {
                    if (!firstFrameRendered) {
                        showConnectingCard(
                            "正在连接 $deviceName…",
                            buildLinkSubtitle(snap.statusMessage.ifBlank { "建立低延迟视频流" }),
                            showActions = false,
                        )
                    } else {
                        connectingCard.visibility = View.GONE
                    }
                }
                RemoteStreamStatus.Error -> {
                    val isDenied = snap.statusMessage.contains("拒绝") || snap.statusMessage.contains("超时")
                    showConnectingCard(
                        if (isDenied) "未获得远控授权" else "连接中断",
                        snap.statusMessage.ifBlank { "正在尝试自动重连…" },
                        showActions = true,
                    )
                }
                RemoteStreamStatus.Live -> {
                    if (firstFrameRendered) {
                        connectingCard.visibility = View.GONE
                    }
                }
                RemoteStreamStatus.Closed -> {}
            }
        } else {
            connectingCard.visibility = View.GONE
        }

        if (::takeoverBtn.isInitialized) {
            takeoverBtn.text = if (takeover.humanTakeover) "交还 Agent" else "接管控权"
            styleSheetTile(takeoverBtn, takeover.humanTakeover)
        }
        if (::autoClipboardBtn.isInitialized) {
            autoClipboardBtn.text = if (autoClipboardSync) "自动剪贴板" else "剪贴板暂停"
            styleSheetTile(autoClipboardBtn, autoClipboardSync)
        }
        maybeSyncClipboardLifecycle()

        if (sizeChanged) {
            updateSurfaceLayout()
            updatePipParams(autoEnter = false)
        }
        refreshControlSheetModeUi()
        refreshStreamParamsUi()
        updateTelemetryHud()
    }

    private fun updateTaskWindowLabel() {
        runCatching {
            val title = "远程操控 · ${deviceName.ifBlank { "设备" }}"
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                setTaskDescription(
                    ActivityManager.TaskDescription.Builder()
                        .setLabel(title)
                        .build(),
                )
            } else {
                @Suppress("DEPRECATION")
                setTaskDescription(ActivityManager.TaskDescription(title))
            }
        }
    }

    private fun openWorkbenchMainWindow() {
        setToolbarExpanded(false)
        val mainIntent = Intent(this, MainActivity::class.java).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)
            if (isInMultiWindowMode) {
                addFlags(Intent.FLAG_ACTIVITY_LAUNCH_ADJACENT)
            }
        }
        runCatching { startActivity(mainIntent) }
        Toast.makeText(
            this,
            "已切换至 Astmora 主窗口，远控窗口在多任务独立运行（支持分屏/自由多窗）",
            Toast.LENGTH_SHORT,
        ).show()
    }

    private fun minimizeToAppBackground(mode: RemoteMiniMode) {
        leavingIntentionally = true
        setToolbarExpanded(false)
        updatePipParams(autoEnter = false)
        RemoteControlSessionManager.enterAppBackground(this, mode)
        val mainIntent = Intent(this, MainActivity::class.java).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)
        }
        runCatching { startActivity(mainIntent) }
        Toast.makeText(
            this,
            if (mode == RemoteMiniMode.PREVIEW) {
                "已挂起为实时小窗，可继续使用 Astmora 其他功能"
            } else {
                "已挂起到后台，连接保持不断"
            },
            Toast.LENGTH_SHORT,
        ).show()
        finishAndRemoveTask()
        @Suppress("DEPRECATION")
        overridePendingTransition(0, android.R.anim.fade_out)
    }

    private fun disconnectAndFinish() {
        leavingIntentionally = true
        updatePipParams(autoEnter = false)
        RemoteControlSessionManager.disconnect(this)
        finishAndRemoveTask()
    }

    private fun enterSystemPip(fromHomeGesture: Boolean) {
        val supportsPip = packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)
        if (!supportsPip) {
            if (!fromHomeGesture) {
                Toast.makeText(this, "当前系统不支持画中画，已改为应用内实时小窗", Toast.LENGTH_SHORT).show()
                minimizeToAppBackground(RemoteMiniMode.PREVIEW)
            } else {
                RemoteControlSessionManager.enterAppBackground(this, RemoteMiniMode.PILL)
            }
            return
        }
        setToolbarExpanded(false)
        if (keyBarVisible) toggleKeyBar()
        val entered = runCatching {
            enterPictureInPictureMode(buildPipParams(autoEnter = false))
        }.getOrDefault(false)
        if (!entered) {
            if (!fromHomeGesture) {
                Toast.makeText(this, "未开启系统画中画权限，已改为应用内实时小窗", Toast.LENGTH_SHORT).show()
                minimizeToAppBackground(RemoteMiniMode.PREVIEW)
            } else {
                RemoteControlSessionManager.enterAppBackground(this, RemoteMiniMode.PILL)
            }
        }
    }

    private fun buildPipParams(autoEnter: Boolean): PictureInPictureParams {
        val rawRatio = (screenW.coerceAtLeast(1).toFloat() / screenH.coerceAtLeast(1).toFloat())
            .coerceIn(0.45f, 2.25f)
        val aspectRatio = Rational((rawRatio * 1000f).roundToInt().coerceAtLeast(450), 1000)
        lastPipAspectRatio = aspectRatio

        val disconnectIntent = Intent(this, RemoteControlActionReceiver::class.java).apply {
            action = RemoteControlSessionManager.ACTION_DISCONNECT
        }
        val disconnectPi = PendingIntent.getBroadcast(
            this,
            43995,
            disconnectIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val disconnectAction = RemoteAction(
            Icon.createWithResource(this, R.drawable.ic_lucide_phone_off),
            "断开连接",
            "断开远程控制",
            disconnectPi,
        )

        val builder = PictureInPictureParams.Builder()
            .setAspectRatio(aspectRatio)
            .setActions(listOf(disconnectAction))
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            builder.setAutoEnterEnabled(autoEnter)
            builder.setSeamlessResizeEnabled(true)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            builder.setTitle(deviceName.ifBlank { "远程控制" })
        }
        return builder.build()
    }

    private fun updatePipParams(autoEnter: Boolean) {
        if (isFinishing || isDestroyed) return
        if (!packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)) return
        runCatching {
            setPictureInPictureParams(buildPipParams(autoEnter))
        }
    }

    private fun applyPipChromeVisibility(inPip: Boolean) {
        if (!::floatingOrb.isInitialized) return
        if (inPip) {
            uiHandler.removeCallbacks(orbDimTask)
            floatingOrb.visibility = View.GONE
            if (::voiceOrb.isInitialized) voiceOrb.visibility = View.GONE
            if (::liveVoiceBar.isInitialized) liveVoiceBar.visibility = View.GONE
            sheetBackdrop.visibility = View.GONE
            keyBarScroll.visibility = View.GONE
            zoomResetBtn.visibility = View.GONE
            connectingCard.visibility = View.GONE
            cursorOverlay.visibility = View.GONE
        } else {
            floatingOrb.visibility = View.VISIBLE
            floatingOrb.alpha = 1f
            if (::voiceOrb.isInitialized) {
                voiceOrb.visibility = View.VISIBLE
                voiceOrb.alpha = 1f
            }
            cursorOverlay.visibility = View.VISIBLE
            if (keyBarVisible) keyBarScroll.visibility = View.VISIBLE
            scheduleOrbDim()
        }
    }

    private fun applyDisplayCutoutEdgeToEdge() {
        WindowCompat.setDecorFitsSystemWindows(window, false)
        window.decorView.setBackgroundColor(0xFF05070B.toInt())
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val lp = window.attributes
            lp.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
            window.attributes = lp
        } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            val lp = window.attributes
            lp.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            window.attributes = lp
        }
    }

    private fun applyImmersiveMode() {
        val controller = WindowInsetsControllerCompat(window, window.decorView)
        if (isInMultiWindowMode || isInPictureInPictureMode) {
            controller.show(WindowInsetsCompat.Type.systemBars())
            return
        }
        controller.systemBarsBehavior =
            WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        controller.hide(WindowInsetsCompat.Type.systemBars())
        controller.isAppearanceLightStatusBars = false
        controller.isAppearanceLightNavigationBars = false
    }

    private fun buildUi() {
        rootLayout = FrameLayout(this).apply {
            setBackgroundColor(0xFF05070B.toInt())
            clipChildren = true
            clipToPadding = true
        }

        // 0) Direct SurfaceView (hardware H.264 zero-copy) + JPEG fallback ImageView
        surfaceView = SurfaceView(this).apply {
            holder.addCallback(this@RemoteDesktopActivity)
            visibility = if (usingH264) View.VISIBLE else View.GONE
        }
        rootLayout.addView(surfaceView, FrameLayout.LayoutParams(1, 1))

        jpegImageView = ImageView(this).apply {
            scaleType = ImageView.ScaleType.FIT_XY
            visibility = if (usingH264) View.GONE else View.VISIBLE
        }
        rootLayout.addView(jpegImageView, FrameLayout.LayoutParams(1, 1))

        cursorOverlay = RemoteCursorOverlayView(this)
        rootLayout.addView(
            cursorOverlay,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ),
        )

        imeView = ImeBridgeView(this)
        rootLayout.addView(imeView, FrameLayout.LayoutParams(1, 1))

        rootLayout.setOnTouchListener { _, ev -> handleTouch(ev) }

        // 1) Centered Connecting / Error Card
        connectingCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            background = roundedDrawable(0xE6111622.toInt(), 0xFF283548.toInt(), dp(20))
            setPadding(dp(24), dp(18), dp(24), dp(18))
            elevation = dp(10).toFloat()
        }
        connectingTitle = TextView(this).apply {
            setTextColor(0xFFF1F5F9.toInt())
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
            setTypeface(null, Typeface.BOLD)
            gravity = Gravity.CENTER
            text = "正在连接 $deviceName…"
        }
        connectingCard.addView(connectingTitle)

        connectingSub = TextView(this).apply {
            setTextColor(0xFF94A3B8.toInt())
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            gravity = Gravity.CENTER
            setPadding(0, dp(4), 0, 0)
            text = buildLinkSubtitle("硬件 H.264 低延迟直连")
        }
        connectingCard.addView(connectingSub)

        connectingActionRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER
            visibility = View.GONE
        }
        val retryBtn = makeSheetPillButton("重试连接", destructive = false).apply {
            setOnClickListener {
                showConnectingCard("正在重新连接 $deviceName…", buildLinkSubtitle("尝试恢复画面"), showActions = false)
                RemoteControlSessionManager.reconnectNow()
            }
        }
        connectingActionRow.addView(
            retryBtn,
            LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, dp(36)),
        )
        val bgBtn = makeSheetPillButton("后台挂起", destructive = false).apply {
            setOnClickListener { minimizeToAppBackground(RemoteMiniMode.PILL) }
        }
        connectingActionRow.addView(
            bgBtn,
            LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, dp(36)).apply {
                leftMargin = dp(8)
            },
        )
        val exitBtn = makeSheetPillButton("断开", destructive = true).apply {
            setOnClickListener { disconnectAndFinish() }
        }
        connectingActionRow.addView(
            exitBtn,
            LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, dp(36)).apply {
                leftMargin = dp(8)
            },
        )
        connectingCard.addView(
            connectingActionRow,
            LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply {
                topMargin = dp(14)
            },
        )
        rootLayout.addView(
            connectingCard,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.CENTER,
            ).apply {
                leftMargin = dp(24)
                rightMargin = dp(24)
            },
        )

        // 2) Floating 1:1 Zoom Reset Chip (visible only when zoomed)
        zoomResetBtn = makeCompactChip("1:1 复原", 0xDE111622.toInt(), 0xFF3B82F6.toInt()).apply {
            visibility = View.GONE
            setOnClickListener { touchController.resetZoom() }
        }
        rootLayout.addView(
            zoomResetBtn,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL,
            ).apply {
                bottomMargin = dp(20)
            },
        )

        // 3) On-demand Floating Modifier & Shortcut Bar (hidden by default!)
        keyBarScroll = buildKeyBar()
        rootLayout.addView(
            keyBarScroll,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL,
            ).apply {
                bottomMargin = dp(14)
                leftMargin = dp(10)
                rightMargin = dp(10)
            },
        )

        // 4) Draggable Edge-Docking Auto-Dimming Floating Orb
        floatingOrb = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = roundedDrawable(0xD9111622.toInt(), 0x6694A3B8, dp(20))
            setPadding(dp(11), dp(8), dp(12), dp(8))
            elevation = dp(8).toFloat()
        }
        orbDot = View(this).apply {
            background = circleDrawable(0xFFF59E0B.toInt())
        }
        floatingOrb.addView(
            orbDot,
            LinearLayout.LayoutParams(dp(8), dp(8)).apply { rightMargin = dp(6) },
        )
        orbLabel = TextView(this).apply {
            setTextColor(0xFFF8FAFC.toInt())
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            text = "控台"
        }
        floatingOrb.addView(orbLabel)
        rootLayout.addView(
            floatingOrb,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.TOP or Gravity.START,
            ),
        )
        attachOrbDragBehavior()

        // 4B) Companion Live Voice Floating Pill + Translucent Top Live Overlay
        voiceOrb = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = roundedDrawable(0xD9111622.toInt(), 0x883B82F6.toInt(), dp(20))
            setPadding(dp(11), dp(8), dp(12), dp(8))
            elevation = dp(8).toFloat()
            setOnClickListener { toggleLiveVoiceFromOrb() }
            setOnLongClickListener {
                promptTextVoiceCommand()
                true
            }
        }
        voiceOrbLabel = TextView(this).apply {
            setTextColor(0xFFF8FAFC.toInt())
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            text = "🎤 声控"
        }
        voiceOrb.addView(voiceOrbLabel)
        rootLayout.addView(
            voiceOrb,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.TOP or Gravity.START,
            ),
        )

        liveVoiceBar = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = roundedDrawable(0xE60B1713.toInt(), 0x9910B981.toInt(), dp(14))
            setPadding(dp(12), dp(8), dp(12), dp(8))
            elevation = dp(10).toFloat()
            visibility = View.GONE
        }
        liveVoiceStatusText = TextView(this).apply {
            setTextColor(0xFFF8FAFC.toInt())
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f)
            maxLines = 3
            ellipsize = TextUtils.TruncateAt.END
        }
        liveVoiceBar.addView(liveVoiceStatusText)
        liveVoiceActionsRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.END
        }
        liveVoiceBar.addView(
            liveVoiceActionsRow,
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply { topMargin = dp(6) },
        )
        rootLayout.addView(
            liveVoiceBar,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.TOP or Gravity.CENTER_HORIZONTAL,
            ).apply {
                topMargin = dp(14)
                leftMargin = dp(16)
                rightMargin = dp(16)
            },
        )

        // 5) Dimmed Backdrop + Frosted Grouped Control Sheet
        sheetBackdrop = FrameLayout(this).apply {
            setBackgroundColor(0x7A000000)
            visibility = View.GONE
            setOnClickListener { setToolbarExpanded(false) }
        }
        val sheetScroll = ScrollView(this).apply {
            isVerticalScrollBarEnabled = false
        }
        val controlSheet = buildControlSheet()
        sheetScroll.addView(
            controlSheet,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
            ),
        )
        sheetBackdrop.addView(
            sheetScroll,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL,
            ).apply {
                leftMargin = dp(12)
                rightMargin = dp(12)
                bottomMargin = dp(14)
                topMargin = dp(24)
            },
        )
        rootLayout.addView(
            sheetBackdrop,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ),
        )

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            rootLayout.setOnApplyWindowInsetsListener { _, insets ->
                val cutout = insets.getInsets(WindowInsets.Type.displayCutout())
                safeTopInset = maxOf(dp(12), cutout.top + dp(6))
                safeLeftInset = maxOf(dp(10), cutout.left + dp(6))
                safeRightInset = maxOf(dp(10), cutout.right + dp(6))
                safeBottomInset = maxOf(dp(14), cutout.bottom + dp(6))
                dockOrbToEdge(animate = false)
                insets
            }
        } else {
            safeTopInset = dp(14)
            safeLeftInset = dp(10)
            safeRightInset = dp(10)
            safeBottomInset = dp(14)
        }

        rootLayout.addOnLayoutChangeListener { _, l, t, r, b, _, _, _, _ ->
            val nw = r - l
            val nh = b - t
            if (nw != rootW || nh != rootH) {
                rootW = nw
                rootH = nh
                updateSurfaceLayout()
                if (::touchController.isInitialized) {
                    touchController.reclampZoom(rootW, rootH, screenW, screenH)
                }
                val maxSheetW = minOf(nw - dp(24), dp(420))
                if (maxSheetW > dp(240)) {
                    val slp = sheetScroll.layoutParams as? FrameLayout.LayoutParams
                    if (slp != null && slp.width != maxSheetW) {
                        slp.width = maxSheetW
                        sheetScroll.layoutParams = slp
                    }
                }
                if (!orbInitialized && nw > 0 && nh > 0) {
                    orbInitialized = true
                    floatingOrb.post {
                        floatingOrb.translationX = maxOf(safeLeftInset, nw - floatingOrb.width - safeRightInset).toFloat()
                        floatingOrb.translationY = maxOf(safeTopInset, (nh * 0.16f).toInt()).toFloat()
                        positionVoiceOrbBelowFloating()
                        scheduleOrbDim()
                    }
                } else {
                    floatingOrb.post { dockOrbToEdge(animate = false) }
                }
            }
        }

        setContentView(rootLayout)
        refreshControlSheetModeUi()
        refreshStreamParamsUi()
    }

    private fun buildControlSheet(): LinearLayout {
        val sheet = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = roundedDrawable(0xF5111622.toInt(), 0xFF283548.toInt(), dp(24))
            setPadding(dp(16), dp(10), dp(16), dp(16))
            isClickable = true
        }

        // Handle pill
        val handle = View(this).apply {
            background = roundedDrawable(0x5594A3B8, 0x00000000, dp(2))
        }
        sheet.addView(
            handle,
            LinearLayout.LayoutParams(dp(38), dp(4)).apply {
                gravity = Gravity.CENTER_HORIZONTAL
                bottomMargin = dp(12)
            },
        )

        // Header: Device Name + Telemetry + Mode Chip + Disconnect
        val header = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val titleCol = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        sheetTitleView = TextView(this).apply {
            setTextColor(0xFFF8FAFC.toInt())
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
            setTypeface(null, Typeface.BOLD)
            isSingleLine = true
            ellipsize = TextUtils.TruncateAt.END
            text = deviceName
        }
        titleCol.addView(sheetTitleView)

        hudText = TextView(this).apply {
            setTextColor(0xFF94A3B8.toInt())
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f)
            isSingleLine = true
            ellipsize = TextUtils.TruncateAt.END
            setPadding(0, dp(2), 0, 0)
            text = buildLinkSubtitle("正在连接…")
        }
        titleCol.addView(hudText)
        header.addView(titleCol, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))

        layoutSwitchChip = TextView(this).apply {
            setTextColor(0xFF93C5FD.toInt())
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            background = roundedDrawable(0x243B82F6, 0x553B82F6, dp(12))
            setPadding(dp(9), dp(5), dp(9), dp(5))
            setOnClickListener {
                remoteAndroidUi = !remoteAndroidUi
                RemoteControlSessionManager.setRemoteAndroidUi(remoteAndroidUi)
                refreshControlSheetModeUi()
            }
        }
        header.addView(
            layoutSwitchChip,
            LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply {
                leftMargin = dp(8)
            },
        )

        val disconnectBtn = makeSheetPillButton("断开", destructive = true).apply {
            setOnClickListener { disconnectAndFinish() }
        }
        header.addView(
            disconnectBtn,
            LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, dp(34)).apply {
                leftMargin = dp(8)
            },
        )
        sheet.addView(header)

        // ── Quick Dual-Window / Background / PiP Row ──
        val bgRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        addAccentTileToRow(bgRow, "双窗口") {
            openWorkbenchMainWindow()
        }
        addAccentTileToRow(bgRow, "挂起小窗") {
            minimizeToAppBackground(RemoteMiniMode.PREVIEW)
        }
        addAccentTileToRow(bgRow, "挂起后台") {
            minimizeToAppBackground(RemoteMiniMode.PILL)
        }
        addAccentTileToRow(bgRow, "画中画") {
            enterSystemPip(fromHomeGesture = false)
        }
        sheet.addView(
            bgRow,
            LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply {
                topMargin = dp(12)
            },
        )

        val liveVoiceRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        addAccentTileToRow(liveVoiceRow, "🎤 语音控屏") {
            setToolbarExpanded(false)
            toggleLiveVoiceFromOrb()
        }
        addAccentTileToRow(liveVoiceRow, "⌨ 文字指令") {
            setToolbarExpanded(false)
            promptTextVoiceCommand()
        }
        addAccentTileToRow(liveVoiceRow, "🛑 Live 急停") {
            setToolbarExpanded(false)
            ensureLiveVoiceClient().emergencyStop()
        }
        sheet.addView(
            liveVoiceRow,
            LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply {
                topMargin = dp(8)
            },
        )

        sheet.addView(makeDivider())

        // ── Android Target Controls ──
        androidControlsGroup = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        val navRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        addTileToRow(navRow, "返回", false) {
            sendPhoneNavKey("back")
            setToolbarExpanded(false)
        }
        addTileToRow(navRow, "主页", false) {
            sendPhoneNavKey("home")
            setToolbarExpanded(false)
        }
        addTileToRow(navRow, "多任务", false) {
            sendPhoneNavKey("recents")
            setToolbarExpanded(false)
        }
        addTileToRow(navRow, "隔离屏", false) {
            setToolbarExpanded(false)
            openVirtualDisplayPicker()
        }
        androidControlsGroup.addView(navRow)

        val phoneUtilRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        addTileToRow(phoneUtilRow, "软键盘", false) {
            setToolbarExpanded(false)
            showSoftKeyboard()
        }
        addTileToRow(phoneUtilRow, "单次长按", false) {
            touchController.setOneShotRightClick(!touchController.isOneShotRightClick)
            setToolbarExpanded(false)
            Toast.makeText(this, "下一次点击将作为长按操作", Toast.LENGTH_SHORT).show()
        }
        addTileToRow(phoneUtilRow, "刷新画面", false) {
            RemoteControlSessionManager.requestRefresh()
            setToolbarExpanded(false)
        }
        addTileToRow(phoneUtilRow, "旋转画面", false) {
            toggleOrientationManual()
            setToolbarExpanded(false)
        }
        androidControlsGroup.addView(
            phoneUtilRow,
            LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply {
                topMargin = dp(8)
            },
        )
        sheet.addView(androidControlsGroup)

        // ── PC Desktop Target Controls ──
        pcControlsGroup = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        val modeTrack = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            background = roundedDrawable(0xFF0A0E17.toInt(), 0xFF1F2A3E.toInt(), dp(14))
            setPadding(dp(3), dp(3), dp(3), dp(3))
        }
        modeDirectSeg = makeSegmentItem("直触").apply {
            setOnClickListener { selectTouchMode(RemoteTouchController.MODE_DIRECT) }
        }
        modeTrackpadSeg = makeSegmentItem("触控板").apply {
            setOnClickListener { selectTouchMode(RemoteTouchController.MODE_TRACKPAD) }
        }
        modeTrack.addView(modeDirectSeg, LinearLayout.LayoutParams(0, dp(36), 1f))
        modeTrack.addView(modeTrackpadSeg, LinearLayout.LayoutParams(0, dp(36), 1f))
        pcControlsGroup.addView(modeTrack)

        val pcRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        rightClickBtn = addTileToRow(pcRow, "单次右键", false) {
            val next = !touchController.isOneShotRightClick
            touchController.setOneShotRightClick(next)
            styleSheetTile(rightClickBtn, next)
            if (next) {
                setToolbarExpanded(false)
                Toast.makeText(this, "下一次点击将作为鼠标右键", Toast.LENGTH_SHORT).show()
            }
        }
        addTileToRow(pcRow, "软键盘", false) {
            setToolbarExpanded(false)
            showSoftKeyboard()
        }
        keyBarBtn = addTileToRow(pcRow, "组合键栏", false) {
            toggleKeyBar()
            setToolbarExpanded(false)
        }
        addTileToRow(pcRow, "切显示器", false) {
            setToolbarExpanded(false)
            openDisplayPicker()
        }
        pcControlsGroup.addView(
            pcRow,
            LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply {
                topMargin = dp(8)
            },
        )
        sheet.addView(pcControlsGroup)

        // ── Universal Row: Auto Clipboard / Push / Pull / Rotate / Takeover ──
        val clipRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        autoClipboardBtn = addTileToRow(
            clipRow,
            if (autoClipboardSync) "自动剪贴板" else "剪贴板暂停",
            autoClipboardSync,
        ) {
            autoClipboardSync = !autoClipboardSync
            getSharedPreferences(PREFS_NAME, MODE_PRIVATE)
                .edit()
                .putBoolean(PREF_AUTO_CLIPBOARD, autoClipboardSync)
                .apply()
            autoClipboardBtn.text = if (autoClipboardSync) "自动剪贴板" else "剪贴板暂停"
            styleSheetTile(autoClipboardBtn, autoClipboardSync)
            if (autoClipboardSync) {
                resetAutoClipboardState()
                maybeSyncClipboardLifecycle()
                Toast.makeText(this, "已开启双向自动剪贴板共享", Toast.LENGTH_SHORT).show()
            } else {
                stopClipboardPollLoop()
                Toast.makeText(this, "已关闭自动剪贴板共享", Toast.LENGTH_SHORT).show()
            }
        }
        addTileToRow(clipRow, "发剪贴板", false) {
            pushLocalClipboardNow()
            setToolbarExpanded(false)
        }
        addTileToRow(clipRow, "拉剪贴板", false) {
            pullRemoteClipboardNow()
            setToolbarExpanded(false)
        }
        sheet.addView(
            clipRow,
            LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply {
                topMargin = dp(8)
            },
        )

        val utilRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        addTileToRow(utilRow, "旋转画面", false) {
            toggleOrientationManual()
            setToolbarExpanded(false)
        }
        takeoverBtn = addTileToRow(utilRow, "接管控权", false) {
            RemoteControlSessionManager.sendControl(
                mode = if (takeover.humanTakeover) "resume_agent" else "human_takeover",
                reason = if (takeover.humanTakeover) null else "手机远程接管",
            )
            setToolbarExpanded(false)
        }
        sheet.addView(
            utilRow,
            LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply {
                topMargin = dp(8)
            },
        )

        sheet.addView(makeDivider())

        // 1) Display Fit Mode (Black-Bar Elimination)
        sheet.addView(makeSectionCaption("画面填充（消除黑边）"))
        val fitTrack = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            background = roundedDrawable(0xFF0A0E17.toInt(), 0xFF1F2A3E.toInt(), dp(14))
            setPadding(dp(3), dp(3), dp(3), dp(3))
        }
        fitContainSeg = makeSegmentItem("完整适应").apply {
            setOnClickListener { selectFitMode(RemoteViewportMath.FIT_CONTAIN) }
        }
        fitCoverSeg = makeSegmentItem("裁边满屏").apply {
            setOnClickListener { selectFitMode(RemoteViewportMath.FIT_COVER) }
        }
        fitStretchSeg = makeSegmentItem("拉伸铺满").apply {
            setOnClickListener { selectFitMode(RemoteViewportMath.FIT_STRETCH) }
        }
        fitTrack.addView(fitContainSeg, LinearLayout.LayoutParams(0, dp(34), 1f))
        fitTrack.addView(fitCoverSeg, LinearLayout.LayoutParams(0, dp(34), 1f))
        fitTrack.addView(fitStretchSeg, LinearLayout.LayoutParams(0, dp(34), 1f))
        sheet.addView(fitTrack)

        // 2) H.264 FPS & Bitrate tuning group (Desktop + Hardware H.264 Phone!)
        desktopTuningGroup = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            visibility = if (usingH264) View.VISIBLE else View.GONE
        }
        desktopTuningGroup.addView(makeSectionCaption("远端帧率（实时生效）"))
        val fpsRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        FPS_OPTIONS.forEachIndexed { idx, fpsOpt ->
            fpsButtons[idx] = addCompactOptionTile(fpsRow, "$fpsOpt FPS", reqFps == fpsOpt) {
                applyLiveStreamParams(newFps = fpsOpt, newBitrateMbps = null)
            }
        }
        desktopTuningGroup.addView(fpsRow)

        desktopTuningGroup.addView(makeSectionCaption("远端码率上限（实时生效）"))
        val brRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        BITRATE_OPTIONS_MBPS.forEachIndexed { idx, mbpsOpt ->
            bitrateButtons[idx] = addCompactOptionTile(brRow, "${mbpsOpt}M", reqBitrateMbps == mbpsOpt) {
                applyLiveStreamParams(newFps = null, newBitrateMbps = mbpsOpt)
            }
        }
        desktopTuningGroup.addView(brRow)
        sheet.addView(desktopTuningGroup)

        return sheet
    }

    private fun initTouchController() {
        val savedTouchMode = RemoteControlSessionManager.current()?.touchMode ?: RemoteTouchController.MODE_DIRECT
        touchController = RemoteTouchController(
            object : RemoteTouchController.Sink {
                override fun sendPointer(normX: Int, normY: Int) {
                    val now = SystemClock.uptimeMillis()
                    if (now - lastPointerMoveSentMs < 12L) return
                    lastPointerMoveSentMs = now
                    val (sx, sy) = normToScreenPx(normX, normY)
                    RemoteControlSessionManager.sendInput(
                        OrgJsonObject()
                            .put("kind", "mouse")
                            .put("action", "move")
                            .put("x", sx)
                            .put("y", sy),
                    )
                }

                override fun sendButton(button: Int, pressed: Boolean, normX: Int, normY: Int) {
                    val (sx, sy) = normToScreenPx(normX, normY)
                    val btnName = if (button == RemoteTouchController.BUTTON_RIGHT) "right" else "left"
                    if (pressed && button == RemoteTouchController.BUTTON_RIGHT) {
                        rootLayout.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
                    }
                    RemoteControlSessionManager.sendInput(
                        OrgJsonObject()
                            .put("kind", "mouse")
                            .put("action", if (pressed) "down" else "up")
                            .put("button", btnName)
                            .put("x", sx)
                            .put("y", sy),
                    )
                }

                override fun sendWheel(notches: Int, normX: Int, normY: Int) {
                    if (notches == 0) return
                    if (isPhoneTarget) {
                        RemoteControlSessionManager.sendInput(
                            OrgJsonObject()
                                .put("operation", "scroll")
                                .put("direction", if (notches < 0) "down" else "up"),
                        )
                    } else {
                        val (sx, sy) = normToScreenPx(normX, normY)
                        RemoteControlSessionManager.sendInput(
                            OrgJsonObject()
                                .put("kind", "mouse")
                                .put("action", "scroll")
                                .put("x", sx)
                                .put("y", sy)
                                .put("dy", notches.coerceIn(-6, 6)),
                        )
                    }
                }

                override fun sendPhoneSwipe(x1: Int, y1: Int, x2: Int, y2: Int) {
                    val (px1, py1) = normToScreenPx(x1, y1)
                    val (px2, py2) = normToScreenPx(x2, y2)
                    RemoteControlSessionManager.sendInput(
                        OrgJsonObject()
                            .put("operation", "swipe")
                            .put("x", px1)
                            .put("y", py1)
                            .put("x1", px1)
                            .put("y1", py1)
                            .put("x2", px2)
                            .put("y2", py2),
                    )
                }

                override fun sendPhoneTap(normX: Int, normY: Int, longPress: Boolean) {
                    val (sx, sy) = normToScreenPx(normX, normY)
                    if (longPress) {
                        rootLayout.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
                    }
                    RemoteControlSessionManager.sendInput(
                        OrgJsonObject()
                            .put("operation", if (longPress) "long_press" else "tap")
                            .put("x", sx)
                            .put("y", sy),
                    )
                }

                override fun sendPhoneTouch(action: Int, normX: Int, normY: Int) {
                    if (action == RemoteTouchController.ACTION_MOVE) {
                        val now = SystemClock.uptimeMillis()
                        if (now - lastPointerMoveSentMs < 12L) return
                        lastPointerMoveSentMs = now
                    }
                    val (sx, sy) = normToScreenPx(normX, normY)
                    val op = when (action) {
                        RemoteTouchController.ACTION_DOWN -> "touch_down"
                        RemoteTouchController.ACTION_MOVE -> "touch_move"
                        RemoteTouchController.ACTION_UP -> "touch_up"
                        else -> "touch_cancel"
                    }
                    RemoteControlSessionManager.sendInput(
                        OrgJsonObject()
                            .put("operation", op)
                            .put("x", sx)
                            .put("y", sy),
                    )
                }

                override fun sendReset() {
                    if (!isPhoneTarget) {
                        RemoteControlSessionManager.sendInput(OrgJsonObject().put("kind", "reset"))
                    }
                }

                override fun onOneShotRightClickConsumed() {
                    uiHandler.post {
                        if (::rightClickBtn.isInitialized) {
                            styleSheetTile(rightClickBtn, false)
                        }
                    }
                }

                override fun onViewportTransformChanged(scale: Float, panX: Float, panY: Float) {
                    uiHandler.post {
                        applyVideoTransform(scale, panX, panY)
                        zoomResetBtn.visibility = if (!isInPictureInPictureMode && scale > 1.03f) View.VISIBLE else View.GONE
                        syncCursorOverlay()
                    }
                }

                override fun onVirtualCursorMoved(normX: Int, normY: Int) {
                    uiHandler.post { syncCursorOverlay() }
                }
            },
            object : RemoteTouchController.Scheduler {
                override fun schedule(delayMs: Long, task: Runnable): Any {
                    uiHandler.postDelayed(task, delayMs)
                    return task
                }

                override fun cancel(token: Any) {
                    if (token is Runnable) {
                        uiHandler.removeCallbacks(token)
                    }
                }
            },
            isPhoneTarget,
        )
        touchController.setFitMode(fitMode)
        if (!isPhoneTarget) {
            touchController.setMode(savedTouchMode)
        }
        updateTouchModeSegments()
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        attachedSurface = holder.surface
        RemoteControlSessionManager.attachSurface(holder.surface)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {}

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        val prev = attachedSurface
        attachedSurface = null
        RemoteControlSessionManager.detachSurface(expectedSurface = prev ?: holder.surface, releaseAfterDetach = false)
    }

    private fun handleTouch(ev: MotionEvent): Boolean {
        if (toolbarExpanded || isInPictureInPictureMode) return false
        if (rootW <= 0 || rootH <= 0) return true
        val count = ev.pointerCount
        val x0 = if (count > 0) ev.getX(0) else 0f
        val y0 = if (count > 0) ev.getY(0) else 0f
        val x1 = if (count > 1) ev.getX(1) else x0
        val y1 = if (count > 1) ev.getY(1) else y0
        touchController.onTouch(
            ev.actionMasked,
            count,
            x0,
            y0,
            x1,
            y1,
            rootW,
            rootH,
            screenW,
            screenH,
        )
        return true
    }

    private fun updateSurfaceLayout() {
        if (rootW <= 0 || rootH <= 0) return
        val effectiveFit = if (isInPictureInPictureMode) RemoteViewportMath.FIT_CONTAIN else fitMode
        val rect = RemoteViewportMath.computeBaseRect(rootW, rootH, screenW, screenH, effectiveFit)
        val lp = FrameLayout.LayoutParams(rect[2], rect[3]).apply {
            leftMargin = rect[0]
            topMargin = rect[1]
        }
        surfaceView.layoutParams = lp
        jpegImageView.layoutParams = FrameLayout.LayoutParams(rect[2], rect[3]).apply {
            leftMargin = rect[0]
            topMargin = rect[1]
        }
        if (::touchController.isInitialized) {
            val scale = if (isInPictureInPictureMode) 1f else touchController.scale
            val panX = if (isInPictureInPictureMode) 0f else touchController.panX
            val panY = if (isInPictureInPictureMode) 0f else touchController.panY
            applyVideoTransform(scale, panX, panY)
        }
        syncCursorOverlay()
    }

    private fun applyVideoTransform(scale: Float, panX: Float, panY: Float) {
        val applyTo: (View) -> Unit = { v ->
            v.pivotX = v.layoutParams.width * 0.5f
            v.pivotY = v.layoutParams.height * 0.5f
            v.scaleX = scale
            v.scaleY = scale
            v.translationX = panX
            v.translationY = panY
        }
        applyTo(surfaceView)
        applyTo(jpegImageView)
    }

    private fun syncCursorOverlay() {
        if (!::cursorOverlay.isInitialized || !::touchController.isInitialized || isInPictureInPictureMode) return
        cursorOverlay.updateState(
            touchController.mode,
            touchController.cursorNormX,
            touchController.cursorNormY,
            screenW,
            screenH,
            touchController.scale,
            touchController.panX,
            touchController.panY,
            fitMode,
        )
    }

    private fun normToScreenPx(normX: Int, normY: Int): Pair<Int, Int> {
        val sx = ((normX.coerceIn(0, 65535) / 65535f) * (screenW - 1).coerceAtLeast(1)).roundToInt()
        val sy = ((normY.coerceIn(0, 65535) / 65535f) * (screenH - 1).coerceAtLeast(1)).roundToInt()
        return sx to sy
    }

    private fun updateTelemetryHud() {
        val dotColor = when (streamStatus) {
            RemoteStreamStatus.Live -> 0xFF10B981.toInt()
            RemoteStreamStatus.WaitingApproval, RemoteStreamStatus.Connecting -> 0xFFF59E0B.toInt()
            RemoteStreamStatus.Error -> 0xFFEF4444.toInt()
            RemoteStreamStatus.Closed -> 0xFF71717A.toInt()
        }
        orbDot.background = circleDrawable(dotColor)
        orbLabel.text = when {
            streamStatus == RemoteStreamStatus.Live && usingH264 && decodedFps > 0 -> "${decodedFps}fps"
            streamStatus == RemoteStreamStatus.Live -> "控台"
            streamStatus == RemoteStreamStatus.WaitingApproval -> "待确认"
            streamStatus == RemoteStreamStatus.Error -> "重连"
            else -> "连接中"
        }
        val codecPart = when {
            usingH264 && decodedFps > 0 -> "H.264 · ${decodedFps}fps · ${reqBitrateMbps}M"
            usingH264 -> "H.264 · ${reqBitrateMbps}M"
            else -> "JPEG"
        }
        hudText.text = buildLinkSubtitle("$codecPart · ${screenW}×${screenH}")
    }

    private fun buildLinkSubtitle(detail: String): String =
        if (linkLabel.isNotBlank()) "$linkLabel · $detail" else detail

    private fun showConnectingCard(title: String, sub: String, showActions: Boolean) {
        connectingTitle.text = title
        connectingSub.text = sub
        connectingActionRow.visibility = if (showActions) View.VISIBLE else View.GONE
        connectingCard.visibility = View.VISIBLE
    }

    private fun setToolbarExpanded(expanded: Boolean) {
        toolbarExpanded = expanded
        sheetBackdrop.visibility = if (expanded) View.VISIBLE else View.GONE
        if (expanded) {
            uiHandler.removeCallbacks(orbDimTask)
            floatingOrb.animate().cancel()
            floatingOrb.alpha = 1f
            refreshControlSheetModeUi()
            refreshStreamParamsUi()
        } else {
            scheduleOrbDim()
            if (!isInPictureInPictureMode) {
                applyImmersiveMode()
            }
        }
    }

    private fun handleBackNavigation() {
        if (toolbarExpanded) {
            setToolbarExpanded(false)
            return
        }
        if (keyBarVisible) {
            toggleKeyBar()
            return
        }
        val now = SystemClock.uptimeMillis()
        if (now - lastBackPressMs < 1800L) {
            minimizeToAppBackground(RemoteMiniMode.PREVIEW)
        } else {
            lastBackPressMs = now
            Toast.makeText(this, "再按一次返回将挂起小窗到后台（不断开连接）", Toast.LENGTH_SHORT).show()
        }
    }

    private fun attachOrbDragBehavior() {
        val slop = ViewConfiguration.get(this).scaledTouchSlop
        var downRawX = 0f
        var downRawY = 0f
        var startTx = 0f
        var startTy = 0f
        var dragging = false

        floatingOrb.setOnTouchListener { _, ev ->
            when (ev.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    uiHandler.removeCallbacks(orbDimTask)
                    floatingOrb.animate().cancel()
                    floatingOrb.alpha = 1f
                    downRawX = ev.rawX
                    downRawY = ev.rawY
                    startTx = floatingOrb.translationX
                    startTy = floatingOrb.translationY
                    dragging = false
                    true
                }
                MotionEvent.ACTION_MOVE -> {
                    val dx = ev.rawX - downRawX
                    val dy = ev.rawY - downRawY
                    if (!dragging && (abs(dx) > slop || abs(dy) > slop)) {
                        dragging = true
                    }
                    if (dragging) {
                        val maxX = maxOf(safeLeftInset, rootW - floatingOrb.width - safeRightInset).toFloat()
                        val maxY = maxOf(safeTopInset, rootH - floatingOrb.height - safeBottomInset).toFloat()
                        floatingOrb.translationX = (startTx + dx).coerceIn(safeLeftInset.toFloat(), maxX)
                        floatingOrb.translationY = (startTy + dy).coerceIn(safeTopInset.toFloat(), maxY)
                        positionVoiceOrbBelowFloating()
                    }
                    true
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    if (dragging) {
                        dockOrbToEdge(animate = true)
                        scheduleOrbDim()
                    } else if (ev.actionMasked == MotionEvent.ACTION_UP) {
                        setToolbarExpanded(!toolbarExpanded)
                    }
                    true
                }
                else -> false
            }
        }
    }

    private fun dockOrbToEdge(animate: Boolean) {
        if (!::floatingOrb.isInitialized || rootW <= 0 || rootH <= 0) return
        val orbW = floatingOrb.width
        val orbH = floatingOrb.height
        if (orbW <= 0 || orbH <= 0) return
        val centerX = floatingOrb.translationX + orbW * 0.5f
        val targetX = if (centerX < rootW * 0.5f) {
            safeLeftInset.toFloat()
        } else {
            maxOf(safeLeftInset, rootW - orbW - safeRightInset).toFloat()
        }
        val maxY = maxOf(safeTopInset, rootH - orbH - safeBottomInset).toFloat()
        val targetY = floatingOrb.translationY.coerceIn(safeTopInset.toFloat(), maxY)
        if (animate) {
            floatingOrb.animate().translationX(targetX).translationY(targetY).setDuration(180).withEndAction {
                positionVoiceOrbBelowFloating()
            }.start()
        } else {
            floatingOrb.translationX = targetX
            floatingOrb.translationY = targetY
            positionVoiceOrbBelowFloating()
        }
    }

    private fun positionVoiceOrbBelowFloating() {
        if (!::voiceOrb.isInitialized || !::floatingOrb.isInitialized || rootW <= 0 || rootH <= 0) return
        val w = voiceOrb.width.takeIf { it > 0 } ?: dp(78)
        val h = voiceOrb.height.takeIf { it > 0 } ?: dp(34)
        val maxX = maxOf(safeLeftInset, rootW - w - safeRightInset).toFloat()
        val maxY = maxOf(safeTopInset, rootH - h - safeBottomInset).toFloat()
        val fx = floatingOrb.translationX.coerceIn(safeLeftInset.toFloat(), maxX)
        val fyBelow = floatingOrb.translationY + (floatingOrb.height.takeIf { it > 0 } ?: dp(36)) + dp(10)
        val fy = if (fyBelow <= maxY) fyBelow else (floatingOrb.translationY - h - dp(10)).coerceIn(safeTopInset.toFloat(), maxY)
        voiceOrb.translationX = fx
        voiceOrb.translationY = fy
    }

    private fun ensureLiveVoiceClient(): MeshLiveVoiceClient {
        liveVoiceClient?.let { return it }
        val created = MeshLiveVoiceClient(this)
        created.connect(
            deviceId = deviceId,
            deviceName = deviceName,
            isPhone = isPhoneTarget,
            overrideBaseUrl = overrideBaseUrl,
        )
        liveVoiceClient = created
        liveVoiceJob?.cancel()
        liveVoiceJob = scope.launch {
            created.state.collect { ui ->
                renderLiveVoiceOverlay(ui)
            }
        }
        return created
    }

    private fun toggleLiveVoiceFromOrb() {
        val granted = ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.RECORD_AUDIO,
        ) == PackageManager.PERMISSION_GRANTED
        if (granted) {
            ensureLiveVoiceClient().toggleVoiceListening(this)
        } else {
            micPermissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    private fun promptTextVoiceCommand() {
        val edit = EditText(this).apply {
            hint = "输入跨设备或网页操控指令，例如：在 workstation 上查天气"
            setSingleLine(false)
            maxLines = 3
        }
        AlertDialog.Builder(this)
            .setTitle("Live 指令 (${deviceName.ifBlank { deviceId }})")
            .setView(edit)
            .setPositiveButton("发送") { _, _ ->
                val text = edit.text?.toString()?.trim().orEmpty()
                if (text.isNotEmpty()) {
                    ensureLiveVoiceClient().sendCommand(text)
                }
            }
            .setNegativeButton("取消", null)
            .show()
    }

    private fun renderLiveVoiceOverlay(ui: MeshLiveUiState) {
        if (!::voiceOrb.isInitialized || !::liveVoiceBar.isInitialized) return
        if (isInPictureInPictureMode) {
            voiceOrb.visibility = View.GONE
            liveVoiceBar.visibility = View.GONE
            return
        }
        when (ui.voicePhase) {
            MeshVoiceListeningPhase.Listening -> {
                voiceOrb.background = roundedDrawable(0xE6DC2626.toInt(), 0xFFFCA5A5.toInt(), dp(20))
                voiceOrbLabel.text = "🎤 听中…"
            }
            MeshVoiceListeningPhase.Finalizing, MeshVoiceListeningPhase.Thinking -> {
                voiceOrb.background = roundedDrawable(0xE6D97706.toInt(), 0xFFFDE68A.toInt(), dp(20))
                voiceOrbLabel.text = "🧠 执行"
            }
            MeshVoiceListeningPhase.Speaking -> {
                voiceOrb.background = roundedDrawable(0xE6059669.toInt(), 0xFF6EE7B7.toInt(), dp(20))
                voiceOrbLabel.text = "🔊 打断"
            }
            MeshVoiceListeningPhase.Idle -> {
                voiceOrb.background = roundedDrawable(0xD9111622.toInt(), 0x883B82F6.toInt(), dp(20))
                voiceOrbLabel.text = "🎤 声控"
            }
        }

        val confirm = ui.pendingConfirms.firstOrNull()
        val displayMsg = when {
            confirm != null -> "⚠ ${confirm.summary}"
            ui.voicePhase == MeshVoiceListeningPhase.Listening ->
                ui.partialTranscript.takeIf { it.isNotBlank() }?.let { "🎙 $it" } ?: "🎙 正在聆听（再点发送）"
            ui.voicePhase == MeshVoiceListeningPhase.Finalizing -> "🎙 正在识别…"
            ui.voicePhase == MeshVoiceListeningPhase.Thinking -> ui.statusText.ifBlank { "🧠 正在执行…" }
            ui.lastError.isNotBlank() -> "⚠ ${ui.lastError}"
            ui.statusText.isNotBlank() -> ui.statusText
            else -> ""
        }

        val shouldStayOpen = confirm != null || ui.voicePhase != MeshVoiceListeningPhase.Idle || ui.busy
        if (displayMsg.isEmpty() || (!shouldStayOpen && displayMsg == liveVoiceDismissedText)) {
            liveVoiceBar.visibility = View.GONE
            liveVoiceClearJob?.cancel()
            return
        }
        if (displayMsg != liveVoiceDismissedText && shouldStayOpen) {
            liveVoiceDismissedText = ""
        }

        liveVoiceStatusText.text = "[${ui.targetDeviceName}] $displayMsg"
        liveVoiceActionsRow.removeAllViews()
        if (confirm != null) {
            val denyBtn = makeCompactChip("拒绝", 0xFF334155.toInt(), 0xFF64748B.toInt()).apply {
                setOnClickListener { ensureLiveVoiceClient().respondConfirm(confirm.confirmId, false) }
            }
            val allowBtn = makeCompactChip("允许", 0xFFD97706.toInt(), 0xFFFBBF24.toInt()).apply {
                setOnClickListener { ensureLiveVoiceClient().respondConfirm(confirm.confirmId, true) }
            }
            liveVoiceActionsRow.addView(denyBtn)
            liveVoiceActionsRow.addView(
                allowBtn,
                LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                ).apply { leftMargin = dp(8) },
            )
        } else {
            val stopBtn = makeCompactChip("急停", 0x99EF4444.toInt(), 0xFFEF4444.toInt()).apply {
                setOnClickListener { ensureLiveVoiceClient().emergencyStop() }
            }
            val hideBtn = makeCompactChip("收起", 0x801E293B.toInt(), 0xFF475569.toInt()).apply {
                setOnClickListener {
                    liveVoiceDismissedText = displayMsg
                    liveVoiceBar.visibility = View.GONE
                }
            }
            liveVoiceActionsRow.addView(stopBtn)
            liveVoiceActionsRow.addView(
                hideBtn,
                LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                ).apply { leftMargin = dp(8) },
            )
        }
        liveVoiceBar.visibility = View.VISIBLE

        liveVoiceClearJob?.cancel()
        if (!shouldStayOpen) {
            liveVoiceClearJob = scope.launch {
                kotlinx.coroutines.delay(5500L)
                liveVoiceDismissedText = displayMsg
                liveVoiceBar.visibility = View.GONE
            }
        }
    }

    private fun scheduleOrbDim() {
        uiHandler.removeCallbacks(orbDimTask)
        if (!toolbarExpanded && !isInPictureInPictureMode) {
            uiHandler.postDelayed(orbDimTask, 3200L)
        }
    }

    private fun refreshControlSheetModeUi() {
        androidControlsGroup.visibility = if (remoteAndroidUi) View.VISIBLE else View.GONE
        pcControlsGroup.visibility = if (remoteAndroidUi) View.GONE else View.VISIBLE
        layoutSwitchChip.text = if (remoteAndroidUi) "手机键位 ⇄" else "电脑键位 ⇄"
        takeoverBtn.visibility = if (isPhoneTarget) View.GONE else View.VISIBLE
        updateTouchModeSegments()
    }

    private fun updateTouchModeSegments() {
        val cur = if (::touchController.isInitialized) touchController.mode else RemoteTouchController.MODE_DIRECT
        styleSegmentItem(modeDirectSeg, cur == RemoteTouchController.MODE_DIRECT)
        styleSegmentItem(modeTrackpadSeg, cur == RemoteTouchController.MODE_TRACKPAD)
    }

    private fun selectTouchMode(mode: Int) {
        touchController.setMode(mode)
        RemoteControlSessionManager.setTouchMode(mode)
        if (mode != RemoteTouchController.MODE_DIRECT) {
            touchController.resetZoom()
        }
        updateTouchModeSegments()
        syncCursorOverlay()
        setToolbarExpanded(false)
        Toast.makeText(
            this,
            if (mode == RemoteTouchController.MODE_DIRECT) {
                "直触模式：单指点击/实时拖拽，双指捏合缩放"
            } else {
                "触控板模式：单指移光标，双击按住拖拽，双指右键/滚轮"
            },
            Toast.LENGTH_SHORT,
        ).show()
    }

    private fun selectFitMode(mode: Int) {
        fitMode = mode
        getSharedPreferences(PREFS_NAME, MODE_PRIVATE).edit().putInt(PREF_FIT_MODE, mode).apply()
        touchController.setFitMode(mode)
        touchController.resetZoom()
        updateSurfaceLayout()
        refreshStreamParamsUi()
        val msg = when (mode) {
            RemoteViewportMath.FIT_COVER -> "裁边满屏：已消除黑边，双指可拖动查看边缘"
            RemoteViewportMath.FIT_STRETCH -> "拉伸铺满：无黑边、无裁剪"
            else -> "完整适应：保持原始画面比例"
        }
        Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()
    }

    private fun applyLiveStreamParams(newFps: Int?, newBitrateMbps: Int?) {
        val prefs = getSharedPreferences(PREFS_NAME, MODE_PRIVATE).edit()
        if (newFps != null) {
            reqFps = newFps
            prefs.putInt(PREF_FPS, newFps)
        }
        if (newBitrateMbps != null) {
            reqBitrateMbps = newBitrateMbps
            prefs.putInt(PREF_BITRATE_MBPS, newBitrateMbps)
        }
        prefs.apply()
        refreshStreamParamsUi()
        RemoteControlSessionManager.setStreamParams(fps = newFps, bitrateMbps = newBitrateMbps)
        updateTelemetryHud()
        val msg = if (newFps != null) {
            "已实时切换远端帧率 → $newFps FPS"
        } else {
            "已实时切换远端码率上限 → ${newBitrateMbps}M"
        }
        Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()
    }

    private fun refreshStreamParamsUi() {
        styleSegmentItem(fitContainSeg, fitMode == RemoteViewportMath.FIT_CONTAIN)
        styleSegmentItem(fitCoverSeg, fitMode == RemoteViewportMath.FIT_COVER)
        styleSegmentItem(fitStretchSeg, fitMode == RemoteViewportMath.FIT_STRETCH)
        FPS_OPTIONS.forEachIndexed { idx, fpsOpt ->
            fpsButtons[idx]?.let { styleSheetTile(it, reqFps == fpsOpt) }
        }
        BITRATE_OPTIONS_MBPS.forEachIndexed { idx, mbpsOpt ->
            bitrateButtons[idx]?.let { styleSheetTile(it, reqBitrateMbps == mbpsOpt) }
        }
    }

    private fun toggleOrientationManual() {
        landscapeLocked = !landscapeLocked
        RemoteControlSessionManager.setLandscapeLocked(landscapeLocked)
        requestedOrientation = if (landscapeLocked) {
            ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        } else {
            ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        }
    }

    private fun toggleKeyBar() {
        keyBarVisible = !keyBarVisible
        keyBarScroll.visibility = if (keyBarVisible) View.VISIBLE else View.GONE
        styleSheetTile(keyBarBtn, keyBarVisible)
    }

    private fun showSoftKeyboard() {
        imeView.requestFocus()
        imeView.postDelayed({
            val imm = getSystemService(INPUT_METHOD_SERVICE) as? InputMethodManager
            imm?.showSoftInput(imeView, InputMethodManager.SHOW_IMPLICIT)
        }, 80L)
    }

    private fun openDisplayPicker() {
        if (displays.isEmpty()) {
            RemoteControlSessionManager.requestRefresh()
            Toast.makeText(this, "当前主机仅检测到 1 个显示器，已刷新画面", Toast.LENGTH_SHORT).show()
            return
        }
        val labels = displays.map { d ->
            val dims = if (d.width > 0 && d.height > 0) " (${d.width}×${d.height})" else ""
            val mark = if (selectedDisplay == d.name || (selectedDisplay == "auto" && d.primary)) "✓ " else ""
            "$mark${d.label}$dims"
        }.toTypedArray()
        AlertDialog.Builder(this)
            .setTitle("选择远端显示器")
            .setItems(labels) { _, which ->
                val picked = displays.getOrNull(which) ?: return@setItems
                selectedDisplay = picked.name
                RemoteControlSessionManager.selectDesktopDisplay(picked.name)
                Toast.makeText(this, "已切换显示器：${picked.label}", Toast.LENGTH_SHORT).show()
            }
            .setNegativeButton("取消", null)
            .show()
    }

    private fun openVirtualDisplayPicker() {
        val opts = buildList {
            add(0 to "主屏幕")
            virtualSessions.forEach { s -> add(s.displayId to "${s.label} (#${s.displayId})") }
        }
        val labels = opts.map { (id, label) ->
            if (id == selectedDisplayId) "✓ $label" else label
        }.toTypedArray()
        AlertDialog.Builder(this)
            .setTitle("选择手机主屏幕 / 隔离屏")
            .setItems(labels) { _, which ->
                val (id, label) = opts.getOrNull(which) ?: return@setItems
                selectedDisplayId = id
                RemoteControlSessionManager.selectPhoneDisplay(id)
                Toast.makeText(this, "已切换至 $label", Toast.LENGTH_SHORT).show()
            }
            .setNegativeButton("取消", null)
            .show()
    }

    private fun clipboardActionParams(text: String? = null): OrgJsonObject {
        val params = OrgJsonObject()
        if (text != null) {
            params.put("text", text.take(MAX_CLIPBOARD_CHARS))
        }
        if (selectedDisplay.equals("ISO-X11", ignoreCase = true)) {
            params.put("display", "ISO-X11")
        } else if (selectedDisplay.equals("ISO-WIN", ignoreCase = true) || selectedDisplay == "@virtual") {
            params.put("display", selectedDisplay)
        }
        return params
    }

    private fun readLocalAndroidClipboardText(): String? {
        val cm = clipboardManagerRef ?: (getSystemService(CLIPBOARD_SERVICE) as? ClipboardManager)
        val clip = runCatching { cm?.primaryClip }.getOrNull() ?: return null
        if (clip.itemCount <= 0) return null
        val text = runCatching { clip.getItemAt(0)?.coerceToText(this)?.toString() }.getOrNull()
        return text?.takeIf { it.isNotEmpty() && it.length <= MAX_CLIPBOARD_CHARS }
    }

    private fun writeLocalAndroidClipboardText(text: String): Boolean {
        val cm = clipboardManagerRef ?: (getSystemService(CLIPBOARD_SERVICE) as? ClipboardManager) ?: return false
        return runCatching {
            cm.setPrimaryClip(ClipData.newPlainText("Astmora Remote", text))
            true
        }.getOrDefault(false)
    }

    private fun resetAutoClipboardState() {
        lastAutoLocalClip = null
        lastAutoRemoteClip = null
        clipboardSeeded = false
        clipboardSeedTargetKey = ""
        stopClipboardPollLoop()
        clipboardCopyPullJob?.cancel()
    }

    private fun maybeSyncClipboardLifecycle() {
        val targetKey = "$deviceId|$selectedDisplay"
        if (targetKey != clipboardSeedTargetKey) {
            resetAutoClipboardState()
            clipboardSeedTargetKey = targetKey
        }
        if (!autoClipboardSync || streamStatus != RemoteStreamStatus.Live || deviceId.isBlank()) {
            stopClipboardPollLoop()
            return
        }
        if (!clipboardSeeded) {
            clipboardSeeded = true
            scope.launch {
                val res = withContext(Dispatchers.IO) {
                    RemoteControlApi.invokeAction(
                        context = this@RemoteDesktopActivity,
                        deviceId = deviceId,
                        action = "clipboard.get",
                        params = clipboardActionParams(),
                        overrideBaseUrl = overrideBaseUrl,
                    )
                }
                res.onSuccess { obj ->
                    val text = obj.optString("text", "")
                    if (text.isNotEmpty()) {
                        lastAutoRemoteClip = text
                    }
                }
                if (hasWindowFocus()) {
                    syncLocalClipboardToRemoteAuto()
                    ensureClipboardPollLoop()
                }
            }
        } else if (hasWindowFocus()) {
            ensureClipboardPollLoop()
        }
    }

    private fun ensureClipboardPollLoop() {
        if (!autoClipboardSync || streamStatus != RemoteStreamStatus.Live || deviceId.isBlank()) return
        if (clipboardPollJob?.isActive == true) return
        clipboardPollJob = scope.launch {
            while (isActive && autoClipboardSync && streamStatus == RemoteStreamStatus.Live) {
                delay(2500L)
                if (hasWindowFocus()) {
                    syncRemoteClipboardToLocalAuto()
                }
            }
        }
    }

    private fun stopClipboardPollLoop() {
        clipboardPollJob?.cancel()
        clipboardPollJob = null
    }

    private suspend fun syncLocalClipboardToRemoteAuto(): Boolean {
        if (!autoClipboardSync || deviceId.isBlank() || clipboardPushInFlight) return false
        val localText = readLocalAndroidClipboardText() ?: return false
        if (localText == lastAutoLocalClip) return false
        clipboardPushInFlight = true
        return try {
            val res = withContext(Dispatchers.IO) {
                RemoteControlApi.invokeAction(
                    context = this@RemoteDesktopActivity,
                    deviceId = deviceId,
                    action = "clipboard.set",
                    params = clipboardActionParams(localText),
                    overrideBaseUrl = overrideBaseUrl,
                )
            }
            if (res.isSuccess) {
                lastAutoLocalClip = localText
                lastAutoRemoteClip = localText
                true
            } else {
                false
            }
        } finally {
            clipboardPushInFlight = false
        }
    }

    private suspend fun syncRemoteClipboardToLocalAuto(): Boolean {
        if (!autoClipboardSync || deviceId.isBlank() || clipboardPullInFlight) return false
        clipboardPullInFlight = true
        return try {
            val res = withContext(Dispatchers.IO) {
                RemoteControlApi.invokeAction(
                    context = this@RemoteDesktopActivity,
                    deviceId = deviceId,
                    action = "clipboard.get",
                    params = clipboardActionParams(),
                    overrideBaseUrl = overrideBaseUrl,
                )
            }
            val remoteText = res.getOrNull()?.optString("text", "").orEmpty()
            if (remoteText.isEmpty() || remoteText.length > MAX_CLIPBOARD_CHARS) return false
            if (remoteText == lastAutoRemoteClip) return false
            val wrote = writeLocalAndroidClipboardText(remoteText)
            lastAutoRemoteClip = remoteText
            if (wrote) {
                lastAutoLocalClip = remoteText
            }
            wrote
        } finally {
            clipboardPullInFlight = false
        }
    }

    private fun scheduleAfterRemoteCopyPull() {
        if (!autoClipboardSync || streamStatus != RemoteStreamStatus.Live) return
        clipboardCopyPullJob?.cancel()
        clipboardCopyPullJob = scope.launch {
            delay(200L)
            if (!syncRemoteClipboardToLocalAuto()) {
                delay(360L)
                syncRemoteClipboardToLocalAuto()
            }
        }
    }

    private fun pushLocalClipboardNow() {
        val text = readLocalAndroidClipboardText().orEmpty()
        if (text.isEmpty()) {
            Toast.makeText(this, "手机剪贴板为空", Toast.LENGTH_SHORT).show()
            return
        }
        scope.launch {
            val res = withContext(Dispatchers.IO) {
                RemoteControlApi.invokeAction(
                    context = this@RemoteDesktopActivity,
                    deviceId = deviceId,
                    action = "clipboard.set",
                    params = clipboardActionParams(text),
                    overrideBaseUrl = overrideBaseUrl,
                )
            }
            res.fold(
                onSuccess = {
                    lastAutoLocalClip = text
                    lastAutoRemoteClip = text
                    Toast.makeText(this@RemoteDesktopActivity, "已发送剪贴板到远端", Toast.LENGTH_SHORT).show()
                },
                onFailure = { Toast.makeText(this@RemoteDesktopActivity, "发送剪贴板失败：${it.message}", Toast.LENGTH_SHORT).show() },
            )
        }
    }

    private fun pullRemoteClipboardNow() {
        scope.launch {
            val res = withContext(Dispatchers.IO) {
                RemoteControlApi.invokeAction(
                    context = this@RemoteDesktopActivity,
                    deviceId = deviceId,
                    action = "clipboard.get",
                    params = clipboardActionParams(),
                    overrideBaseUrl = overrideBaseUrl,
                )
            }
            res.fold(
                onSuccess = { obj ->
                    val text = obj.optString("text", "")
                    if (text.isBlank()) {
                        Toast.makeText(this@RemoteDesktopActivity, "远端剪贴板为空", Toast.LENGTH_SHORT).show()
                    } else {
                        val wrote = writeLocalAndroidClipboardText(text)
                        lastAutoRemoteClip = text
                        if (wrote) lastAutoLocalClip = text
                        Toast.makeText(this@RemoteDesktopActivity, "已复制到手机剪贴板", Toast.LENGTH_SHORT).show()
                    }
                },
                onFailure = { Toast.makeText(this@RemoteDesktopActivity, "读取远端剪贴板失败：${it.message}", Toast.LENGTH_SHORT).show() },
            )
        }
    }

    private fun sendPhoneNavKey(key: String) {
        RemoteControlSessionManager.sendInput(OrgJsonObject().put("operation", "key").put("key", key))
    }

    private fun sendDesktopKey(keyName: String) {
        if (isPhoneTarget) {
            val mapped = when (keyName.lowercase()) {
                "escape" -> "back"
                "return", "enter" -> "enter"
                "backspace" -> "delete"
                else -> keyName.lowercase()
            }
            sendPhoneNavKey(mapped)
            return
        }
        val mods = buildList {
            if (modCtrl != MOD_OFF) add("ctrl")
            if (modAlt != MOD_OFF) add("alt")
            if (modShift != MOD_OFF) add("shift")
            if (modWin != MOD_OFF) add("win")
        }
        val finalKey = if (mods.isNotEmpty() && !keyName.contains("+")) {
            (mods + keyName.lowercase()).joinToString("+")
        } else {
            keyName
        }
        val kind = if (finalKey.contains("+")) "hotkey" else "key"
        val normalizedCombo = finalKey.lowercase()
        val isPasteCombo =
            normalizedCombo == "ctrl+v" ||
                normalizedCombo == "ctrl+shift+v" ||
                normalizedCombo == "shift+insert" ||
                normalizedCombo == "win+v" ||
                normalizedCombo == "super+v" ||
                normalizedCombo == "cmd+v"
        val isCopyCombo =
            normalizedCombo == "ctrl+c" ||
                normalizedCombo == "ctrl+x" ||
                normalizedCombo == "ctrl+shift+c" ||
                normalizedCombo == "ctrl+insert" ||
                normalizedCombo == "win+c" ||
                normalizedCombo == "win+x" ||
                normalizedCombo == "super+c" ||
                normalizedCombo == "super+x" ||
                normalizedCombo == "cmd+c" ||
                normalizedCombo == "cmd+x"

        releaseOnceModifiers()
        if (isPasteCombo && autoClipboardSync && streamStatus == RemoteStreamStatus.Live) {
            scope.launch {
                withTimeoutOrNull(450L) { syncLocalClipboardToRemoteAuto() }
                RemoteControlSessionManager.sendInput(OrgJsonObject().put("kind", kind).put("key", finalKey))
            }
            return
        }
        RemoteControlSessionManager.sendInput(OrgJsonObject().put("kind", kind).put("key", finalKey))
        if (isCopyCombo) {
            scheduleAfterRemoteCopyPull()
        }
    }

    private fun sendCommitText(raw: CharSequence) {
        val text = raw.toString()
        if (text.isEmpty()) return
        val hasMod = !isPhoneTarget && (modCtrl != MOD_OFF || modAlt != MOD_OFF || modWin != MOD_OFF)
        if (hasMod && text.length == 1) {
            sendDesktopKey(text.lowercase())
            return
        }
        if (isPhoneTarget) {
            RemoteControlSessionManager.sendInput(OrgJsonObject().put("operation", "type").put("text", text))
        } else {
            RemoteControlSessionManager.sendInput(OrgJsonObject().put("kind", "text").put("text", text).put("submit", false))
        }
    }

    private fun buildKeyBar(): HorizontalScrollView {
        val scroll = HorizontalScrollView(this).apply {
            isHorizontalScrollBarEnabled = false
            visibility = View.GONE
        }
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = pillDrawable(0xD80F172A.toInt(), 0xFF334155.toInt())
            setPadding(dp(8), dp(5), dp(8), dp(5))
        }

        ctrlModBtn = makeKeyBarButton("Ctrl").apply {
            setOnClickListener {
                modCtrl = (modCtrl + 1) % 3
                styleModifierButton(this, modCtrl)
            }
        }
        bar.addView(ctrlModBtn)

        altModBtn = makeKeyBarButton("Alt").apply {
            setOnClickListener {
                modAlt = (modAlt + 1) % 3
                styleModifierButton(this, modAlt)
            }
        }
        bar.addView(altModBtn)

        shiftModBtn = makeKeyBarButton("Shift").apply {
            setOnClickListener {
                modShift = (modShift + 1) % 3
                styleModifierButton(this, modShift)
            }
        }
        bar.addView(shiftModBtn)

        winModBtn = makeKeyBarButton("Win").apply {
            setOnClickListener {
                modWin = (modWin + 1) % 3
                styleModifierButton(this, modWin)
            }
        }
        bar.addView(winModBtn)

        val keys = listOf(
            "Esc" to "Escape",
            "Tab" to "Tab",
            "退格" to "BackSpace",
            "Del" to "Delete",
            "←" to "Left",
            "↑" to "Up",
            "↓" to "Down",
            "→" to "Right",
            "Ctrl+C" to "ctrl+c",
            "Ctrl+V" to "ctrl+v",
            "Ctrl+Z" to "ctrl+z",
            "Alt+Tab" to "alt+tab",
            "Win+D" to "win+d",
            "F11" to "F11",
        )
        keys.forEach { (label, keySpec) ->
            bar.addView(
                makeKeyBarButton(label).apply {
                    setOnClickListener { sendDesktopKey(keySpec) }
                },
            )
        }

        scroll.addView(bar)
        return scroll
    }

    private fun releaseOnceModifiers() {
        if (modCtrl == MOD_ONCE) {
            modCtrl = MOD_OFF
            styleModifierButton(ctrlModBtn, MOD_OFF)
        }
        if (modAlt == MOD_ONCE) {
            modAlt = MOD_OFF
            styleModifierButton(altModBtn, MOD_OFF)
        }
        if (modShift == MOD_ONCE) {
            modShift = MOD_OFF
            styleModifierButton(shiftModBtn, MOD_OFF)
        }
        if (modWin == MOD_ONCE) {
            modWin = MOD_OFF
            styleModifierButton(winModBtn, MOD_OFF)
        }
    }

    private fun styleModifierButton(btn: Button, state: Int) {
        when (state) {
            MOD_ONCE -> btn.background = pillDrawable(0xFF2563EB.toInt(), 0xFF60A5FA.toInt())
            MOD_LOCKED -> btn.background = pillDrawable(0xFF059669.toInt(), 0xFF34D399.toInt())
            else -> btn.background = pillDrawable(0xFF1E293B.toInt(), 0xFF475569.toInt())
        }
    }

    // ── Direct System IME Bridge (zero web text-box!) ──
    private inner class ImeBridgeView(context: Context) : View(context) {
        init {
            isFocusable = true
            isFocusableInTouchMode = true
        }

        override fun onCheckIsTextEditor(): Boolean = true

        override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
            outAttrs.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            outAttrs.imeOptions = EditorInfo.IME_ACTION_SEND or EditorInfo.IME_FLAG_NO_FULLSCREEN
            return object : BaseInputConnection(this, false) {
                override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
                    if (!text.isNullOrEmpty()) {
                        sendCommitText(text)
                    }
                    return true
                }

                override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
                    repeat(beforeLength.coerceAtLeast(1)) {
                        sendDesktopKey("BackSpace")
                    }
                    return true
                }

                override fun sendKeyEvent(event: KeyEvent): Boolean {
                    if (event.action == KeyEvent.ACTION_DOWN) {
                        when (event.keyCode) {
                            KeyEvent.KEYCODE_DEL -> {
                                sendDesktopKey("BackSpace")
                                return true
                            }
                            KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> {
                                sendDesktopKey("Return")
                                return true
                            }
                            KeyEvent.KEYCODE_TAB -> {
                                sendDesktopKey("Tab")
                                return true
                            }
                            KeyEvent.KEYCODE_ESCAPE -> {
                                sendDesktopKey("Escape")
                                return true
                            }
                            KeyEvent.KEYCODE_DPAD_UP -> {
                                sendDesktopKey("Up")
                                return true
                            }
                            KeyEvent.KEYCODE_DPAD_DOWN -> {
                                sendDesktopKey("Down")
                                return true
                            }
                            KeyEvent.KEYCODE_DPAD_LEFT -> {
                                sendDesktopKey("Left")
                                return true
                            }
                            KeyEvent.KEYCODE_DPAD_RIGHT -> {
                                sendDesktopKey("Right")
                                return true
                            }
                        }
                    }
                    return super.sendKeyEvent(event)
                }

                override fun performEditorAction(actionCode: Int): Boolean {
                    sendDesktopKey("Return")
                    return true
                }
            }
        }
    }

    // ── Styled Native UI Helpers ──
    private fun makeDivider(): View = View(this).apply {
        setBackgroundColor(0x2294A3B8)
        layoutParams = LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, dp(1)).apply {
            topMargin = dp(12)
            bottomMargin = dp(10)
        }
    }

    private fun makeSectionCaption(text: String): TextView = TextView(this).apply {
        this.text = text
        setTextColor(0xFF94A3B8.toInt())
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
        setPadding(dp(2), dp(8), dp(2), dp(5))
    }

    private fun makeSegmentItem(label: String): TextView = TextView(this).apply {
        text = label
        gravity = Gravity.CENTER
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f)
        setTypeface(null, Typeface.BOLD)
        setTextColor(0xFF94A3B8.toInt())
    }

    private fun styleSegmentItem(item: TextView, active: Boolean) {
        if (active) {
            item.background = roundedDrawable(0xFF2563EB.toInt(), 0xFF3B82F6.toInt(), dp(11))
            item.setTextColor(Color.WHITE)
        } else {
            item.background = null
            item.setTextColor(0xFF94A3B8.toInt())
        }
    }

    private fun addAccentTileToRow(row: LinearLayout, label: String, onClick: () -> Unit): Button {
        val btn = Button(this).apply {
            isAllCaps = false
            text = label
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            setTypeface(null, Typeface.BOLD)
            setTextColor(0xFFBAE6FD.toInt())
            minWidth = 0
            minimumWidth = 0
            minHeight = 0
            minimumHeight = 0
            setPadding(dp(4), dp(8), dp(4), dp(8))
            background = roundedDrawable(0x2B0EA5E9, 0x6638BDF8, dp(12))
            setOnClickListener { onClick() }
        }
        val lp = LinearLayout.LayoutParams(0, dp(38), 1f).apply {
            if (row.childCount > 0) leftMargin = dp(6)
        }
        btn.layoutParams = lp
        row.addView(btn)
        return btn
    }

    private fun addTileToRow(row: LinearLayout, label: String, active: Boolean, onClick: () -> Unit): Button {
        val btn = Button(this).apply {
            isAllCaps = false
            text = label
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            setTypeface(null, Typeface.BOLD)
            minWidth = 0
            minimumWidth = 0
            minHeight = 0
            minimumHeight = 0
            setPadding(dp(4), dp(8), dp(4), dp(8))
            setOnClickListener { onClick() }
        }
        val lp = LinearLayout.LayoutParams(0, dp(40), 1f).apply {
            if (row.childCount > 0) leftMargin = dp(6)
        }
        btn.layoutParams = lp
        styleSheetTile(btn, active)
        row.addView(btn)
        return btn
    }

    private fun addCompactOptionTile(row: LinearLayout, label: String, active: Boolean, onClick: () -> Unit): Button {
        val btn = Button(this).apply {
            isAllCaps = false
            text = label
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f)
            setTypeface(null, Typeface.BOLD)
            minWidth = 0
            minimumWidth = 0
            minHeight = 0
            minimumHeight = 0
            setPadding(dp(2), dp(6), dp(2), dp(6))
            setOnClickListener { onClick() }
        }
        val lp = LinearLayout.LayoutParams(0, dp(36), 1f).apply {
            if (row.childCount > 0) leftMargin = dp(6)
        }
        btn.layoutParams = lp
        styleSheetTile(btn, active)
        row.addView(btn)
        return btn
    }

    private fun styleSheetTile(btn: Button, active: Boolean) {
        if (active) {
            btn.background = roundedDrawable(0x332563EB, 0xFF3B82F6.toInt(), dp(12))
            btn.setTextColor(0xFF93C5FD.toInt())
        } else {
            btn.background = roundedDrawable(0xFF1A2233.toInt(), 0xFF283548.toInt(), dp(12))
            btn.setTextColor(0xFFF1F5F9.toInt())
        }
    }

    private fun makeSheetPillButton(label: String, destructive: Boolean): Button = Button(this).apply {
        isAllCaps = false
        text = label
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
        setTypeface(null, Typeface.BOLD)
        setTextColor(if (destructive) 0xFFFCA5A5.toInt() else Color.WHITE)
        minWidth = 0
        minimumWidth = 0
        minHeight = 0
        minimumHeight = 0
        setPadding(dp(14), dp(6), dp(14), dp(6))
        background = if (destructive) {
            roundedDrawable(0x33EF4444, 0x66EF4444, dp(14))
        } else {
            roundedDrawable(0xFF2563EB.toInt(), 0xFF3B82F6.toInt(), dp(14))
        }
    }

    private fun makeCompactChip(label: String, fill: Int, stroke: Int): Button = Button(this).apply {
        isAllCaps = false
        text = label
        setTextColor(Color.WHITE)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
        setTypeface(null, Typeface.BOLD)
        minWidth = 0
        minimumWidth = 0
        minHeight = 0
        minimumHeight = 0
        setPadding(dp(14), dp(7), dp(14), dp(7))
        background = pillDrawable(fill, stroke)
        elevation = dp(6).toFloat()
    }

    private fun makeKeyBarButton(label: String): Button = Button(this).apply {
        isAllCaps = false
        text = label
        setTextColor(Color.WHITE)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
        minWidth = 0
        minimumWidth = 0
        minHeight = 0
        minimumHeight = 0
        setPadding(dp(10), dp(6), dp(10), dp(6))
        layoutParams = LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.WRAP_CONTENT,
            LinearLayout.LayoutParams.WRAP_CONTENT,
        ).apply { rightMargin = dp(6) }
        background = pillDrawable(0xFF1E293B.toInt(), 0xFF475569.toInt())
    }

    private fun roundedDrawable(fill: Int, stroke: Int, radiusPx: Int): GradientDrawable =
        GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = radiusPx.toFloat()
            setColor(fill)
            if (stroke != 0) setStroke(dp(1), stroke)
        }

    private fun pillDrawable(fill: Int, stroke: Int): GradientDrawable =
        roundedDrawable(fill, stroke, dp(18))

    private fun circleDrawable(fill: Int): GradientDrawable =
        GradientDrawable().apply {
            shape = GradientDrawable.OVAL
            setColor(fill)
        }

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).roundToInt()
}
