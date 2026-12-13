package ai.astmora.workbench

import android.annotation.SuppressLint
import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.util.DisplayMetrics
import android.view.Surface
import android.view.WindowManager
import androidx.core.app.NotificationCompat
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Foreground MediaProjection service for continuous H.264 Annex-B screen sharing inside a
 * P2P Astmora Group Voice call. Hardware-encodes the phone screen at ~720p / 15fps and streams
 * NAL units directly into [GroupVoiceCallClient].
 */
class GroupScreenShareService : Service() {
    companion object {
        private const val CHANNEL_ID = "astmora_group_screen_share"
        private const val NOTIF_ID = 4192
        private const val EXTRA_RESULT_CODE = "result_code"
        private const val EXTRA_RESULT_DATA = "result_data"

        @Volatile
        private var frameCallback: ((width: Int, height: Int, isKeyframe: Boolean, annexB: ByteArray) -> Unit)? = null

        @Volatile
        private var audioCallback: ((pcm16: ByteArray) -> Unit)? = null

        @Volatile
        private var stoppedCallback: ((reason: String) -> Unit)? = null

        @Volatile
        private var activeInstance: GroupScreenShareService? = null

        fun start(
            context: Context,
            resultCode: Int,
            resultData: Intent,
            onFrame: (width: Int, height: Int, isKeyframe: Boolean, annexB: ByteArray) -> Unit,
            onAudioFrame: ((pcm16: ByteArray) -> Unit)? = null,
            onStopped: (reason: String) -> Unit,
        ) {
            frameCallback = onFrame
            audioCallback = onAudioFrame
            stoppedCallback = onStopped
            val intent = Intent(context, GroupScreenShareService::class.java).apply {
                putExtra(EXTRA_RESULT_CODE, resultCode)
                putExtra(EXTRA_RESULT_DATA, resultData)
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                context.startForegroundService(intent)
            } else {
                context.startService(intent)
            }
        }

        fun stop(context: Context) {
            frameCallback = null
            audioCallback = null
            val cb = stoppedCallback
            stoppedCallback = null
            activeInstance?.teardown(notify = false)
            runCatching { context.stopService(Intent(context, GroupScreenShareService::class.java)) }
            cb?.invoke("")
        }

        fun requestKeyframe() {
            activeInstance?.triggerSyncFrame()
        }
    }

    private val running = AtomicBoolean(false)
    private val mainHandler = Handler(Looper.getMainLooper())
    private var projection: MediaProjection? = null
    private var virtualDisplay: VirtualDisplay? = null
    private var encoder: MediaCodec? = null
    private var inputSurface: Surface? = null
    private var drainThread: Thread? = null
    private var playbackAudioRecord: AudioRecord? = null
    private var audioThread: Thread? = null
    private var encWidth = 720
    private var encHeight = 1280
    @Volatile
    private var cachedCsd: ByteArray? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        activeInstance = this
        ensureNotificationChannel()
        val notif = buildNotification()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(NOTIF_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
        } else {
            startForeground(NOTIF_ID, notif)
        }

        val resultCode = intent?.getIntExtra(EXTRA_RESULT_CODE, Activity.RESULT_CANCELED) ?: Activity.RESULT_CANCELED
        @Suppress("DEPRECATION")
        val resultData = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent?.getParcelableExtra(EXTRA_RESULT_DATA, Intent::class.java)
        } else {
            intent?.getParcelableExtra(EXTRA_RESULT_DATA)
        }

        if (resultCode != Activity.RESULT_OK || resultData == null) {
            teardown(notify = true, reason = "未获得屏幕录制授权")
            stopSelf()
            return START_NOT_STICKY
        }

        runCatching {
            startCapturePipeline(resultCode, resultData)
        }.onFailure { err ->
            teardown(notify = true, reason = "启动屏幕共享失败：${err.message ?: "编码器异常"}")
            stopSelf()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        teardown(notify = false)
        if (activeInstance === this) activeInstance = null
        super.onDestroy()
    }

    private fun startCapturePipeline(resultCode: Int, data: Intent) {
        teardown(notify = false)
        val mgr = getSystemService(MediaProjectionManager::class.java)
            ?: error("系统不支持 MediaProjection")
        val proj = mgr.getMediaProjection(resultCode, data)
            ?: error("屏幕录制授权已失效")

        val wm = getSystemService(WindowManager::class.java)
        val metrics = DisplayMetrics()
        @Suppress("DEPRECATION")
        wm.defaultDisplay.getRealMetrics(metrics)
        val srcW = metrics.widthPixels.coerceAtLeast(360)
        val srcH = metrics.heightPixels.coerceAtLeast(640)
        val dpi = metrics.densityDpi.coerceIn(120, 640)

        val maxSide = 1920f
        val scale = (maxSide / maxOf(srcW, srcH).toFloat()).coerceAtMost(1f)
        encWidth = ((srcW * scale).toInt() / 16 * 16).coerceAtLeast(320)
        encHeight = ((srcH * scale).toInt() / 16 * 16).coerceAtLeast(320)

        fun buildBaseFormat(highProfile: Boolean): MediaFormat =
            MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, encWidth, encHeight).apply {
                setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
                setInteger(MediaFormat.KEY_BIT_RATE, 6_000_000)
                setInteger(MediaFormat.KEY_FRAME_RATE, 30)
                setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
                setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_VBR)
                setInteger(MediaFormat.KEY_PRIORITY, 0)
                setInteger(MediaFormat.KEY_OPERATING_RATE, 30)
                // Keep static screen frames alive for MSE/WebCodecs live-edge sync without burning bandwidth
                setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000L)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                }
                if (highProfile) {
                    setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileHigh)
                    setInteger(MediaFormat.KEY_LEVEL, MediaCodecInfo.CodecProfileLevel.AVCLevel41)
                }
            }

        val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
        val configured = runCatching {
            codec.configure(buildBaseFormat(highProfile = true), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            true
        }.getOrElse {
            runCatching { codec.reset() }
            runCatching {
                codec.configure(buildBaseFormat(highProfile = false), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                true
            }.getOrElse {
                runCatching { codec.reset() }
                val fallbackFmt = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, encWidth, encHeight).apply {
                    setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
                    setInteger(MediaFormat.KEY_BIT_RATE, 5_000_000)
                    setInteger(MediaFormat.KEY_FRAME_RATE, 30)
                    setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
                }
                codec.configure(fallbackFmt, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                true
            }
        }
        check(configured) { "无法配置硬件 H.264 编码器" }
        val surface = codec.createInputSurface()
        codec.start()

        proj.registerCallback(
            object : MediaProjection.Callback() {
                override fun onStop() {
                    teardown(notify = true, reason = "屏幕共享已结束")
                    stopSelf()
                }
            },
            mainHandler,
        )

        val vd = proj.createVirtualDisplay(
            "astmora-group-screen-share",
            encWidth,
            encHeight,
            dpi,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
            surface,
            null,
            mainHandler,
        )

        projection = proj
        virtualDisplay = vd
        encoder = codec
        inputSurface = surface
        cachedCsd = null
        running.set(true)

        drainThread = Thread({
            drainEncoderLoop(codec)
        }, "astmora-gv-screen-enc").apply {
            isDaemon = true
            start()
        }

        startSystemAudioCapture(proj)
    }

    @SuppressLint("MissingPermission")
    private fun startSystemAudioCapture(proj: MediaProjection) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
        runCatching {
            val sampleRate = 16_000
            val frameBytes = 320 * 2 // 20ms mono 16kHz PCM16
            val minBuf = AudioRecord.getMinBufferSize(
                sampleRate,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
            )
            if (minBuf <= 0) return@runCatching
            val playbackConfig = AudioPlaybackCaptureConfiguration.Builder(proj)
                .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
                .addMatchingUsage(AudioAttributes.USAGE_GAME)
                .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
                .build()
            val audioFmt = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(sampleRate)
                .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                .build()
            val rec = AudioRecord.Builder()
                .setAudioFormat(audioFmt)
                .setBufferSizeInBytes(maxOf(minBuf * 2, frameBytes * 8))
                .setAudioPlaybackCaptureConfig(playbackConfig)
                .build()
            if (rec.state != AudioRecord.STATE_INITIALIZED) {
                runCatching { rec.release() }
                return@runCatching
            }
            playbackAudioRecord = rec
            rec.startRecording()
            audioThread = Thread({
                val buf = ByteArray(frameBytes)
                while (running.get()) {
                    var filled = 0
                    while (filled < frameBytes && running.get()) {
                        val n = runCatching { rec.read(buf, filled, frameBytes - filled) }.getOrElse { -1 }
                        if (n <= 0) {
                            if (n < 0) return@Thread
                            break
                        }
                        filled += n
                    }
                    if (filled == frameBytes && running.get()) {
                        audioCallback?.invoke(buf.copyOf())
                    }
                }
            }, "astmora-gv-screen-aud").apply {
                isDaemon = true
                start()
            }
        }
    }

    private fun drainEncoderLoop(codec: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        while (running.get()) {
            val outIdx = runCatching { codec.dequeueOutputBuffer(info, 25_000L) }.getOrElse { break }
            when {
                outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                    val fmt = codec.outputFormat
                    val csd0 = fmt.getByteBuffer("csd-0")?.let { buf ->
                        ByteArray(buf.remaining()).also { arr ->
                            val dup = buf.duplicate()
                            dup.get(arr)
                        }
                    }
                    val csd1 = fmt.getByteBuffer("csd-1")?.let { buf ->
                        ByteArray(buf.remaining()).also { arr ->
                            val dup = buf.duplicate()
                            dup.get(arr)
                        }
                    }
                    if (csd0 != null) {
                        cachedCsd = if (csd1 != null) csd0 + csd1 else csd0
                    }
                }
                outIdx >= 0 -> {
                    try {
                        val buf = codec.getOutputBuffer(outIdx)
                        if (buf != null && info.size > 0) {
                            buf.position(info.offset)
                            buf.limit(info.offset + info.size)
                            val chunk = ByteArray(info.size)
                            buf.get(chunk)
                            val isConfig = (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
                            if (isConfig) {
                                cachedCsd = chunk
                            } else {
                                val isKey = (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0
                                val payload = if (isKey) {
                                    val csd = cachedCsd
                                    if (csd != null && !startsWithSps(chunk)) csd + chunk else chunk
                                } else {
                                    chunk
                                }
                                frameCallback?.invoke(encWidth, encHeight, isKey, payload)
                            }
                        }
                    } finally {
                        runCatching { codec.releaseOutputBuffer(outIdx, false) }
                    }
                }
            }
        }
    }

    private fun startsWithSps(data: ByteArray): Boolean {
        if (data.size < 5) return false
        return (data[0] == 0.toByte() && data[1] == 0.toByte() && data[2] == 0.toByte() &&
            data[3] == 1.toByte() && (data[4].toInt() and 0x1F) == 7) ||
            (data[0] == 0.toByte() && data[1] == 0.toByte() && data[2] == 1.toByte() &&
                (data[3].toInt() and 0x1F) == 7)
    }

    private fun triggerSyncFrame() {
        val c = encoder ?: return
        runCatching {
            val b = Bundle().apply {
                putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
            }
            c.setParameters(b)
        }
    }

    private fun teardown(notify: Boolean, reason: String = "") {
        running.set(false)
        runCatching { audioThread?.interrupt() }
        audioThread = null
        val audRec = playbackAudioRecord
        playbackAudioRecord = null
        if (audRec != null) {
            runCatching { audRec.stop() }
            runCatching { audRec.release() }
        }
        runCatching { drainThread?.interrupt() }
        drainThread = null
        runCatching { virtualDisplay?.release() }
        virtualDisplay = null
        runCatching { inputSurface?.release() }
        inputSurface = null
        runCatching { encoder?.stop() }
        runCatching { encoder?.release() }
        encoder = null
        runCatching { projection?.stop() }
        projection = null
        cachedCsd = null
        if (notify) {
            val cb = stoppedCallback
            stoppedCallback = null
            frameCallback = null
            if (cb != null) {
                mainHandler.post { cb(reason) }
            }
        }
    }

    private fun ensureNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(NotificationManager::class.java)
            if (nm.getNotificationChannel(CHANNEL_ID) == null) {
                nm.createNotificationChannel(
                    NotificationChannel(
                        CHANNEL_ID,
                        "群通话屏幕共享",
                        NotificationManager.IMPORTANCE_LOW,
                    ),
                )
            }
        }
    }

    private fun buildNotification(): Notification =
        NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_lucide_phone)
            .setContentTitle("Astmora 屏幕共享中")
            .setContentText("正在群语音通话中共享你的手机屏幕")
            .setOngoing(true)
            .build()
}
