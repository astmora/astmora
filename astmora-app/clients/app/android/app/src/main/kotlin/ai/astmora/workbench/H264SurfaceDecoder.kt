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
 * 零拷贝硬件 H.264（Annex-B）解码器（对齐 MoraLink 低延迟硬件管线）：
 * - 高优先级单线程 `HandlerThread` 独占访问 `MediaCodec`，零竞态、零 UI 掉帧；
 * - 浅队列（最多积压 2 帧）防抖动堆积：网络突发时直接丢弃过期 P 帧并即时请求 IDR，杜绝延迟累积；
 * - API 30+ 开启 `KEY_LOW_LATENCY`、`KEY_PRIORITY=0`、`KEY_OPERATING_RATE` 与 `Surface.setFrameRate`；
 * - 分辨率切换（如切显示器 1080p <-> 2K/4K）自动重建解码器；异常过多时回调切换 JPEG 兜底。
 */
internal class H264SurfaceDecoder(
    private val onNeedKeyframe: () -> Unit,
    private val onFrameRendered: (width: Int, height: Int, fps: Int) -> Unit,
    private val onFallbackToJpeg: (reason: String) -> Unit,
) {
    companion object {
        private const val TAG = "AstmoraH264Dec"
        private const val MAX_QUEUED_PACKETS = 3
    }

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

    private var renderedInWindow = 0
    private var fpsWindowStartMs = SystemClock.elapsedRealtime()
    private var currentFps = 0
    private var firstFrameOnCurrentSurface = false
    private val bufferInfo = MediaCodec.BufferInfo()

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
            waitingForKeyframe = false
        }

        val dec = codec ?: run {
            waitingForKeyframe = true
            requestKeyframeThrottledLocked()
            return
        }

        try {
            val inIdx = dec.dequeueInputBuffer(10_000L)
            if (inIdx >= 0) {
                val inputBuf = dec.getInputBuffer(inIdx)
                if (inputBuf != null) {
                    inputBuf.clear()
                    if (inputBuf.capacity() < annexB.size) {
                        // Input buffer too small for oversized IDR; drop and request fresh keyframe.
                        dec.queueInputBuffer(inIdx, 0, 0, ptsUs, 0)
                        waitingForKeyframe = true
                        requestKeyframeThrottledLocked()
                        return
                    }
                    inputBuf.put(annexB)
                    val flags = if (keyframe) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
                    dec.queueInputBuffer(inIdx, 0, annexB.size, ptsUs, flags)
                }
            } else {
                // Drain output first when decoder input queue is momentarily full.
                drainOutputsLocked(dec)
                if (!keyframe) {
                    waitingForKeyframe = true
                    requestKeyframeThrottledLocked()
                }
                return
            }

            drainOutputsLocked(dec)
            consecutiveFailures = 0
        } catch (err: Throwable) {
            Log.w(TAG, "H.264 decode error: ${err.message}")
            stopCodecLocked()
            waitingForKeyframe = true
            consecutiveFailures += 1
            if (consecutiveFailures >= 4 && !fallbackNotified) {
                fallbackNotified = true
                onFallbackToJpeg(err.message ?: "硬件 H.264 解码异常")
            } else {
                requestKeyframeThrottledLocked()
            }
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
            dec.configure(format, targetSurface, null, 0)
            dec.start()
            applySurfaceFrameRateLocked(targetSurface, targetSurfaceFps)
            codec = dec
            configuredW = width
            configuredH = height
            configuredSps = sps
            true
        } catch (err: Throwable) {
            Log.w(TAG, "configure H.264 decoder failed (${width}x${height}): ${err.message}")
            stopCodecLocked()
            consecutiveFailures += 1
            if (consecutiveFailures >= 2 && !fallbackNotified) {
                fallbackNotified = true
                onFallbackToJpeg(err.message ?: "设备不支持硬件 H.264 解码")
            }
            false
        }
    }

    private fun drainOutputsLocked(dec: MediaCodec) {
        var loops = 0
        while (loops < 8) {
            loops += 1
            val outIdx = dec.dequeueOutputBuffer(bufferInfo, 0L)
            when {
                outIdx >= 0 -> {
                    val render = bufferInfo.size > 0
                    dec.releaseOutputBuffer(outIdx, render)
                    if (render) {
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
                }
                outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                    val fmt = dec.outputFormat
                    val w = if (fmt.containsKey(MediaFormat.KEY_WIDTH)) fmt.getInteger(MediaFormat.KEY_WIDTH) else configuredW
                    val h = if (fmt.containsKey(MediaFormat.KEY_HEIGHT)) fmt.getInteger(MediaFormat.KEY_HEIGHT) else configuredH
                    if (w > 0 && h > 0) {
                        configuredW = w
                        configuredH = h
                    }
                }
                else -> break
            }
        }
    }

    private fun stopCodecLocked() {
        val dec = codec
        codec = null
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
