package ai.astmora.workbench

import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Process
import android.os.SystemClock
import android.util.Log
import android.view.Surface
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

/**
 * 零拷贝硬件 H.264（Annex-B）异步解码器（Sunshine 同款低延迟硬件管线）：
 * - 使用 `MediaCodec.setCallback(..., handler)` 绑定高优先级单线程 `HandlerThread`：硬件每解完一帧
 *   立即在 `onOutputBufferAvailable` 零等待渲染上屏（彻底消除同步 `dequeue(0)` 导致的 1 帧 / 静止 1s 滞留）；
 * - 浅队列（最多积压 2 帧）+ IDR 到达自动清空旧待解码帧，网络突发后秒级追平实时画面；
 * - 开启 `KEY_LOW_LATENCY`、`KEY_PRIORITY=0`、`KEY_OPERATING_RATE` 与 `Surface.setFrameRate`。
 */
internal class H264SurfaceDecoder(
    private val onNeedKeyframe: () -> Unit,
    private val onFrameRendered: (width: Int, height: Int, fps: Int) -> Unit,
    private val onFallbackToJpeg: (reason: String) -> Unit,
) {
    companion object {
        private const val TAG = "AstmoraH264Dec"
        private const val MAX_QUEUED_PACKETS = 4
    }

    private data class PendingFrame(
        val keyframe: Boolean,
        val ptsUs: Long,
        val annexB: ByteArray,
    )

    private val thread = HandlerThread("astmora-h264-dec", Process.THREAD_PRIORITY_DISPLAY).apply { start() }
    private val handler = Handler(thread.looper)
    private val released = AtomicBoolean(false)
    private val pendingPackets = AtomicInteger(0)

    private var surface: Surface? = null
    private var codec: MediaCodec? = null
    private var configuredW = 0
    private var configuredH = 0
    private var configuredSps: ByteArray? = null
    private var targetSurfaceFps = 60
    private var waitingForKeyframe = true
    private var lastKeyframeReqMs = 0L
    private var consecutiveFailures = 0
    private var fallbackNotified = false

    private val availableInputs = ArrayDeque<Int>()
    private val pendingFrames = ArrayDeque<PendingFrame>()

    private var renderedInWindow = 0
    private var fpsWindowStartMs = SystemClock.elapsedRealtime()
    private var currentFps = 0
    private var firstFrameOnCurrentSurface = false

    fun setTargetFrameRate(fps: Int) {
        val clamped = fps.coerceIn(15, 120)
        if (released.get()) return
        handler.post {
            targetSurfaceFps = clamped
            applySurfaceFrameRateLocked(surface, clamped)
        }
    }

    fun attachSurface(nextSurface: Surface) {
        if (released.get()) return
        handler.post {
            if (released.get()) return@post
            if (surface === nextSurface) return@post
            stopCodecLocked()
            surface = nextSurface
            firstFrameOnCurrentSurface = false
            applySurfaceFrameRateLocked(nextSurface, targetSurfaceFps)
            waitingForKeyframe = true
            // Surface switch (e.g. fullscreen <-> mini PiP) must fetch an IDR immediately.
            lastKeyframeReqMs = SystemClock.elapsedRealtime()
            onNeedKeyframe()
        }
    }

    fun detachSurface(
        expectedSurface: Surface? = null,
        releaseAfterDetach: Boolean = false,
    ) {
        if (released.get()) {
            if (releaseAfterDetach && expectedSurface != null) {
                runCatching { expectedSurface.release() }
            }
            return
        }
        handler.post {
            if (expectedSurface == null || surface === expectedSurface) {
                stopCodecLocked()
                surface = null
                firstFrameOnCurrentSurface = false
                waitingForKeyframe = true
            }
            if (releaseAfterDetach && expectedSurface != null) {
                runCatching { expectedSurface.release() }
            }
        }
    }

    fun resetForDisplaySwitch() {
        if (released.get()) return
        handler.post {
            stopCodecLocked()
            waitingForKeyframe = true
            requestKeyframeThrottledLocked()
        }
    }

    fun feedPacket(
        keyframe: Boolean,
        width: Int,
        height: Int,
        ptsUs: Long,
        annexB: ByteArray,
    ) {
        if (released.get() || annexB.isEmpty()) return
        val queued = pendingPackets.incrementAndGet()
        if (!keyframe && queued > MAX_QUEUED_PACKETS) {
            pendingPackets.decrementAndGet()
            handler.post {
                if (!released.get()) {
                    waitingForKeyframe = true
                    requestKeyframeThrottledLocked()
                }
            }
            return
        }
        handler.post {
            pendingPackets.decrementAndGet()
            if (released.get()) return@post
            decodeLocked(keyframe, width, height, ptsUs, annexB)
        }
    }

    fun release() {
        if (!released.compareAndSet(false, true)) return
        handler.post {
            stopCodecLocked()
            surface = null
            thread.quitSafely()
        }
    }

    private fun decodeLocked(
        keyframe: Boolean,
        width: Int,
        height: Int,
        ptsUs: Long,
        annexB: ByteArray,
    ) {
        val targetSurface = surface ?: return
        if (!targetSurface.isValid) return

        if (waitingForKeyframe && !keyframe) {
            requestKeyframeThrottledLocked()
            return
        }

        val safeW = if (width > 0) width else configuredW.takeIf { it > 0 } ?: 1280
        val safeH = if (height > 0) height else configuredH.takeIf { it > 0 } ?: 720

        if (keyframe) {
            val (sps, pps) = extractSpsPps(annexB)
            val spsChanged = sps != null && (configuredSps == null || !configuredSps.contentEquals(sps))
            val needConfigure = codec == null ||
                configuredW != safeW ||
                configuredH != safeH ||
                spsChanged
            if (needConfigure) {
                if (!configureCodecLocked(targetSurface, safeW, safeH, sps, pps)) {
                    return
                }
            }
            // IDR supersedes any older queued frames waiting for decoder input.
            pendingFrames.clear()
            waitingForKeyframe = false
        } else if (pendingFrames.size >= MAX_QUEUED_PACKETS) {
            pendingFrames.clear()
            waitingForKeyframe = true
            requestKeyframeThrottledLocked()
            return
        }

        val dec = codec ?: run {
            waitingForKeyframe = true
            requestKeyframeThrottledLocked()
            return
        }

        pendingFrames.addLast(PendingFrame(keyframe, ptsUs, annexB))
        pumpInputsLocked(dec)
    }

    private fun pumpInputsLocked(dec: MediaCodec) {
        if (dec !== codec || released.get()) return
        try {
            while (availableInputs.isNotEmpty() && pendingFrames.isNotEmpty()) {
                val frame = pendingFrames.first()
                val inIdx = availableInputs.first()
                val inputBuf = dec.getInputBuffer(inIdx)
                if (inputBuf == null) {
                    availableInputs.removeFirst()
                    continue
                }
                inputBuf.clear()
                if (inputBuf.capacity() < frame.annexB.size) {
                    availableInputs.removeFirst()
                    pendingFrames.removeFirst()
                    dec.queueInputBuffer(inIdx, 0, 0, frame.ptsUs, 0)
                    pendingFrames.clear()
                    waitingForKeyframe = true
                    requestKeyframeThrottledLocked()
                    return
                }
                availableInputs.removeFirst()
                pendingFrames.removeFirst()
                inputBuf.put(frame.annexB)
                val flags = if (frame.keyframe) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
                dec.queueInputBuffer(inIdx, 0, frame.annexB.size, frame.ptsUs, flags)
                consecutiveFailures = 0
            }
        } catch (err: Throwable) {
            handleCodecErrorLocked(err.message ?: "硬件 H.264 喂帧异常", isConfigureError = false)
        }
    }

    private fun configureCodecLocked(
        targetSurface: Surface,
        width: Int,
        height: Int,
        sps: ByteArray?,
        pps: ByteArray?,
    ): Boolean {
        stopCodecLocked()
        return try {
            val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height)
            if (sps != null) {
                format.setByteBuffer("csd-0", ByteBuffer.wrap(sps))
            }
            if (pps != null) {
                format.setByteBuffer("csd-1", ByteBuffer.wrap(pps))
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            }
            format.setInteger(MediaFormat.KEY_PRIORITY, 0)
            runCatching {
                format.setInteger(MediaFormat.KEY_OPERATING_RATE, Short.MAX_VALUE.toInt())
            }
            format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, maxOf(1024 * 1024, width * height))
            val dec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
            dec.setCallback(
                object : MediaCodec.Callback() {
                    override fun onInputBufferAvailable(mc: MediaCodec, index: Int) {
                        if (released.get() || mc !== codec) return
                        availableInputs.addLast(index)
                        pumpInputsLocked(mc)
                    }

                    override fun onOutputBufferAvailable(
                        mc: MediaCodec,
                        index: Int,
                        info: MediaCodec.BufferInfo,
                    ) {
                        if (released.get() || mc !== codec) return
                        try {
                            val render = info.size > 0
                            mc.releaseOutputBuffer(index, render)
                            if (render) {
                                recordRenderedFrameLocked()
                            }
                        } catch (err: Throwable) {
                            Log.w(TAG, "H.264 output release error: ${err.message}")
                        }
                    }

                    override fun onError(mc: MediaCodec, e: MediaCodec.CodecException) {
                        if (released.get() || mc !== codec) return
                        handleCodecErrorLocked(e.message ?: "硬件 H.264 解码异常", isConfigureError = false)
                    }

                    override fun onOutputFormatChanged(mc: MediaCodec, format: MediaFormat) {
                        if (released.get() || mc !== codec) return
                        val w = if (format.containsKey(MediaFormat.KEY_WIDTH)) format.getInteger(MediaFormat.KEY_WIDTH) else configuredW
                        val h = if (format.containsKey(MediaFormat.KEY_HEIGHT)) format.getInteger(MediaFormat.KEY_HEIGHT) else configuredH
                        if (w > 0 && h > 0) {
                            configuredW = w
                            configuredH = h
                        }
                    }
                },
                handler,
            )
            dec.configure(format, targetSurface, null, 0)
            codec = dec
            configuredW = width
            configuredH = height
            configuredSps = sps
            applySurfaceFrameRateLocked(targetSurface, targetSurfaceFps)
            dec.start()
            true
        } catch (err: Throwable) {
            Log.w(TAG, "configure H.264 decoder failed (${width}x${height}): ${err.message}")
            handleCodecErrorLocked(err.message ?: "设备不支持硬件 H.264 解码", isConfigureError = true)
            false
        }
    }

    private fun recordRenderedFrameLocked() {
        renderedInWindow += 1
        val now = SystemClock.elapsedRealtime()
        val elapsed = now - fpsWindowStartMs
        if (!firstFrameOnCurrentSurface) {
            firstFrameOnCurrentSurface = true
            onFrameRendered(configuredW, configuredH, currentFps.coerceAtLeast(1))
        } else if (elapsed >= 1000L) {
            currentFps = ((renderedInWindow * 1000L) / elapsed).toInt().coerceAtLeast(1)
            renderedInWindow = 0
            fpsWindowStartMs = now
            onFrameRendered(configuredW, configuredH, currentFps)
        } else if (currentFps == 0) {
            onFrameRendered(configuredW, configuredH, 1)
        }
    }

    private fun handleCodecErrorLocked(message: String, isConfigureError: Boolean) {
        Log.w(TAG, "H.264 codec error: $message")
        stopCodecLocked()
        waitingForKeyframe = true
        consecutiveFailures += 1
        val threshold = if (isConfigureError) 2 else 4
        if (consecutiveFailures >= threshold && !fallbackNotified) {
            fallbackNotified = true
            onFallbackToJpeg(message)
        } else {
            requestKeyframeThrottledLocked()
        }
    }

    private fun stopCodecLocked() {
        val dec = codec
        // Clear `codec` before `stop`/`release` so any late async callback sees `mc !== codec`.
        codec = null
        availableInputs.clear()
        pendingFrames.clear()
        configuredW = 0
        configuredH = 0
        configuredSps = null
        if (dec != null) {
            runCatching { dec.stop() }
            runCatching { dec.release() }
        }
    }

    private fun applySurfaceFrameRateLocked(target: Surface?, fps: Int) {
        if (target == null || !target.isValid || fps <= 0) return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            runCatching {
                target.setFrameRate(
                    fps.toFloat(),
                    Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE,
                )
            }
        }
    }

    private fun requestKeyframeThrottledLocked() {
        val now = SystemClock.elapsedRealtime()
        if (now - lastKeyframeReqMs >= 700L) {
            lastKeyframeReqMs = now
            onNeedKeyframe()
        }
    }

    private fun extractSpsPps(data: ByteArray): Pair<ByteArray?, ByteArray?> {
        val starts = ArrayList<Pair<Int, Int>>(6)
        var i = 0
        val len = data.size
        while (i + 3 < len) {
            val scLen = when {
                data[i].toInt() == 0 && data[i + 1].toInt() == 0 && data[i + 2].toInt() == 1 -> 3
                i + 4 < len && data[i].toInt() == 0 && data[i + 1].toInt() == 0 &&
                    data[i + 2].toInt() == 0 && data[i + 3].toInt() == 1 -> 4
                else -> 0
            }
            if (scLen > 0) {
                starts.add(i to scLen)
                i += scLen
            } else {
                i += 1
            }
        }
        var sps: ByteArray? = null
        var pps: ByteArray? = null
        for (idx in starts.indices) {
            val (pos, scLen) = starts[idx]
            val nalStart = pos + scLen
            if (nalStart >= len) continue
            val nalEnd = if (idx + 1 < starts.size) starts[idx + 1].first else len
            val nalType = data[nalStart].toInt() and 0x1F
            if (nalType == 7 && sps == null && nalEnd > nalStart) {
                val out = ByteArray(4 + (nalEnd - nalStart))
                out[0] = 0; out[1] = 0; out[2] = 0; out[3] = 1
                System.arraycopy(data, nalStart, out, 4, nalEnd - nalStart)
                sps = out
            } else if (nalType == 8 && pps == null && nalEnd > nalStart) {
                val out = ByteArray(4 + (nalEnd - nalStart))
                out[0] = 0; out[1] = 0; out[2] = 0; out[3] = 1
                System.arraycopy(data, nalStart, out, 4, nalEnd - nalStart)
                pps = out
            }
            if (sps != null && pps != null) break
        }
        return sps to pps
    }
}
