package ai.astmora.workbench

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.graphics.SurfaceTexture
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionConfig
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.Process
import android.util.DisplayMetrics
import android.util.Log
import android.view.Display
import android.view.Surface
import android.view.WindowManager
import android.widget.Toast
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import org.json.JSONObject
import java.io.IOException
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference

/**
 * 免 Root / 免 Shizuku 远程控制硬件 H.264 投屏前台服务（基于 Android MediaProjection）：
 * - 持有一次用户授权的 MediaProjection 与单一 VirtualDisplay（完全兼容 Android 14/15/16 单次 token 约束）；
 * - 空闲时仅保留待命 VirtualDisplay（不占用编码器/GPU），远控连接建立时按需启动硬件 H.264 编码器；
 * - 直接输出与 `ShellH264Streamer` / `MobileStreamUplink` 字节级一致的 `0x02` H.264 与 `0x03` PCM16LE 帧；
 * - 自动适配横竖屏旋转与动态码率/IDR 请求；通知栏提供一键「停止投屏」撤销授权。
 */
class ControlMediaProjectionService : Service() {

    interface StreamConsumer {
        fun onMeta(metaJson: String)
        fun onH264Packet(wsPacket: ByteArray, isKeyframe: Boolean)
        fun onAudioPacket(wsPacket: ByteArray)
        fun onNotice(message: String)
        fun onError(message: String)
        fun onClosed(reason: String)
    }

    interface StreamHandle {
        fun requestKeyframe()
        fun setBitrate(bitrateBps: Int)
        fun updateConfig(fps: Int?, maxEdge: Int?, bitrateBps: Int?)
        fun setAudioEnabled(enabled: Boolean)
        fun stop()
    }

    companion object {
        private const val TAG = "AstmoraControlMP"
        private const val CHANNEL_ID = "astmora_control_projection"
        private const val NOTIF_ID = 4395
        private const val ACTION_START = "ai.astmora.workbench.action.CONTROL_MP_START"
        private const val ACTION_STOP = "ai.astmora.workbench.action.CONTROL_MP_STOP"
        private const val EXTRA_RESULT_CODE = "result_code"
        private const val EXTRA_RESULT_DATA = "result_data"

        private const val WS_BIN_H264_MAGIC: Byte = 0x02
        private const val WS_BIN_AUDIO_MAGIC: Byte = 0x03
        private const val AUDIO_CODEC_PCM16LE: Byte = 0x01
        private const val VIDEO_FLAG_KEYFRAME: Byte = 0x01
        private const val H264_HEADER_BYTES = 14
        private const val AUDIO_HEADER_BYTES = 16
        private const val KEYFRAME_COOLDOWN_MS = 350L

        private val _projectionActiveFlow = MutableStateFlow(false)
        val projectionActiveFlow: StateFlow<Boolean> = _projectionActiveFlow.asStateFlow()

        @Volatile
        private var activeInstance: ControlMediaProjectionService? = null

        @Volatile
        private var lastErrorMessage: String = ""

        @JvmStatic
        fun isReady(): Boolean = activeInstance?.hasLiveProjection() == true

        @JvmStatic
        fun isStreaming(): Boolean = activeInstance?.activeStream?.get() != null

        @JvmStatic
        fun lastError(): String = lastErrorMessage

        @JvmStatic
        fun hasAudioPermission(context: Context): Boolean =
            ContextCompat.checkSelfPermission(
                context.applicationContext,
                Manifest.permission.RECORD_AUDIO,
            ) == PackageManager.PERMISSION_GRANTED

        @JvmStatic
        fun onAudioPermissionGranted() {
            val session = activeInstance?.activeStream?.get() ?: return
            if (session.consumePendingAudioEnable()) {
                session.setAudioEnabled(true)
            }
        }

        @JvmStatic
        fun onAudioPermissionDenied() {
            val session = activeInstance?.activeStream?.get() ?: return
            session.clearPendingAudioEnable()
            session.notifyClient("手机未授予录音权限，无法捕获媒体声音；可在手机系统设置中为 Astmora 开启麦克风权限")
        }

        @JvmStatic
        fun clearLastError() {
            lastErrorMessage = ""
        }

        @JvmStatic
        fun recordUserCancelled() {
            lastErrorMessage = "cancelled: 用户取消了屏幕投屏授权"
        }

        @JvmStatic
        fun createCaptureIntent(mgr: MediaProjectionManager): Intent =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                mgr.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay())
            } else {
                mgr.createScreenCaptureIntent()
            }

        @JvmStatic
        fun startWithConsent(context: Context, resultCode: Int, resultData: Intent) {
            val appCtx = context.applicationContext
            lastErrorMessage = ""
            ControlProjectionPermissionActivity.cancelPromptNotification(appCtx)
            val intent = Intent(appCtx, ControlMediaProjectionService::class.java).apply {
                action = ACTION_START
                putExtra(EXTRA_RESULT_CODE, resultCode)
                putExtra(EXTRA_RESULT_DATA, resultData)
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                appCtx.startForegroundService(intent)
            } else {
                appCtx.startService(intent)
            }
        }

        @JvmStatic
        fun stopService(context: Context) {
            val appCtx = context.applicationContext
            ControlProjectionPermissionActivity.cancelPromptNotification(appCtx)
            val inst = activeInstance
            if (inst != null) {
                inst.teardownAll("用户已停止流畅投屏授权")
                runCatching { inst.stopSelf() }
            } else {
                _projectionActiveFlow.value = false
                runCatching { appCtx.stopService(Intent(appCtx, ControlMediaProjectionService::class.java)) }
            }
        }

        @JvmStatic
        fun startStream(
            fps: Int,
            bitrateBps: Int,
            maxEdge: Int,
            consumer: StreamConsumer,
        ): StreamHandle? {
            val inst = activeInstance ?: return null
            return inst.openStreamSession(fps, bitrateBps, maxEdge, consumer)
        }
    }

    private val mainHandler = Handler(Looper.getMainLooper())
    private val lifecycleLock = Any()
    private val surfaceLock = Any()

    @Volatile
    private var projection: MediaProjection? = null

    @Volatile
    private var virtualDisplay: VirtualDisplay? = null

    @Volatile
    private var idleTexture: SurfaceTexture? = null

    @Volatile
    private var idleSurface: Surface? = null

    @Volatile
    private var currentAttachedSurface: Surface? = null

    private var displayListener: DisplayManager.DisplayListener? = null
    private val activeStream = AtomicReference<ActiveStreamSession?>(null)

    private fun hasLiveProjection(): Boolean = projection != null && virtualDisplay != null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            teardownAll("用户已停止屏幕投屏")
            stopSelf()
            return START_NOT_STICKY
        }

        activeInstance = this
        ensureNotificationChannel()
        val notif = buildNotification(streaming = false)
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(NOTIF_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
            } else {
                startForeground(NOTIF_ID, notif)
            }
        } catch (err: Throwable) {
            val msg = "无法启动投屏前台服务：${err.message ?: err.javaClass.simpleName}"
            lastErrorMessage = msg
            Log.e(TAG, "startForeground failed: $msg", err)
            mainHandler.post { Toast.makeText(applicationContext, msg, Toast.LENGTH_LONG).show() }
            teardownAll(msg)
            stopSelf()
            return START_NOT_STICKY
        }

        val resultCode = intent?.getIntExtra(EXTRA_RESULT_CODE, Activity.RESULT_CANCELED) ?: Activity.RESULT_CANCELED
        @Suppress("DEPRECATION")
        val resultData = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent?.getParcelableExtra(EXTRA_RESULT_DATA, Intent::class.java)
        } else {
            intent?.getParcelableExtra(EXTRA_RESULT_DATA)
        }

        if (resultCode != Activity.RESULT_OK || resultData == null) {
            val msg = "未获得屏幕投屏授权"
            lastErrorMessage = msg
            teardownAll(msg)
            stopSelf()
            return START_NOT_STICKY
        }

        runCatching {
            initProjection(resultCode, resultData)
        }.onFailure { err ->
            val msg = "屏幕投屏初始化失败：${err.message ?: err.javaClass.simpleName}"
            lastErrorMessage = msg
            Log.e(TAG, "initProjection failed: $msg", err)
            mainHandler.post { Toast.makeText(applicationContext, msg, Toast.LENGTH_LONG).show() }
            teardownAll(msg)
            stopSelf()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        teardownAll("屏幕投屏服务已停止")
        if (activeInstance === this) {
            activeInstance = null
        }
        super.onDestroy()
    }

    private fun initProjection(resultCode: Int, data: Intent) {
        synchronized(lifecycleLock) {
            releaseProjectionLocked("刷新投屏授权")
            val mgr = getSystemService(MediaProjectionManager::class.java)
                ?: error("系统不支持 MediaProjection")
            val proj = mgr.getMediaProjection(resultCode, data)
                ?: error("屏幕投屏授权已失效")

            proj.registerCallback(
                object : MediaProjection.Callback() {
                    override fun onStop() {
                        Log.i(TAG, "MediaProjection stopped by system/user")
                        teardownAll("系统已停止屏幕投屏授权")
                        stopSelf()
                    }

                    override fun onCapturedContentResize(width: Int, height: Int) {
                        activeStream.get()?.markGeometryChanged()
                    }

                    override fun onCapturedContentVisibilityChanged(isVisible: Boolean) {
                        if (!isVisible) {
                            activeStream.get()?.notifyClient(
                                "系统「屏幕共享保护」已临时屏蔽当前页面（如通知栏/密码页），可在手机设置中关闭「屏幕共享保护」",
                            )
                        }
                    }
                },
                mainHandler,
            )

            val (physW, physH, dpi) = queryRealDisplaySpec()
            val initDims = computeAlignedDims(physW, physH, 3200)
            var vd: VirtualDisplay? = null
            try {
                vd = proj.createVirtualDisplay(
                    "astmora-control-h264",
                    initDims[0],
                    initDims[1],
                    dpi,
                    DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                    null,
                    null,
                    mainHandler,
                )
            } catch (nullSurfaceErr: Throwable) {
                Log.w(TAG, "createVirtualDisplay(null surface) failed, retrying with idle surface: ${nullSurfaceErr.message}")
                val tex = SurfaceTexture(0).apply { setDefaultBufferSize(16, 16) }
                val surf = Surface(tex)
                idleTexture = tex
                idleSurface = surf
                vd = proj.createVirtualDisplay(
                    "astmora-control-h264",
                    initDims[0],
                    initDims[1],
                    dpi,
                    DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                    surf,
                    null,
                    mainHandler,
                )
            }

            projection = proj
            virtualDisplay = vd
            lastErrorMessage = ""
            registerDisplayListenerLocked()
            _projectionActiveFlow.value = true
            ControlProjectionPermissionActivity.cancelPromptNotification(applicationContext)
            updateNotification(streaming = false)
            mainHandler.post {
                Toast.makeText(applicationContext, "已开启免 Root 流畅远控投屏（H.264）", Toast.LENGTH_SHORT).show()
            }
            Log.i(TAG, "MediaProjection ready (${physW}x${physH} @${dpi}dpi)")
        }
    }

    private fun registerDisplayListenerLocked() {
        unregisterDisplayListenerLocked()
        val dm = getSystemService(DisplayManager::class.java) ?: return
        val listener = object : DisplayManager.DisplayListener {
            override fun onDisplayAdded(displayId: Int) = Unit
            override fun onDisplayRemoved(displayId: Int) = Unit
            override fun onDisplayChanged(displayId: Int) {
                if (displayId == Display.DEFAULT_DISPLAY) {
                    activeStream.get()?.markGeometryChanged()
                }
            }
        }
        dm.registerDisplayListener(listener, mainHandler)
        displayListener = listener
    }

    private fun unregisterDisplayListenerLocked() {
        val listener = displayListener ?: return
        displayListener = null
        runCatching {
            getSystemService(DisplayManager::class.java)?.unregisterDisplayListener(listener)
        }
    }

    private fun openStreamSession(
        fps: Int,
        bitrateBps: Int,
        maxEdge: Int,
        consumer: StreamConsumer,
    ): StreamHandle? {
        val previous = activeStream.getAndSet(null)
        previous?.stopInternal(notifyClosed = true, reason = "已切换到新的远控连接", joinMs = 350L)

        synchronized(lifecycleLock) {
            if (!hasLiveProjection()) return null
            val session = ActiveStreamSession(
                initFps = fps.coerceIn(15, 120),
                initBitrate = bitrateBps.coerceIn(1_000_000, 32_000_000),
                initMaxEdge = maxEdge.coerceIn(720, 3200),
                consumer = consumer,
            )
            activeStream.set(session)
            updateNotification(streaming = true)
            session.start()
            return session
        }
    }

    private fun attachEncoderSurface(surface: Surface, encW: Int, encH: Int, dpi: Int): Boolean {
        synchronized(surfaceLock) {
            val vd = virtualDisplay ?: return false
            // Detach before resizing so Android 14-17 SurfaceFlinger cleanly reallocates full-res
            // mirror buffers instead of scaling inside an older lower-res virtual display buffer.
            runCatching { vd.setSurface(null) }
            vd.resize(encW, encH, dpi)
            vd.setSurface(surface)
            currentAttachedSurface = surface
            return true
        }
    }

    private fun detachSurfaceIfOwner(surface: Surface?) {
        synchronized(surfaceLock) {
            if (surface != null && currentAttachedSurface !== surface) {
                return
            }
            val vd = virtualDisplay ?: return
            val fallbackSurface = idleSurface
            runCatching {
                vd.setSurface(fallbackSurface)
            }
            currentAttachedSurface = fallbackSurface
        }
    }

    private fun teardownAll(reason: String) {
        synchronized(lifecycleLock) {
            releaseProjectionLocked(reason)
        }
    }

    private fun releaseProjectionLocked(reason: String) {
        _projectionActiveFlow.value = false
        val current = activeStream.getAndSet(null)
        current?.stopInternal(notifyClosed = true, reason = reason)
        unregisterDisplayListenerLocked()
        synchronized(surfaceLock) {
            currentAttachedSurface = null
            runCatching { virtualDisplay?.release() }
            virtualDisplay = null
            runCatching { idleSurface?.release() }
            idleSurface = null
            runCatching { idleTexture?.release() }
            idleTexture = null
        }
        runCatching { projection?.stop() }
        projection = null
    }

    private fun updateNotification(streaming: Boolean) {
        runCatching {
            val nm = getSystemService(NotificationManager::class.java)
            nm?.notify(NOTIF_ID, buildNotification(streaming))
        }
    }

    private fun ensureNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(NotificationManager::class.java)
            if (nm.getNotificationChannel(CHANNEL_ID) == null) {
                nm.createNotificationChannel(
                    NotificationChannel(
                        CHANNEL_ID,
                        "流畅远控屏幕投屏",
                        NotificationManager.IMPORTANCE_LOW,
                    ),
                )
            }
        }
    }

    private fun buildNotification(streaming: Boolean): Notification {
        val stopIntent = Intent(this, ControlMediaProjectionService::class.java).apply {
            action = ACTION_STOP
        }
        val stopPending = PendingIntent.getService(
            this,
            1,
            stopIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val openIntent = packageManager.getLaunchIntentForPackage(packageName)
        val contentPending = openIntent?.let {
            PendingIntent.getActivity(
                this,
                2,
                it,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
        }
        val title = if (streaming) "Astmora 正在流畅投屏远控" else "Astmora 流畅远控已就绪"
        val text = if (streaming) {
            "硬件 H.264 投屏中 · 点「停止投屏」可随时撤销授权"
        } else {
            "免 Root 高帧率投屏待命中 · 点「停止投屏」可关闭"
        }
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_lucide_monitor_smartphone)
            .setContentTitle(title)
            .setContentText(text)
            .setOngoing(true)
            .setSilent(true)
            .apply {
                if (contentPending != null) setContentIntent(contentPending)
            }
            .addAction(0, "停止投屏", stopPending)
            .build()
    }

    private fun queryRealDisplaySpec(): Triple<Int, Int, Int> {
        var width = 0
        var height = 0
        var dpi = resources.displayMetrics.densityDpi.coerceIn(120, 640)
        runCatching {
            val wm = getSystemService(WindowManager::class.java)
            if (wm != null) {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    val b = wm.maximumWindowMetrics.bounds
                    width = b.width()
                    height = b.height()
                }
                if (width <= 0 || height <= 0) {
                    val dm = DisplayMetrics()
                    @Suppress("DEPRECATION")
                    wm.defaultDisplay?.getRealMetrics(dm)
                    if (dm.widthPixels > 0 && dm.heightPixels > 0) {
                        width = dm.widthPixels
                        height = dm.heightPixels
                    }
                    if (dm.densityDpi > 0) {
                        dpi = dm.densityDpi.coerceIn(120, 640)
                    }
                }
            }
        }
        if (width <= 0 || height <= 0) {
            val dm = resources.displayMetrics
            width = dm.widthPixels.coerceAtLeast(360)
            height = dm.heightPixels.coerceAtLeast(640)
        }
        return Triple(width, height, dpi)
    }

    private inner class ActiveStreamSession(
        initFps: Int,
        initBitrate: Int,
        initMaxEdge: Int,
        private val consumer: StreamConsumer,
    ) : StreamHandle {
        private val stopped = AtomicBoolean(false)
        private val geometryChanged = AtomicBoolean(false)
        private val keyframeRequested = AtomicBoolean(false)
        private val pendingBitrate = AtomicReference<Int?>(null)
        private val audioEnabled = AtomicBoolean(false)
        private val pendingAudioAfterPerm = AtomicBoolean(false)
        private val codecLock = Any()

        @Volatile
        private var reqFps = initFps

        @Volatile
        private var reqMaxEdge = initMaxEdge

        @Volatile
        private var activeBitrate = initBitrate

        @Volatile
        private var activeCodec: MediaCodec? = null

        @Volatile
        private var lastKeyframeMs = 0L

        @Volatile
        private var workerThread: Thread? = null

        @Volatile
        private var playbackAudioRecord: AudioRecord? = null

        @Volatile
        private var audioThread: Thread? = null

        fun start() {
            workerThread = Thread({ runEncodeLoop() }, "astmora-mp-h264").apply {
                isDaemon = true
                start()
            }
        }

        fun markGeometryChanged() {
            geometryChanged.set(true)
        }

        override fun requestKeyframe() {
            if (stopped.get()) return
            val now = System.currentTimeMillis()
            var applied = false
            synchronized(codecLock) {
                if (now - lastKeyframeMs < KEYFRAME_COOLDOWN_MS) {
                    applied = true
                } else {
                    val c = activeCodec
                    if (c != null) {
                        runCatching {
                            c.setParameters(Bundle().apply {
                                putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
                            })
                            lastKeyframeMs = now
                            applied = true
                        }
                    }
                }
            }
            if (!applied) {
                keyframeRequested.set(true)
            }
        }

        override fun setBitrate(bitrateBps: Int) {
            if (stopped.get()) return
            val clamped = bitrateBps.coerceIn(500_000, 32_000_000)
            pendingBitrate.set(clamped)
            synchronized(codecLock) {
                val c = activeCodec ?: return
                runCatching {
                    c.setParameters(Bundle().apply {
                        putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, clamped)
                    })
                    activeBitrate = clamped
                }
            }
        }

        override fun updateConfig(fps: Int?, maxEdge: Int?, bitrateBps: Int?) {
            if (stopped.get()) return
            if (bitrateBps != null && bitrateBps > 0) {
                setBitrate(bitrateBps)
            }
            var needReconfigure = false
            if (fps != null && fps > 0) {
                val nextFps = fps.coerceIn(15, 120)
                if (nextFps != reqFps) {
                    reqFps = nextFps
                    needReconfigure = true
                }
            }
            if (maxEdge != null && maxEdge > 0) {
                val nextEdge = maxEdge.coerceIn(720, 3200)
                if (nextEdge != reqMaxEdge) {
                    reqMaxEdge = nextEdge
                    needReconfigure = true
                }
            }
            if (needReconfigure) {
                geometryChanged.set(true)
            }
        }

        fun consumePendingAudioEnable(): Boolean = pendingAudioAfterPerm.getAndSet(false)

        fun clearPendingAudioEnable() {
            pendingAudioAfterPerm.set(false)
        }

        fun notifyClient(msg: String) {
            if (!stopped.get()) {
                runCatching { consumer.onNotice(msg) }
            }
        }

        override fun setAudioEnabled(enabled: Boolean) {
            if (stopped.get()) return
            if (enabled) {
                if (audioEnabled.compareAndSet(false, true)) {
                    if (!startAudioCapture()) {
                        audioEnabled.set(false)
                    }
                }
            } else {
                pendingAudioAfterPerm.set(false)
                if (audioEnabled.compareAndSet(true, false)) {
                    stopAudioCapture()
                }
            }
        }

        override fun stop() {
            stopInternal(notifyClosed = false, reason = "")
        }

        fun stopInternal(notifyClosed: Boolean, reason: String, joinMs: Long = 0L) {
            if (!stopped.compareAndSet(false, true)) return
            activeStream.compareAndSet(this, null)
            audioEnabled.set(false)
            stopAudioCapture()
            val t = workerThread
            runCatching { t?.interrupt() }
            if (joinMs > 0L && t != null && t !== Thread.currentThread()) {
                runCatching { t.join(joinMs) }
            }
            if (activeStream.get() == null) {
                detachSurfaceIfOwner(null)
            }
            if (hasLiveProjection() && activeStream.get() == null) {
                updateNotification(streaming = false)
            }
            if (notifyClosed) {
                runCatching { consumer.onClosed(reason) }
            }
        }

        private fun runEncodeLoop() {
            runCatching { Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY) }
            var forceBaselineProfile = false
            try {
                while (!stopped.get() && hasLiveProjection()) {
                    geometryChanged.set(false)
                    val curFps = reqFps
                    val curMaxEdge = reqMaxEdge
                    val (specW, specH, specDpi) = queryRealDisplaySpec()
                    val dimsOut = IntArray(2)
                    val codecNameOut = arrayOfNulls<String>(1)
                    val tuningTierOut = arrayOfNulls<String>(1)
                    var enc: MediaCodec? = null
                    var encSurface: Surface? = null
                    try {
                        enc = createEncoderWithFallback(
                            specW,
                            specH,
                            curMaxEdge,
                            curFps,
                            activeBitrate,
                            forceBaselineProfile,
                            dimsOut,
                            codecNameOut,
                            tuningTierOut,
                        )
                        val encW = dimsOut[0]
                        val encH = dimsOut[1]
                        encSurface = enc.createInputSurface()
                        synchronized(codecLock) {
                            enc.start()
                            activeCodec = enc
                        }

                        if (!attachEncoderSurface(encSurface, encW, encH, specDpi)) {
                            throw IllegalStateException("media_projection_stopped")
                        }

                        val meta = JSONObject().apply {
                            put("type", "meta")
                            put("codec", "h264")
                            put("displayId", 0)
                            put("width", encW)
                            put("height", encH)
                            put("imageWidth", encW)
                            put("imageHeight", encH)
                            put("screenWidth", specW)
                            put("screenHeight", specH)
                            put("fps", curFps)
                            put("bitrateBps", activeBitrate)
                            put("source", "android_mediaprojection_h264")
                            put("projectionActive", true)
                            put("shellPrivileged", false)
                            put("backend", "mediaprojection+${codecNameOut[0] ?: "avc"}")
                            put("tuningTier", tuningTierOut[0] ?: "default")
                        }
                        consumer.onMeta(meta.toString())
                        Log.i(
                            TAG,
                            "started MediaProjection H.264 stream: ${encW}x${encH} (src ${specW}x${specH}) @${curFps}fps ${activeBitrate / 1000}kbps codec=${codecNameOut[0]} tier=${tuningTierOut[0]}",
                        )

                        var cachedCsd: ByteArray? = null
                        var checkedSpsReorder = false
                        var restartForBaseline = false
                        val info = MediaCodec.BufferInfo()
                        var lastDimPollMs = System.currentTimeMillis()

                        while (!stopped.get() && hasLiveProjection()) {
                            val nowMs = System.currentTimeMillis()
                            if (geometryChanged.getAndSet(false) || (nowMs - lastDimPollMs) >= 3_000L) {
                                lastDimPollMs = nowMs
                                val (nextW, nextH, _) = queryRealDisplaySpec()
                                if (nextW != specW || nextH != specH || reqFps != curFps || reqMaxEdge != curMaxEdge) {
                                    Log.i(TAG, "reconfiguring encoder: ${specW}x${specH} -> ${nextW}x${nextH}, fps ${curFps}->${reqFps}, maxEdge ${curMaxEdge}->${reqMaxEdge}")
                                    break
                                }
                            }

                            val nextBps = pendingBitrate.getAndSet(null)
                            if (nextBps != null && nextBps != activeBitrate) {
                                activeBitrate = nextBps
                                runCatching {
                                    enc.setParameters(Bundle().apply {
                                        putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, activeBitrate)
                                    })
                                }
                            }

                            if (keyframeRequested.getAndSet(false)) {
                                runCatching {
                                    enc.setParameters(Bundle().apply {
                                        putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
                                    })
                                    lastKeyframeMs = System.currentTimeMillis()
                                }
                            }

                            var outIdx = enc.dequeueOutputBuffer(info, 4_000L)
                            var drained = 0
                            while (outIdx != MediaCodec.INFO_TRY_AGAIN_LATER && drained < 8) {
                                drained++
                                when {
                                    outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                                        val fmt = enc.outputFormat
                                        val csd0 = fmt.getByteBuffer("csd-0")?.let { copyRemaining(it) }
                                        val csd1 = fmt.getByteBuffer("csd-1")?.let { copyRemaining(it) }
                                        if (csd0 != null) {
                                            cachedCsd = if (csd1 != null) csd0 + csd1 else csd0
                                            if (!checkedSpsReorder) {
                                                checkedSpsReorder = true
                                                if (!forceBaselineProfile && spsMayTriggerDecoderReorder(cachedCsd!!)) {
                                                    Log.w(TAG, "SPS lacks zero-reorder guarantee under High/Main profile; switching to Baseline for 0-frame decoder latency")
                                                    forceBaselineProfile = true
                                                    restartForBaseline = true
                                                    break
                                                }
                                            }
                                        }
                                    }
                                    outIdx >= 0 -> {
                                        try {
                                            if (info.size > 0) {
                                                val buf = enc.getOutputBuffer(outIdx)
                                                if (buf != null) {
                                                    buf.position(info.offset)
                                                    buf.limit(info.offset + info.size)
                                                    val raw = ByteArray(info.size)
                                                    buf.get(raw)
                                                    val isCsd = (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
                                                    val isIdr = (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0
                                                    if (isCsd) {
                                                        cachedCsd = raw
                                                        if (!checkedSpsReorder) {
                                                            checkedSpsReorder = true
                                                            if (!forceBaselineProfile && spsMayTriggerDecoderReorder(raw)) {
                                                                Log.w(TAG, "CSD SPS lacks zero-reorder guarantee; switching to Baseline for 0-frame decoder latency")
                                                                forceBaselineProfile = true
                                                                restartForBaseline = true
                                                            }
                                                        }
                                                    } else if (!restartForBaseline) {
                                                        val annexB = if (isIdr && cachedCsd != null && !containsSpsNal(raw)) {
                                                            cachedCsd!! + raw
                                                        } else {
                                                            raw
                                                        }
                                                        val pkt = buildWsH264Packet(
                                                            keyframe = isIdr,
                                                            w = encW,
                                                            h = encH,
                                                            ptsUs = info.presentationTimeUs,
                                                            annexB = annexB,
                                                        )
                                                        consumer.onH264Packet(pkt, isIdr)
                                                    }
                                                }
                                            }
                                        } finally {
                                            runCatching { enc.releaseOutputBuffer(outIdx, false) }
                                        }
                                    }
                                    else -> break
                                }
                                if (restartForBaseline || stopped.get()) break
                                outIdx = enc.dequeueOutputBuffer(info, 0L)
                            }
                            if (restartForBaseline) break
                        }
                    } finally {
                        synchronized(codecLock) {
                            activeCodec = null
                        }
                        detachSurfaceIfOwner(encSurface)
                        runCatching { enc?.stop() }
                        runCatching { enc?.release() }
                        runCatching { encSurface?.release() }
                    }
                }
            } catch (err: Throwable) {
                if (!stopped.get()) {
                    val msg = err.message?.takeIf { it.isNotBlank() } ?: err.javaClass.simpleName
                    Log.w(TAG, "MediaProjection H.264 encode loop error: $msg", err)
                    runCatching { consumer.onError("MediaProjection H.264 编码异常：$msg") }
                }
            } finally {
                stopInternal(notifyClosed = true, reason = "投屏串流已结束")
            }
        }

        @SuppressLint("MissingPermission")
        private fun startAudioCapture(): Boolean {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
                notifyClient("当前 Android 版本低于 10，不支持免 Root 音频捕获")
                return false
            }
            val proj = projection ?: return false
            val hasRecordPerm = ContextCompat.checkSelfPermission(
                this@ControlMediaProjectionService,
                Manifest.permission.RECORD_AUDIO,
            ) == PackageManager.PERMISSION_GRANTED
            if (!hasRecordPerm) {
                Log.w(TAG, "RECORD_AUDIO not granted; requesting permission for MediaProjection playback audio capture")
                pendingAudioAfterPerm.set(true)
                val launched = ControlProjectionPermissionActivity.requestAudioPermission(this@ControlMediaProjectionService)
                notifyClient(
                    if (launched) {
                        "手机尚未授予音频捕获权限，请在手机弹窗点击「允许」后自动出声"
                    } else {
                        "手机尚未授予音频捕获权限，请点开手机通知栏授权提醒并允许后自动出声"
                    },
                )
                return false
            }
            return runCatching {
                val sampleRate = 48_000
                val channels = 2
                val frameSamplesPerCh = 960 // 20ms @48kHz
                val frameBytes = frameSamplesPerCh * channels * 2
                val minBuf = AudioRecord.getMinBufferSize(
                    sampleRate,
                    AudioFormat.CHANNEL_IN_STEREO,
                    AudioFormat.ENCODING_PCM_16BIT,
                )
                if (minBuf <= 0) {
                    notifyClient("手机音频缓冲区初始化失败")
                    return@runCatching false
                }
                val playbackConfig = AudioPlaybackCaptureConfiguration.Builder(proj)
                    .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
                    .addMatchingUsage(AudioAttributes.USAGE_GAME)
                    .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
                    .build()
                val audioFmt = AudioFormat.Builder()
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setSampleRate(sampleRate)
                    .setChannelMask(AudioFormat.CHANNEL_IN_STEREO)
                    .build()
                val rec = AudioRecord.Builder()
                    .setAudioFormat(audioFmt)
                    .setBufferSizeInBytes(maxOf(minBuf * 2, frameBytes * 8))
                    .setAudioPlaybackCaptureConfig(playbackConfig)
                    .build()
                if (rec.state != AudioRecord.STATE_INITIALIZED) {
                    runCatching { rec.release() }
                    notifyClient("手机音频捕获器初始化失败（可能被其他录屏/通话占用）")
                    return@runCatching false
                }
                playbackAudioRecord = rec
                rec.startRecording()
                if (rec.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
                    runCatching { rec.release() }
                    playbackAudioRecord = null
                    notifyClient("手机系统拒绝启动媒体音频捕获")
                    return@runCatching false
                }
                audioThread = Thread({
                    runCatching { Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO) }
                    val buf = ByteArray(frameBytes)
                    var ptsUs = 0L
                    while (!stopped.get() && audioEnabled.get()) {
                        var filled = 0
                        while (filled < frameBytes && !stopped.get() && audioEnabled.get()) {
                            val n = runCatching { rec.read(buf, filled, frameBytes - filled) }.getOrElse { -1 }
                            if (n <= 0) {
                                if (n < 0) return@Thread
                                break
                            }
                            filled += n
                        }
                        if (filled == frameBytes && !stopped.get() && audioEnabled.get()) {
                            val pkt = buildWsAudioPacket(sampleRate, channels, ptsUs, buf, filled)
                            ptsUs += 20_000L
                            consumer.onAudioPacket(pkt)
                        }
                    }
                }, "astmora-mp-audio").apply {
                    isDaemon = true
                    start()
                }
                Log.i(TAG, "MediaProjection playback audio capture started (48kHz stereo PCM16LE)")
                true
            }.onFailure { err ->
                Log.w(TAG, "MediaProjection audio capture failed: ${err.message}", err)
                notifyClient("手机音频捕获启动失败：${err.message ?: err.javaClass.simpleName}")
            }.getOrDefault(false)
        }

        private fun stopAudioCapture() {
            runCatching { audioThread?.interrupt() }
            audioThread = null
            val rec = playbackAudioRecord
            playbackAudioRecord = null
            if (rec != null) {
                runCatching { rec.stop() }
                runCatching { rec.release() }
            }
        }
    }

    private fun copyRemaining(buf: java.nio.ByteBuffer): ByteArray {
        val dup = buf.duplicate()
        val arr = ByteArray(dup.remaining())
        dup.get(arr)
        return arr
    }

    private fun buildWsH264Packet(
        keyframe: Boolean,
        w: Int,
        h: Int,
        ptsUs: Long,
        annexB: ByteArray,
    ): ByteArray {
        val pkt = ByteArray(H264_HEADER_BYTES + annexB.size)
        pkt[0] = WS_BIN_H264_MAGIC
        pkt[1] = if (keyframe) VIDEO_FLAG_KEYFRAME else 0
        pkt[2] = ((w ushr 8) and 0xFF).toByte()
        pkt[3] = (w and 0xFF).toByte()
        pkt[4] = ((h ushr 8) and 0xFF).toByte()
        pkt[5] = (h and 0xFF).toByte()
        val pts = maxOf(0L, ptsUs)
        for (i in 0 until 8) {
            pkt[6 + i] = ((pts ushr ((7 - i) * 8)) and 0xFF).toByte()
        }
        System.arraycopy(annexB, 0, pkt, H264_HEADER_BYTES, annexB.size)
        return pkt
    }

    private fun buildWsAudioPacket(
        sampleRate: Int,
        channels: Int,
        ptsUs: Long,
        pcm: ByteArray,
        len: Int,
    ): ByteArray {
        val pkt = ByteArray(AUDIO_HEADER_BYTES + len)
        pkt[0] = WS_BIN_AUDIO_MAGIC
        pkt[1] = AUDIO_CODEC_PCM16LE
        pkt[2] = channels.coerceIn(1, 2).toByte()
        pkt[3] = 0
        pkt[4] = ((sampleRate ushr 24) and 0xFF).toByte()
        pkt[5] = ((sampleRate ushr 16) and 0xFF).toByte()
        pkt[6] = ((sampleRate ushr 8) and 0xFF).toByte()
        pkt[7] = (sampleRate and 0xFF).toByte()
        val pts = maxOf(0L, ptsUs)
        for (i in 0 until 8) {
            pkt[8 + i] = ((pts ushr ((7 - i) * 8)) and 0xFF).toByte()
        }
        System.arraycopy(pcm, 0, pkt, AUDIO_HEADER_BYTES, len)
        return pkt
    }

    private fun containsSpsNal(data: ByteArray): Boolean {
        var i = 0
        val len = data.size
        while (i + 4 < len) {
            val sc = when {
                data[i] == 0.toByte() && data[i + 1] == 0.toByte() && data[i + 2] == 1.toByte() -> 3
                data[i] == 0.toByte() && data[i + 1] == 0.toByte() && data[i + 2] == 0.toByte() && data[i + 3] == 1.toByte() -> 4
                else -> 0
            }
            if (sc > 0 && (i + sc) < len) {
                val nalType = data[i + sc].toInt() and 0x1F
                if (nalType == 7) return true
                i += sc
            } else {
                i++
            }
        }
        return false
    }

    /**
     * Parses the SPS NAL (type 7) from Annex-B CSD and returns true if a non-Baseline profile
     * omits a zero-reorder guarantee (`poc_type != 2` and VUI `max_num_reorder_frames != 0`),
     * which causes Windows MediaFoundation / WebCodecs hardware decoders to buffer 2-8+ frames.
     */
    private fun spsMayTriggerDecoderReorder(annexB: ByteArray): Boolean {
        val sps = extractSpsNal(annexB) ?: return false
        if (sps.size < 5) return false
        val profileIdc = sps[1].toInt() and 0xFF
        if (profileIdc == 66) return false // Baseline / Constrained Baseline forbids B-frames & reordering.
        return runCatching {
            val rbsp = ByteArray(sps.size)
            var rbspLen = 0
            var i = 1
            while (i < sps.size) {
                if (i + 2 < sps.size && sps[i] == 0.toByte() && sps[i + 1] == 0.toByte() && sps[i + 2] == 3.toByte()) {
                    rbsp[rbspLen++] = 0
                    rbsp[rbspLen++] = 0
                    i += 3
                } else {
                    rbsp[rbspLen++] = sps[i++]
                }
            }
            var bitPos = 0
            val totalBits = rbspLen * 8
            fun readBits(n: Int): Int {
                var v = 0
                repeat(n) {
                    if (bitPos >= totalBits) error("eof")
                    val b = (rbsp[bitPos ushr 3].toInt() ushr (7 - (bitPos and 7))) and 1
                    v = (v shl 1) or b
                    bitPos++
                }
                return v
            }
            fun readUe(): Int {
                var zeros = 0
                while (bitPos < totalBits && readBits(1) == 0) zeros++
                return if (zeros == 0) 0 else ((1 shl zeros) - 1) + readBits(zeros)
            }
            fun readSe(): Int {
                val v = readUe()
                return if ((v and 1) != 0) (v + 1) ushr 1 else -(v ushr 1)
            }

            readBits(8) // profile_idc
            readBits(8) // constraint flags
            readBits(8) // level_idc
            readUe() // seq_parameter_set_id
            if (profileIdc in intArrayOf(100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134)) {
                val chroma = readUe()
                if (chroma == 3) readBits(1)
                readUe()
                readUe()
                readBits(1)
                if (readBits(1) == 1) {
                    val lists = if (chroma != 3) 8 else 12
                    for (idx in 0 until lists) {
                        if (readBits(1) == 1) {
                            val size = if (idx < 6) 16 else 64
                            var lastScale = 8
                            var nextScale = 8
                            for (j in 0 until size) {
                                if (nextScale != 0) {
                                    nextScale = (lastScale + readSe() + 256) % 256
                                }
                                if (nextScale != 0) lastScale = nextScale
                            }
                        }
                    }
                }
            }
            readUe() // log2_max_frame_num_minus4
            val pocType = readUe()
            if (pocType == 2) return@runCatching false // poc_type 2 guarantees display order == decode order (0 reorder).
            if (pocType == 0) {
                readUe()
            } else if (pocType == 1) {
                readBits(1)
                readSe()
                readSe()
                val numRef = readUe()
                repeat(numRef) { readSe() }
            }
            readUe() // max_num_ref_frames
            readBits(1) // gaps_in_frame_num_value_allowed_flag
            readUe() // pic_width_in_mbs_minus1
            readUe() // pic_height_in_map_units_minus1
            if (readBits(1) == 0) readBits(1) // frame_mbs_only_flag
            readBits(1) // direct_8x8_inference_flag
            if (readBits(1) == 1) {
                readUe(); readUe(); readUe(); readUe()
            }
            val vuiPresent = readBits(1)
            if (vuiPresent == 0) {
                Log.i(TAG, "SPS profile_idc=$profileIdc poc_type=$pocType vui=0 (keeping High/Main CABAC with KEY_MAX_B_FRAMES=0)")
                return@runCatching false
            }
            if (readBits(1) == 1) {
                if (readBits(8) == 255) { readBits(16); readBits(16) }
            }
            if (readBits(1) == 1) readBits(1)
            if (readBits(1) == 1) {
                readBits(3); readBits(1)
                if (readBits(1) == 1) { readBits(8); readBits(8); readBits(8) }
            }
            if (readBits(1) == 1) { readUe(); readUe() }
            if (readBits(1) == 1) { readBits(32); readBits(32); readBits(1) }
            val nalHrd = readBits(1)
            if (nalHrd == 1) {
                val cpbCnt = readUe() + 1
                readBits(4); readBits(4)
                repeat(cpbCnt) { readUe(); readUe(); readBits(1) }
                readBits(5); readBits(5); readBits(5); readBits(5)
            }
            val vclHrd = readBits(1)
            if (vclHrd == 1) {
                val cpbCnt = readUe() + 1
                readBits(4); readBits(4)
                repeat(cpbCnt) { readUe(); readUe(); readBits(1) }
                readBits(5); readBits(5); readBits(5); readBits(5)
            }
            if (nalHrd == 1 || vclHrd == 1) readBits(1)
            readBits(1) // pic_struct_present_flag
            val bitstreamRestriction = readBits(1)
            if (bitstreamRestriction == 0) {
                Log.i(TAG, "SPS profile_idc=$profileIdc poc_type=$pocType vui=1 restriction=0 (keeping High/Main CABAC)")
                return@runCatching false
            }
            readBits(1)
            readUe(); readUe(); readUe(); readUe()
            val maxReorder = readUe()
            Log.i(TAG, "SPS profile_idc=$profileIdc poc_type=$pocType vui=1 max_num_reorder_frames=$maxReorder")
            maxReorder > 0
        }.getOrDefault(false)
    }

    private fun extractSpsNal(data: ByteArray): ByteArray? {
        var i = 0
        val len = data.size
        while (i + 4 < len) {
            val sc = when {
                data[i] == 0.toByte() && data[i + 1] == 0.toByte() && data[i + 2] == 1.toByte() -> 3
                data[i] == 0.toByte() && data[i + 1] == 0.toByte() && data[i + 2] == 0.toByte() && data[i + 3] == 1.toByte() -> 4
                else -> 0
            }
            if (sc > 0 && (i + sc) < len) {
                val start = i + sc
                if ((data[start].toInt() and 0x1F) == 7) {
                    var end = len
                    var j = start + 1
                    while (j + 2 < len) {
                        if (data[j] == 0.toByte() && data[j + 1] == 0.toByte() &&
                            (data[j + 2] == 1.toByte() || (j + 3 < len && data[j + 2] == 0.toByte() && data[j + 3] == 1.toByte()))
                        ) {
                            end = j
                            break
                        }
                        j++
                    }
                    return data.copyOfRange(start, end)
                }
                i = start
            } else {
                i++
            }
        }
        return null
    }

    private enum class TuningTier(val label: String) {
        FULL_CBR("full-cbr"),
        FULL_VBR("full-vbr"),
        CORE_LOW_LATENCY("core-ll"),
        MINIMAL("minimal"),
    }

    private fun createEncoderWithFallback(
        physW: Int,
        physH: Int,
        maxEdge: Int,
        fps: Int,
        bitrate: Int,
        forceBaseline: Boolean,
        outDims: IntArray,
        outCodecName: Array<String?>,
        outTuningTier: Array<String?>,
    ): MediaCodec {
        val edges = intArrayOf(
            minOf(maxEdge, 3200),
            minOf(maxEdge, 2400),
            minOf(maxEdge, 1920),
            1440,
        )
        var lastErr: IOException? = null
        for (edge in edges) {
            val dims = computeAlignedDims(physW, physH, edge)
            try {
                val codec = createHardwareAvcEncoder(
                    dims[0],
                    dims[1],
                    fps,
                    bitrate,
                    forceBaseline,
                    outCodecName,
                    outTuningTier,
                )
                outDims[0] = dims[0]
                outDims[1] = dims[1]
                return codec
            } catch (e: IOException) {
                lastErr = e
            } catch (t: Throwable) {
                lastErr = IOException(t)
            }
        }
        throw lastErr ?: IOException("无法初始化硬件 H.264 编码器")
    }

    private fun createHardwareAvcEncoder(
        w: Int,
        h: Int,
        fps: Int,
        bitrate: Int,
        forceBaseline: Boolean,
        outCodecName: Array<String?>,
        outTuningTier: Array<String?>,
    ): MediaCodec {
        val hwName = findHardwareEncoderName(MediaFormat.MIMETYPE_VIDEO_AVC)
        if (hwName == null) {
            val fallback = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
            outCodecName[0] = fallback.name
            outTuningTier[0] = "sw-minimal"
            fallback.configure(
                buildEncoderFormat(w, h, fps, bitrate, -1, -1, TuningTier.MINIMAL),
                null,
                null,
                MediaCodec.CONFIGURE_FLAG_ENCODE,
            )
            return fallback
        }
        outCodecName[0] = hwName
        val baselinePL = findBaselineAvcProfileLevel(hwName)
        val highPL = if (forceBaseline) null else findBestAvcProfileLevel(hwName)

        val candidates = ArrayList<Triple<Int, Int, TuningTier>>()
        // Prefer VBR first (matches ShellH264Streamer): Qualcomm/MediaTek hardware AVC encoders
        // deliver drastically sharper motion and text under VBR than strict per-frame CBR.
        if (highPL != null) {
            candidates.add(Triple(highPL[0], highPL[1], TuningTier.FULL_VBR))
            candidates.add(Triple(highPL[0], highPL[1], TuningTier.CORE_LOW_LATENCY))
        }
        if (baselinePL != null) {
            candidates.add(Triple(baselinePL[0], baselinePL[1], TuningTier.FULL_VBR))
            candidates.add(Triple(baselinePL[0], baselinePL[1], TuningTier.CORE_LOW_LATENCY))
        }
        candidates.add(Triple(-1, -1, TuningTier.FULL_VBR))
        candidates.add(Triple(-1, -1, TuningTier.CORE_LOW_LATENCY))
        candidates.add(Triple(-1, -1, TuningTier.MINIMAL))

        var lastErr: Throwable? = null
        for ((prof, lvl, tier) in candidates) {
            val codec = MediaCodec.createByCodecName(hwName)
            try {
                codec.configure(
                    buildEncoderFormat(w, h, fps, bitrate, prof, lvl, tier),
                    null,
                    null,
                    MediaCodec.CONFIGURE_FLAG_ENCODE,
                )
                val profTag = when (prof) {
                    MediaCodecInfo.CodecProfileLevel.AVCProfileHigh -> "high"
                    MediaCodecInfo.CodecProfileLevel.AVCProfileMain -> "main"
                    MediaCodecInfo.CodecProfileLevel.AVCProfileConstrainedBaseline,
                    MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline -> "base"
                    else -> "auto"
                }
                outTuningTier[0] = "$profTag+${tier.label}"
                return codec
            } catch (t: Throwable) {
                lastErr = t
                runCatching { codec.release() }
            }
        }
        throw IOException("无法配置硬件 H.264 编码器 ($hwName)", lastErr)
    }

    private fun buildEncoderFormat(
        w: Int,
        h: Int,
        fps: Int,
        bitrate: Int,
        profile: Int,
        level: Int,
        tier: TuningTier,
    ): MediaFormat {
        val fmt = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h)
        fmt.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
        fmt.setInteger(MediaFormat.KEY_BIT_RATE, bitrate)
        fmt.setInteger(MediaFormat.KEY_FRAME_RATE, fps)
        fmt.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 4)
        fmt.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
        fmt.setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED)
        fmt.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
        if (profile > 0 && level > 0) {
            fmt.setInteger(MediaFormat.KEY_PROFILE, profile)
            fmt.setInteger(MediaFormat.KEY_LEVEL, level)
        }
        if (tier != TuningTier.MINIMAL) {
            // Core low-latency flags kept across ALL tuned tiers so a single unsupported
            // optional key (e.g. KEY_OPERATING_RATE or KEY_LATENCY) never drops KEY_LOW_LATENCY!
            fmt.setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
            fmt.setInteger(MediaFormat.KEY_PRIORITY, 0)
            fmt.setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 500_000L)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                fmt.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            }
        }
        if (tier == TuningTier.FULL_CBR || tier == TuningTier.FULL_VBR) {
            fmt.setInteger(
                MediaFormat.KEY_BITRATE_MODE,
                if (tier == TuningTier.FULL_CBR) {
                    MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR
                } else {
                    MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_VBR
                },
            )
            fmt.setInteger(MediaFormat.KEY_OPERATING_RATE, maxOf(fps * 2, 120))
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && fps < 120) {
                // Add +8% headroom on LTPO 120Hz displays so normal 16.0-16.6ms vsync jitter
                // does not trigger MediaCodec's frame dropper into 40-45fps stutter.
                fmt.setFloat(MediaFormat.KEY_MAX_FPS_TO_ENCODER, fps * 1.08f)
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                fmt.setInteger(MediaFormat.KEY_LATENCY, 1)
            }
        }
        return fmt
    }

    private fun findBaselineAvcProfileLevel(codecName: String): IntArray? {
        runCatching {
            val list = MediaCodecList(MediaCodecList.REGULAR_CODECS)
            for (info in list.codecInfos) {
                if (!info.isEncoder || codecName != info.name) continue
                val caps = info.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC) ?: return null
                var bestCb = -1
                var bestBase = -1
                for (pl in caps.profileLevels ?: emptyArray()) {
                    if (pl.profile == MediaCodecInfo.CodecProfileLevel.AVCProfileConstrainedBaseline && pl.level > bestCb) {
                        bestCb = pl.level
                    } else if (pl.profile == MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline && pl.level > bestBase) {
                        bestBase = pl.level
                    }
                }
                if (bestCb > 0) {
                    return intArrayOf(
                        MediaCodecInfo.CodecProfileLevel.AVCProfileConstrainedBaseline,
                        minOf(bestCb, MediaCodecInfo.CodecProfileLevel.AVCLevel52),
                    )
                }
                if (bestBase > 0) {
                    return intArrayOf(
                        MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline,
                        minOf(bestBase, MediaCodecInfo.CodecProfileLevel.AVCLevel52),
                    )
                }
            }
        }
        return null
    }

    private fun findHardwareEncoderName(mime: String): String? {
        val list = MediaCodecList(MediaCodecList.REGULAR_CODECS)
        for (info in list.codecInfos) {
            if (!info.isEncoder) continue
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && info.isSoftwareOnly) continue
            val lower = info.name.lowercase()
            if (lower.startsWith("omx.google.") || lower.startsWith("c2.android.")) continue
            if (info.supportedTypes.any { it.equals(mime, ignoreCase = true) }) {
                return info.name
            }
        }
        return null
    }

    private fun findBestAvcProfileLevel(codecName: String): IntArray? {
        runCatching {
            val list = MediaCodecList(MediaCodecList.REGULAR_CODECS)
            for (info in list.codecInfos) {
                if (!info.isEncoder || codecName != info.name) continue
                val caps = info.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC) ?: return null
                var bestHigh = -1
                var bestMain = -1
                for (pl in caps.profileLevels ?: emptyArray()) {
                    if (pl.profile == MediaCodecInfo.CodecProfileLevel.AVCProfileHigh && pl.level > bestHigh) {
                        bestHigh = pl.level
                    } else if (pl.profile == MediaCodecInfo.CodecProfileLevel.AVCProfileMain && pl.level > bestMain) {
                        bestMain = pl.level
                    }
                }
                if (bestHigh > 0) {
                    return intArrayOf(
                        MediaCodecInfo.CodecProfileLevel.AVCProfileHigh,
                        minOf(bestHigh, MediaCodecInfo.CodecProfileLevel.AVCLevel52),
                    )
                }
                if (bestMain > 0) {
                    return intArrayOf(
                        MediaCodecInfo.CodecProfileLevel.AVCProfileMain,
                        minOf(bestMain, MediaCodecInfo.CodecProfileLevel.AVCLevel52),
                    )
                }
            }
        }
        return null
    }

    private fun computeAlignedDims(srcW: Int, srcH: Int, maxEdge: Int): IntArray {
        val safeW = maxOf(320, srcW)
        val safeH = maxOf(320, srcH)
        val scale = minOf(1.0f, maxEdge / maxOf(safeW, safeH).toFloat())
        val w = maxOf(320, ((Math.round(safeW * scale) + 8) / 16) * 16)
        val h = maxOf(320, ((Math.round(safeH * scale) + 8) / 16) * 16)
        return intArrayOf(w, h)
    }
}
