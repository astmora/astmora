package ai.astmora.workbench

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString.Companion.toByteString
import java.io.ByteArrayOutputStream
import java.net.URLEncoder
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.TimeUnit
import kotlin.math.sqrt

/**
 * 实时流式语音识别回调（所有回调均投递至主线程，便于 Kotlin Compose 与 Java Overlay 复用）。
 */
interface StreamingVoiceListener {
    fun onReady()
    fun onRms(level: Float)
    fun onPartial(text: String)
    fun onFinalizing()
    fun onFinal(text: String)
    fun onUnavailable(reason: String)
    fun onError(message: String)
}

/**
 * 基于 AudioRecord (16kHz mono PCM16) + WebSocket (`/api/audio/stream`) 的实时流式语音听写会话：
 * 1. 麦克风立即开始采集并预缓冲首段语音，消除 WebSocket 握手期间的“吞首字”；
 * 2. 每 100ms 实时推送 PCM 帧并输出 RMS 音量，服务端边听边回推 `partial` 预览，停顿/结束时由 Qwen3-ASR 精修；
 * 3. 若当前网关/代理不支持 WebSocket 升级但支持 REST `/api/audio/transcriptions`，结束时自动打包 WAV 无损兜底上传；
 * 4. 若服务端未启用 ASR（503 `asr_not_configured` / 404），通过 `onUnavailable` 通知调用方切回系统语音。
 */
class StreamingVoiceSession private constructor(
    private val appContext: Context,
    private val language: String,
    private val prompt: String,
    private val listener: StreamingVoiceListener,
) {
    companion object {
        private const val SAMPLE_RATE = 16_000
        private const val FRAME_BYTES = 1_280 // 40ms @ 16kHz 16-bit mono for low-latency streaming ASR
        private const val MAX_RECORD_MS = 120_000L
        private const val MIN_RECORD_MS = 250L
        private const val MAX_PCM_BUFFER_BYTES = SAMPLE_RATE * 2 * 125 // ~4 MB safety cap
        private const val FINISH_WAIT_MS = 15_000L

        private val mainHandler by lazy { Handler(Looper.getMainLooper()) }
        private val ioPool = Executors.newCachedThreadPool()
        private val jsonParser = Json { ignoreUnknownKeys = true; isLenient = true }

        @JvmStatic
        @JvmOverloads
        fun start(
            context: Context,
            listener: StreamingVoiceListener,
            language: String = "",
            prompt: String = "",
        ): StreamingVoiceSession {
            val session = StreamingVoiceSession(
                appContext = context.applicationContext,
                language = language.trim(),
                prompt = prompt.trim(),
                listener = listener,
            )
            session.begin()
            return session
        }

        internal fun encodePcm16ToWav(pcm: ByteArray, sampleRate: Int = SAMPLE_RATE): ByteArray {
            val channels = 1
            val bitsPerSample = 16
            val byteRate = sampleRate * channels * bitsPerSample / 8
            val blockAlign = channels * bitsPerSample / 8
            val dataSize = pcm.size
            val totalSize = 36 + dataSize
            val header = ByteBuffer.allocate(44).order(ByteOrder.LITTLE_ENDIAN).apply {
                put("RIFF".toByteArray(Charsets.US_ASCII))
                putInt(totalSize)
                put("WAVE".toByteArray(Charsets.US_ASCII))
                put("fmt ".toByteArray(Charsets.US_ASCII))
                putInt(16) // PCM fmt chunk size
                putShort(1) // PCM format
                putShort(channels.toShort())
                putInt(sampleRate)
                putInt(byteRate)
                putShort(blockAlign.toShort())
                putShort(bitsPerSample.toShort())
                put("data".toByteArray(Charsets.US_ASCII))
                putInt(dataSize)
            }.array()
            return ByteArray(header.size + pcm.size).also { out ->
                System.arraycopy(header, 0, out, 0, header.size)
                System.arraycopy(pcm, 0, out, header.size, pcm.size)
            }
        }

        internal fun computeNormalizedRms(pcm: ByteArray, length: Int): Float {
            val sampleCount = length / 2
            if (sampleCount <= 0) return 0.08f
            var sumSq = 0.0
            var i = 0
            while (i + 1 < length) {
                val lo = pcm[i].toInt() and 0xFF
                val hi = pcm[i + 1].toInt()
                val sample = ((hi shl 8) or lo).toDouble()
                sumSq += sample * sample
                i += 2
            }
            val rms = sqrt(sumSq / sampleCount) / 32768.0
            return (rms * 4.5).toFloat().coerceIn(0.08f, 1f)
        }

        internal fun buildAudioStreamWsUrl(
            baseUrl: String,
            deviceToken: String,
            language: String,
            prompt: String,
        ): String {
            val normalized = normalizeServerBaseUrl(baseUrl) ?: baseUrl.trim().trimEnd('/')
            val wsOrigin = when {
                normalized.startsWith("https://", ignoreCase = true) -> "wss://" + normalized.substring(8)
                normalized.startsWith("http://", ignoreCase = true) -> "ws://" + normalized.substring(7)
                normalized.startsWith("wss://", ignoreCase = true) ||
                    normalized.startsWith("ws://", ignoreCase = true) -> normalized
                else -> "ws://$normalized"
            }.trimEnd('/')
            val params = buildList {
                if (deviceToken.isNotBlank()) {
                    add("token=${URLEncoder.encode(deviceToken.trim(), "UTF-8")}")
                }
                if (language.isNotBlank()) {
                    add("language=${URLEncoder.encode(language, "UTF-8")}")
                }
                if (prompt.isNotBlank()) {
                    add("prompt=${URLEncoder.encode(prompt, "UTF-8")}")
                }
            }
            return if (params.isEmpty()) {
                "$wsOrigin/api/audio/stream"
            } else {
                "$wsOrigin/api/audio/stream?${params.joinToString("&")}"
            }
        }
    }

    private val recording = AtomicBoolean(false)
    private val finishing = AtomicBoolean(false)
    private val terminated = AtomicBoolean(false)
    private val finishedLock = Any()

    private val wsLock = Any()
    private var activeSocket: WebSocket? = null
    private var wsOpened = false
    private var wsUnavailable = false
    private var wsFailedReason: String = ""
    private val pendingFrames = ArrayDeque<ByteArray>()

    private val pcmLock = Any()
    private val pcmBackup = ByteArrayOutputStream(65_536)

    @Volatile
    private var latestPartialText: String = ""
    @Volatile
    private var startedAtMs: Long = 0L
    @Volatile
    private var smoothRms: Float = 0.12f
    @Volatile
    private var audioRecord: AudioRecord? = null

    private val wsClient = WorkbenchApi.httpClient.newBuilder()
        .connectTimeout(5, TimeUnit.SECONDS)
        .readTimeout(0, TimeUnit.MILLISECONDS)
        .pingInterval(15, TimeUnit.SECONDS)
        .build()

    private var candidateList: List<ServerEndpoint> = emptyList()
    private var candidateIdx: Int = 0

    private fun begin() {
        ServerEndpointStore.init(appContext)
        candidateList = ServerEndpointStore.candidateEndpoints(appContext)
            .filter { it.baseUrl.isNotBlank() }
            .ifEmpty {
                val active = ServerEndpointStore.activeBaseUrl(appContext).trim()
                if (active.isNotBlank()) {
                    listOf(
                        ServerEndpoint(
                            id = "fallback",
                            label = "default",
                            baseUrl = active,
                            kind = ServerNetworkKind.Lan,
                            enabled = true,
                        ),
                    )
                } else {
                    emptyList()
                }
            }
        candidateIdx = 0

        if (candidateList.isEmpty()) {
            if (terminated.compareAndSet(false, true)) {
                postMain { listener.onUnavailable("尚未连接 Astmora 主机") }
            }
            return
        }

        ioPool.execute {
            val rec = createAndStartAudioRecord()
            if (rec == null) {
                if (terminated.compareAndSet(false, true)) {
                    postMain { listener.onError("无法启动麦克风录音") }
                }
                return@execute
            }
            audioRecord = rec
            startedAtMs = SystemClock.elapsedRealtime()
            recording.set(true)
            postMain { listener.onReady() }

            // Connect WebSocket in parallel while AudioRecord already pre-buffers first frames
            connectNextCandidate()

            // Continuous 100ms PCM capture & streaming loop
            val buf = ByteArray(FRAME_BYTES)
            try {
                while (recording.get() && !terminated.get()) {
                    val read = rec.read(buf, 0, buf.size)
                    if (read <= 0) {
                        if (read < 0) break
                        continue
                    }
                    val rms = computeNormalizedRms(buf, read)
                    smoothRms = smoothRms * 0.45f + rms * 0.55f
                    val levelSnapshot = smoothRms
                    postMain {
                        if (recording.get() && !terminated.get()) {
                            listener.onRms(levelSnapshot)
                        }
                    }

                    val chunk = buf.copyOf(read)
                    synchronized(pcmLock) {
                        if (pcmBackup.size() + chunk.size <= MAX_PCM_BUFFER_BYTES) {
                            pcmBackup.write(chunk)
                        }
                    }
                    enqueueOrSendFrame(chunk)

                    if (SystemClock.elapsedRealtime() - startedAtMs >= MAX_RECORD_MS) {
                        finish()
                        break
                    }
                }
            } finally {
                releaseAudioRecord(rec)
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun createAndStartAudioRecord(): AudioRecord? {
        val minBuf = AudioRecord.getMinBufferSize(
            SAMPLE_RATE,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT,
        )
        if (minBuf <= 0) return null
        val bufferSize = maxOf(minBuf * 2, FRAME_BYTES * 6)
        for (source in intArrayOf(MediaRecorder.AudioSource.VOICE_RECOGNITION, MediaRecorder.AudioSource.MIC)) {
            val rec = runCatching {
                AudioRecord(
                    source,
                    SAMPLE_RATE,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT,
                    bufferSize,
                )
            }.getOrNull() ?: continue
            if (rec.state != AudioRecord.STATE_INITIALIZED) {
                runCatching { rec.release() }
                continue
            }
            val started = runCatching {
                rec.startRecording()
                rec.recordingState == AudioRecord.RECORDSTATE_RECORDING
            }.getOrDefault(false)
            if (started) return rec
            runCatching { rec.release() }
        }
        return null
    }

    private fun releaseAudioRecord(rec: AudioRecord?) {
        val target = rec ?: audioRecord
        audioRecord = null
        if (target != null) {
            runCatching {
                if (target.recordingState == AudioRecord.RECORDSTATE_RECORDING) {
                    target.stop()
                }
            }
            runCatching { target.release() }
        }
    }

    private fun enqueueOrSendFrame(chunk: ByteArray) {
        synchronized(wsLock) {
            val sock = activeSocket
            if (wsOpened && sock != null) {
                sock.send(chunk.toByteString(0, chunk.size))
            } else if (!wsUnavailable) {
                if (pendingFrames.size > 200) {
                    pendingFrames.removeFirst()
                }
                pendingFrames.addLast(chunk)
            }
        }
    }

    private fun connectNextCandidate() {
        if (terminated.get()) return
        val ep = synchronized(wsLock) {
            if (candidateIdx >= candidateList.size) return
            candidateList[candidateIdx++]
        }
        val wsUrl = buildAudioStreamWsUrl(ep.baseUrl, ep.deviceToken, language, prompt)
        val req = Request.Builder().url(wsUrl).build()
        val socket = wsClient.newWebSocket(
            req,
            object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    ServerEndpointStore.markSuccess(ep.baseUrl)
                    synchronized(wsLock) {
                        if (terminated.get()) {
                            webSocket.close(1000, "cancelled")
                            return
                        }
                        wsOpened = true
                        while (pendingFrames.isNotEmpty()) {
                            val frame = pendingFrames.removeFirst()
                            webSocket.send(frame.toByteString(0, frame.size))
                        }
                        if (finishing.get()) {
                            webSocket.send("""{"type":"finish"}""")
                        }
                    }
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    if (terminated.get()) return
                    val obj = runCatching { jsonParser.parseToJsonElement(text) as? JsonObject }.getOrNull()
                        ?: return
                    val type = obj["type"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                    when (type) {
                        "partial", "segment" -> {
                            val live = obj["text"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                            if (live.isNotEmpty()) {
                                latestPartialText = live
                                postMain {
                                    if (!terminated.get()) {
                                        listener.onPartial(live)
                                    }
                                }
                            }
                        }
                        "final" -> {
                            val finalText = obj["text"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                                .ifEmpty { latestPartialText }
                            if (terminated.compareAndSet(false, true)) {
                                runCatching { webSocket.close(1000, "done") }
                                postMain { listener.onFinal(finalText) }
                            }
                        }
                        "error" -> {
                            val msg = obj["message"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                            if (msg.contains("asr_not_configured")) {
                                synchronized(wsLock) {
                                    wsUnavailable = true
                                    wsOpened = false
                                }
                                if (terminated.compareAndSet(false, true)) {
                                    recording.set(false)
                                    releaseAudioRecord(null)
                                    runCatching { webSocket.close(1000, "unavailable") }
                                    postMain { listener.onUnavailable("服务端尚未启用语音识别 (ASR)") }
                                }
                            } else {
                                synchronized(wsLock) {
                                    wsFailedReason = msg.ifEmpty { "流式语音转写失败" }
                                    wsOpened = false
                                }
                                if (finishing.get()) {
                                    triggerRestFallbackOrFinish()
                                }
                            }
                        }
                    }
                }

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                    synchronized(wsLock) {
                        if (activeSocket === webSocket) {
                            activeSocket = null
                            wsOpened = false
                        }
                    }
                    if (finishing.get() && !terminated.get()) {
                        triggerRestFallbackOrFinish()
                    }
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    val code = response?.code ?: 0
                    val bodySnippet = runCatching { response?.body?.string().orEmpty() }.getOrDefault("")
                    synchronized(wsLock) {
                        if (activeSocket === webSocket) {
                            activeSocket = null
                            wsOpened = false
                        }
                    }
                    if (code == 503 && bodySnippet.contains("asr_not_configured")) {
                        synchronized(wsLock) { wsUnavailable = true }
                        if (terminated.compareAndSet(false, true)) {
                            recording.set(false)
                            releaseAudioRecord(null)
                            postMain { listener.onUnavailable("服务端尚未启用语音识别 (ASR)") }
                        }
                        return
                    }
                    if (code == 404) {
                        // Endpoint reachable but server doesn't have /api/audio/stream yet -> keep recording, REST fallback on finish
                        synchronized(wsLock) {
                            wsFailedReason = "HTTP 404"
                            pendingFrames.clear()
                        }
                        if (finishing.get()) {
                            triggerRestFallbackOrFinish()
                        }
                        return
                    }
                    // Try next candidate endpoint if still recording
                    val hasMore = synchronized(wsLock) { candidateIdx < candidateList.size }
                    if (hasMore && !terminated.get()) {
                        connectNextCandidate()
                        return
                    }
                    synchronized(wsLock) {
                        wsFailedReason = t.message?.takeIf { it.isNotBlank() } ?: "流式连接中断"
                        pendingFrames.clear()
                    }
                    if (finishing.get() && !terminated.get()) {
                        triggerRestFallbackOrFinish()
                    }
                }
            },
        )
        synchronized(wsLock) {
            activeSocket = socket
        }
    }

    /**
     * 结束录音并等待 Qwen3-ASR-1.7B 精修最终文本。
     */
    fun finish() {
        if (terminated.get()) return
        if (!finishing.compareAndSet(false, true)) return
        val elapsedMs = if (startedAtMs > 0L) SystemClock.elapsedRealtime() - startedAtMs else 0L
        recording.set(false)
        releaseAudioRecord(null)

        if (elapsedMs < MIN_RECORD_MS && latestPartialText.isBlank()) {
            if (terminated.compareAndSet(false, true)) {
                closeSocketQuietly()
                postMain { listener.onError("说话时间太短，请重试") }
            }
            return
        }

        postMain {
            if (!terminated.get()) {
                listener.onFinalizing()
            }
        }

        val sentFinish = synchronized(wsLock) {
            val sock = activeSocket
            if (wsOpened && sock != null) {
                sock.send("""{"type":"finish"}""")
                true
            } else {
                false
            }
        }

        if (sentFinish) {
            // Guard against lost final frame: fall back cleanly after timeout
            mainHandler.postDelayed({
                if (!terminated.get()) {
                    triggerRestFallbackOrFinish()
                }
            }, FINISH_WAIT_MS)
        } else {
            triggerRestFallbackOrFinish()
        }
    }

    /**
     * 取消录音并丢弃本次结果（不触发回调）。
     */
    fun cancel() {
        if (!terminated.compareAndSet(false, true)) return
        recording.set(false)
        finishing.set(true)
        releaseAudioRecord(null)
        synchronized(wsLock) {
            val sock = activeSocket
            activeSocket = null
            wsOpened = false
            pendingFrames.clear()
            if (sock != null) {
                runCatching { sock.send("""{"type":"cancel"}""") }
                runCatching { sock.close(1000, "cancelled") }
            }
        }
    }

    private fun triggerRestFallbackOrFinish() {
        ioPool.execute {
            synchronized(finishedLock) {
                if (terminated.get()) return@execute
            }
            val pcm = synchronized(pcmLock) { pcmBackup.toByteArray() }
            if (pcm.size >= 1600) {
                try {
                    val wav = encodePcm16ToWav(pcm, SAMPLE_RATE)
                    val res = WorkbenchApi.transcribeAudioSync(
                        bytes = wav,
                        fileName = "voice.wav",
                        mimeType = "audio/wav",
                        language = language,
                        prompt = prompt,
                    )
                    val finalText = res.text.ifBlank { latestPartialText }
                    if (terminated.compareAndSet(false, true)) {
                        closeSocketQuietly()
                        postMain { listener.onFinal(finalText) }
                    }
                    return@execute
                } catch (unavailable: AsrUnavailableException) {
                    if (terminated.compareAndSet(false, true)) {
                        closeSocketQuietly()
                        postMain { listener.onUnavailable(unavailable.message ?: "服务端尚未启用语音识别 (ASR)") }
                    }
                    return@execute
                } catch (err: Exception) {
                    if (latestPartialText.isNotBlank()) {
                        if (terminated.compareAndSet(false, true)) {
                            closeSocketQuietly()
                            postMain { listener.onFinal(latestPartialText) }
                        }
                        return@execute
                    }
                    if (terminated.compareAndSet(false, true)) {
                        closeSocketQuietly()
                        val msg = err.message?.takeIf { it.isNotBlank() } ?: wsFailedReason.ifBlank { "语音转写失败" }
                        postMain { listener.onError(msg) }
                    }
                    return@execute
                }
            }
            if (terminated.compareAndSet(false, true)) {
                closeSocketQuietly()
                if (latestPartialText.isNotBlank()) {
                    postMain { listener.onFinal(latestPartialText) }
                } else {
                    postMain { listener.onError("说话时间太短，请重试") }
                }
            }
        }
    }

    private fun closeSocketQuietly() {
        synchronized(wsLock) {
            val sock = activeSocket
            activeSocket = null
            wsOpened = false
            pendingFrames.clear()
            if (sock != null) {
                runCatching { sock.close(1000, "done") }
            }
        }
    }

    private fun postMain(block: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            block()
        } else {
            mainHandler.post(block)
        }
    }
}
