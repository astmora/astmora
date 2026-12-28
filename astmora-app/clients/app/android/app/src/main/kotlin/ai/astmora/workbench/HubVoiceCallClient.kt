package ai.astmora.workbench

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.media.audiofx.AcousticEchoCanceler
import android.media.audiofx.AutomaticGainControl
import android.media.audiofx.NoiseSuppressor
import android.os.Build
import android.os.Handler
import android.os.Looper
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import java.io.ByteArrayOutputStream
import java.net.URLEncoder
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.min
import kotlin.math.sqrt

enum class HubVoiceCallState {
    Connecting,
    Idle,
    Listening,
    Transcribing,
    Thinking,
    Speaking,
    Interrupted,
    Closed,
}

enum class HubVoiceCallMode {
    HandsFree,
    Manual,
}

data class HubVoiceTranscriptItem(
    val id: String,
    val role: String, // "user" | "assistant"
    val text: String,
    val streaming: Boolean = false,
    val turnId: Long = 0L,
    val speakerVerified: Boolean? = null,
    val speakerScore: Double? = null,
)

data class HubVoiceConfirmRequest(
    val confirmId: String,
    val deviceId: String,
    val category: String,
    val summary: String,
    val command: String,
    val timeoutSecs: Long,
    val expiresAtMs: Long,
)

data class HubVoiceCallSnapshot(
    val connected: Boolean = false,
    val state: HubVoiceCallState = HubVoiceCallState.Connecting,
    val mode: HubVoiceCallMode = HubVoiceCallMode.HandsFree,
    val micActive: Boolean = false,
    val micMuted: Boolean = false,
    val ttsEnabled: Boolean = true,
    val aecActive: Boolean = false,
    val voice: String = "vivian",
    val userLevel: Float = 0f,
    val assistantLevel: Float = 0f,
    val partialUserText: String = "",
    val activeToolLabel: String = "",
    val transcript: List<HubVoiceTranscriptItem> = emptyList(),
    val error: String = "",
    val asrConfigured: Boolean = false,
    val ttsConfigured: Boolean = false,
    val voiceprintEnabled: Boolean = true,
    val voiceprintNotice: String = "",
    val lastSpeakerVerified: Boolean? = null,
    val lastSpeakerScore: Double? = null,
    val originDeviceId: String = "",
    val originDeviceName: String = "",
    val activeTargetDeviceId: String = "",
    val activeTargetDeviceName: String = "",
    val pendingConfirms: List<HubVoiceConfirmRequest> = emptyList(),
)

/**
 * Pure-Kotlin VAD decision state machine so both live AudioRecord loop and JVM unit tests share exact behavior.
 */
internal class VoiceCallVadEngine(
    private val frameMs: Int = 40,
    private val speechStartRms: Float = 0.024f,
    private val speechContinueRms: Float = 0.015f,
    private val speechOnsetMs: Int = 120,
    private val silenceCommitMs: Int = 900,
    private val maxUtteranceMs: Int = 45_000,
    private val bargeInRms: Float = 0.085f,
    private val bargeInMs: Int = 240,
) {
    enum class Action {
        None,
        StartListening,
        StreamFrame,
        CommitUtterance,
        BargeInAndListen,
    }

    var speaking: Boolean = false
        private set
    private var onsetMs = 0
    private var silenceMs = 0
    private var utteranceMs = 0
    private var bargeInAccumMs = 0

    fun reset() {
        speaking = false
        onsetMs = 0
        silenceMs = 0
        utteranceMs = 0
        bargeInAccumMs = 0
    }

    fun onFrame(rms: Float, assistantSpeaking: Boolean, allowNewUtterance: Boolean): Action {
        if (assistantSpeaking) {
            speaking = false
            onsetMs = 0
            silenceMs = 0
            utteranceMs = 0
            if (rms >= bargeInRms) {
                bargeInAccumMs += frameMs
                if (bargeInAccumMs >= bargeInMs) {
                    bargeInAccumMs = 0
                    speaking = true
                    return Action.BargeInAndListen
                }
            } else {
                bargeInAccumMs = maxOf(0, bargeInAccumMs - frameMs * 2)
            }
            return Action.None
        }

        bargeInAccumMs = 0
        if (!allowNewUtterance && !speaking) {
            onsetMs = 0
            return Action.None
        }

        if (!speaking) {
            if (rms >= speechStartRms) {
                onsetMs += frameMs
                if (onsetMs >= speechOnsetMs) {
                    speaking = true
                    onsetMs = 0
                    silenceMs = 0
                    utteranceMs = 0
                    return Action.StartListening
                }
            } else {
                onsetMs = 0
            }
            return Action.None
        }

        utteranceMs += frameMs
        if (rms < speechContinueRms) {
            silenceMs += frameMs
        } else {
            silenceMs = 0
        }
        if (silenceMs >= silenceCommitMs || utteranceMs >= maxUtteranceMs) {
            reset()
            return Action.CommitUtterance
        }
        return Action.StreamFrame
    }
}

/**
 * Android 原生全双工智能中枢语音通话客户端：
 * - 上行：AudioRecord (16kHz Mono PCM16, VOICE_COMMUNICATION) + 系统硬件 AEC/NS/AGC + 自适应 VAD / 按键模式
 * - 通道：单条双向 WebSocket (`/api/voice/session?tts_format=pcm`)，多端点自动故障转移
 * - 下行：AudioTrack (24kHz Mono PCM16, USAGE_VOICE_COMMUNICATION) 零解码流式播放，打断时 0ms pause+flush
 */
class HubVoiceCallClient(
    context: Context,
    private val agentId: String,
    private val sessionId: String,
    initialVoice: String = "zf_001",
    private val language: String = "zh",
    initialMode: HubVoiceCallMode = HubVoiceCallMode.HandsFree,
    private val continuousVad: Boolean = true,
    private val callId: String = "",
    private val openingLine: String = "",
    private val onSnapshot: (HubVoiceCallSnapshot) -> Unit,
    private val onTurnCompleted: () -> Unit = {},
) {
    companion object {
        private const val CAPTURE_SAMPLE_RATE = 16_000
        private const val CAPTURE_FRAME_MS = 40
        private const val CAPTURE_FRAME_BYTES = CAPTURE_SAMPLE_RATE * 2 * CAPTURE_FRAME_MS / 1000 // 1280B
        private const val PRE_ROLL_FRAMES = 8 // 320ms
        private const val DEFAULT_PLAYBACK_SAMPLE_RATE = 24_000

        private val mainHandler by lazy { Handler(Looper.getMainLooper()) }
        private val ioPool = Executors.newCachedThreadPool()
        private val jsonParser = Json { ignoreUnknownKeys = true; isLenient = true }

        internal fun buildVoiceSessionWsUrl(
            baseUrl: String,
            deviceToken: String,
            agentId: String,
            sessionId: String,
            voice: String,
            language: String,
            ttsFormat: String = "pcm",
            continuous: Boolean = false,
            callId: String = "",
            openingLine: String = "",
            originDeviceId: String = "",
            originDeviceName: String = "",
            originPlatform: String = "",
            targetDeviceId: String = "",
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
                if (agentId.isNotBlank()) {
                    add("agent_id=${URLEncoder.encode(agentId.trim(), "UTF-8")}")
                }
                if (sessionId.isNotBlank()) {
                    add("session_id=${URLEncoder.encode(sessionId.trim(), "UTF-8")}")
                }
                if (voice.isNotBlank()) {
                    add("voice=${URLEncoder.encode(voice.trim(), "UTF-8")}")
                }
                if (language.isNotBlank()) {
                    add("language=${URLEncoder.encode(language.trim(), "UTF-8")}")
                }
                if (ttsFormat.isNotBlank()) {
                    add("tts_format=${URLEncoder.encode(ttsFormat.trim(), "UTF-8")}")
                }
                if (continuous) {
                    add("continuous=true")
                }
                if (callId.isNotBlank()) {
                    add("call_id=${URLEncoder.encode(callId.trim(), "UTF-8")}")
                }
                if (openingLine.isNotBlank()) {
                    add("opening_line=${URLEncoder.encode(openingLine.trim(), "UTF-8")}")
                }
                if (originDeviceId.isNotBlank()) {
                    add("origin_device_id=${URLEncoder.encode(originDeviceId.trim(), "UTF-8")}")
                }
                if (originDeviceName.isNotBlank()) {
                    add("origin_device_name=${URLEncoder.encode(originDeviceName.trim(), "UTF-8")}")
                }
                if (originPlatform.isNotBlank()) {
                    add("origin_platform=${URLEncoder.encode(originPlatform.trim(), "UTF-8")}")
                }
                if (targetDeviceId.isNotBlank()) {
                    add("target_device_id=${URLEncoder.encode(targetDeviceId.trim(), "UTF-8")}")
                }
            }
            return "$wsOrigin/api/voice/session?${params.joinToString("&")}"
        }

        internal fun computeRawRms(pcm: ByteArray, length: Int = pcm.size): Float {
            val sampleCount = length / 2
            if (sampleCount <= 0) return 0f
            var sumSq = 0.0
            var i = 0
            while (i + 1 < length) {
                val lo = pcm[i].toInt() and 0xFF
                val hi = pcm[i + 1].toInt()
                val sample = ((hi shl 8) or lo).toDouble() / 32768.0
                sumSq += sample * sample
                i += 2
            }
            return sqrt(sumSq / sampleCount).toFloat().coerceIn(0f, 1f)
        }

        /**
         * Strips a standard RIFF/WAVE header if upstream sent WAV instead of raw PCM16.
         */
        internal fun extractPcm16Bytes(raw: ByteArray, mime: String): ByteArray {
            if (raw.size >= 44 &&
                raw[0] == 'R'.code.toByte() &&
                raw[1] == 'I'.code.toByte() &&
                raw[2] == 'F'.code.toByte() &&
                raw[3] == 'F'.code.toByte()
            ) {
                // Find the "data" subchunk offset safely
                var offset = 12
                while (offset + 8 <= raw.size) {
                    val isData = raw[offset] == 'd'.code.toByte() &&
                        raw[offset + 1] == 'a'.code.toByte() &&
                        raw[offset + 2] == 't'.code.toByte() &&
                        raw[offset + 3] == 'a'.code.toByte()
                    val chunkSize = (raw[offset + 4].toInt() and 0xFF) or
                        ((raw[offset + 5].toInt() and 0xFF) shl 8) or
                        ((raw[offset + 6].toInt() and 0xFF) shl 16) or
                        ((raw[offset + 7].toInt() and 0xFF) shl 24)
                    if (isData) {
                        val start = offset + 8
                        val end = min(raw.size, start + maxOf(0, chunkSize))
                        return if (start < end) raw.copyOfRange(start, end) else ByteArray(0)
                    }
                    if (chunkSize < 0) break
                    offset += 8 + chunkSize + (chunkSize and 1)
                }
                return raw.copyOfRange(44, raw.size)
            }
            if (mime.contains("pcm", ignoreCase = true) || mime.isBlank()) {
                return raw
            }
            return raw
        }
    }

    private data class PendingAudioMeta(
        val turnId: Long,
        val seq: Int,
        val mime: String,
        val sampleRate: Int,
    )

    private data class PlaybackChunk(
        val gen: Int,
        val turnId: Long,
        val sampleRate: Int,
        val pcm: ByteArray,
    )

    private val appContext = context.applicationContext
    private val disposed = AtomicBoolean(false)
    private val stateLock = Any()
    private val wsLock = Any()

    private var snapshot = HubVoiceCallSnapshot(
        mode = initialMode,
        voice = initialVoice.ifBlank { "vivian" },
    )

    private var activeSocket: WebSocket? = null
    private var candidateList: List<ServerEndpoint> = emptyList()
    private var candidateIdx = 0

    @Volatile
    private var pendingMeta: PendingAudioMeta? = null
    private val activeTurnId = AtomicLong(0L)
    private val playbackGen = AtomicInteger(0)
    private val playingAudio = AtomicBoolean(false)
    private val serverTtsDoneTurn = AtomicLong(-1L)
    private val serverVadEnabled = AtomicBoolean(false)
    private val lastReportedPlayback = AtomicBoolean(false)

    // Audio hardware handles
    private val audioManager by lazy {
        appContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
    }
    private var previousAudioMode: Int = AudioManager.MODE_NORMAL
    private var previousSpeakerphoneOn: Boolean = false
    private var audioModeConfigured = false

    @Volatile
    private var audioRecord: AudioRecord? = null
    private var aec: AcousticEchoCanceler? = null
    private var ns: NoiseSuppressor? = null
    private var agc: AutomaticGainControl? = null

    private val trackLock = Any()
    private var audioTrack: AudioTrack? = null
    private var audioTrackSampleRate = 0
    private val playbackQueue = LinkedBlockingQueue<PlaybackChunk>()

    // Capture / VAD loop state
    private val preRoll = ArrayDeque<ByteArray>()
    private val vad = VoiceCallVadEngine(frameMs = CAPTURE_FRAME_MS)
    @Volatile
    private var serverListening = false
    @Volatile
    private var manualRecording = false
    @Volatile
    private var smoothUserLevel = 0f

    // Temporary clean PCM16 capture for voiceprint enrollment / verification without mic contention
    private val clipLock = Any()
    @Volatile
    private var clipCapturing = false
    private var clipBuffer: ByteArrayOutputStream? = null
    private var clipTargetBytes: Int = 0
    private var clipLatch: CountDownLatch? = null

    private val wsClient = WorkbenchApi.httpClient.newBuilder()
        .connectTimeout(6, TimeUnit.SECONDS)
        .readTimeout(0, TimeUnit.MILLISECONDS)
        .pingInterval(18, TimeUnit.SECONDS)
        .build()

    fun start() {
        ServerEndpointStore.init(appContext)
        candidateList = ServerEndpointStore.candidateEndpoints(appContext).ifEmpty {
            listOf(
                ServerEndpoint(
                    id = "fallback",
                    label = "default",
                    baseUrl = ServerEndpointStore.activeBaseUrl(appContext),
                    kind = ServerNetworkKind.Lan,
                    enabled = true,
                ),
            )
        }
        candidateIdx = 0
        configureVoiceAudioRouting()
        connectNextCandidate()
        ioPool.execute(::captureLoop)
        ioPool.execute(::playbackLoop)
    }

    fun close() {
        if (!disposed.compareAndSet(false, true)) return
        playbackGen.incrementAndGet()
        playbackQueue.clear()
        playbackQueue.offer(PlaybackChunk(gen = -1, turnId = -1, sampleRate = 0, pcm = ByteArray(0)))
        stopAndReleaseAudioTrack()
        releaseAudioRecord()
        restoreVoiceAudioRouting()
        synchronized(wsLock) {
            runCatching { activeSocket?.close(1000, "hangup") }
            activeSocket = null
        }
        updateSnapshot { it.copy(connected = false, state = HubVoiceCallState.Closed, micActive = false) }
    }

    fun setMode(mode: HubVoiceCallMode) {
        updateSnapshot { it.copy(mode = mode) }
        if (mode == HubVoiceCallMode.Manual && serverListening && !manualRecording) {
            serverListening = false
            vad.reset()
            sendJson("""{"type":"cancel_listening"}""")
            updateSnapshot { it.copy(state = HubVoiceCallState.Idle, partialUserText = "") }
        }
    }

    fun setMicMuted(muted: Boolean) {
        if (muted && serverListening) {
            serverListening = false
            manualRecording = false
            vad.reset()
            sendJson("""{"type":"cancel_listening"}""")
        }
        updateSnapshot {
            it.copy(
                micMuted = muted,
                userLevel = if (muted) 0f else it.userLevel,
                partialUserText = if (muted) "" else it.partialUserText,
            )
        }
    }

    fun setTtsEnabled(enabled: Boolean) {
        if (!enabled) {
            stopPlaybackNow()
        }
        sendJson("""{"type":"set_config","tts_enabled":$enabled}""")
        updateSnapshot { it.copy(ttsEnabled = enabled) }
    }

    fun setVoice(voice: String) {
        val clean = voice.trim()
        if (clean.isEmpty()) return
        val escaped = escapeJsonString(clean)
        sendJson("""{"type":"set_config","voice":"$escaped"}""")
        updateSnapshot { it.copy(voice = clean) }
    }

    fun setVoiceprintEnabled(enabled: Boolean) {
        sendJson("""{"type":"set_config","voiceprint_enabled":$enabled}""")
        updateSnapshot {
            it.copy(
                voiceprintEnabled = enabled,
                voiceprintNotice = if (enabled) "" else it.voiceprintNotice,
            )
        }
    }

    fun setTargetDevice(deviceId: String, deviceName: String = "") {
        val cleanId = deviceId.trim()
        if (cleanId.isEmpty()) return
        val escapedId = escapeJsonString(cleanId)
        val cleanName = deviceName.trim()
        val payload = if (cleanName.isNotEmpty()) {
            """{"type":"set_target_device","device_id":"$escapedId","device_name":"${escapeJsonString(cleanName)}"}"""
        } else {
            """{"type":"set_target_device","device_id":"$escapedId"}"""
        }
        sendJson(payload)
    }

    fun resolveConfirm(confirmId: String, allow: Boolean, reason: String = "") {
        val cleanId = confirmId.trim()
        if (cleanId.isEmpty()) return
        val escapedId = escapeJsonString(cleanId)
        val cleanReason = reason.trim()
        val payload = if (cleanReason.isNotEmpty()) {
            """{"type":"resolve_confirm","confirm_id":"$escapedId","allow":$allow,"reason":"${escapeJsonString(cleanReason)}"}"""
        } else {
            """{"type":"resolve_confirm","confirm_id":"$escapedId","allow":$allow}"""
        }
        sendJson(payload)
        updateSnapshot { cur ->
            cur.copy(pendingConfirms = cur.pendingConfirms.filterNot { it.confirmId == cleanId })
        }
    }

    /**
     * Captures a clean 16 kHz mono PCM16 WAV clip directly from the active AudioRecord loop
     * while pausing ASR forwarding so enrollment/verification never collides with the call mic.
     */
    fun captureVoiceprintWavBlocking(durationMs: Int = 3500): ByteArray {
        val targetMs = durationMs.coerceIn(1500, 8000)
        val targetBytes = CAPTURE_SAMPLE_RATE * 2 * targetMs / 1000
        stopPlaybackNow()
        sendJson("""{"type":"cancel_listening"}""")
        val latch = CountDownLatch(1)
        val out = ByteArrayOutputStream(targetBytes + 4096)
        synchronized(clipLock) {
            clipBuffer = out
            clipTargetBytes = targetBytes
            clipLatch = latch
            clipCapturing = true
        }
        try {
            latch.await((targetMs + 2500).toLong(), TimeUnit.MILLISECONDS)
        } finally {
            synchronized(clipLock) {
                clipCapturing = false
                clipLatch = null
            }
        }
        val pcm = synchronized(clipLock) {
            val bytes = clipBuffer?.toByteArray() ?: ByteArray(0)
            clipBuffer = null
            bytes
        }
        if (pcm.isEmpty()) return ByteArray(0)
        return wrapPcm16AsWav(pcm, CAPTURE_SAMPLE_RATE)
    }

    private fun wrapPcm16AsWav(pcm: ByteArray, sampleRate: Int): ByteArray {
        val totalDataLen = pcm.size + 36
        val byteRate = sampleRate * 2
        val header = ByteArray(44)
        header[0] = 'R'.code.toByte(); header[1] = 'I'.code.toByte(); header[2] = 'F'.code.toByte(); header[3] = 'F'.code.toByte()
        header[4] = (totalDataLen and 0xff).toByte()
        header[5] = ((totalDataLen shr 8) and 0xff).toByte()
        header[6] = ((totalDataLen shr 16) and 0xff).toByte()
        header[7] = ((totalDataLen shr 24) and 0xff).toByte()
        header[8] = 'W'.code.toByte(); header[9] = 'A'.code.toByte(); header[10] = 'V'.code.toByte(); header[11] = 'E'.code.toByte()
        header[12] = 'f'.code.toByte(); header[13] = 'm'.code.toByte(); header[14] = 't'.code.toByte(); header[15] = ' '.code.toByte()
        header[16] = 16; header[17] = 0; header[18] = 0; header[19] = 0
        header[20] = 1; header[21] = 0 // PCM
        header[22] = 1; header[23] = 0 // Mono
        header[24] = (sampleRate and 0xff).toByte()
        header[25] = ((sampleRate shr 8) and 0xff).toByte()
        header[26] = ((sampleRate shr 16) and 0xff).toByte()
        header[27] = ((sampleRate shr 24) and 0xff).toByte()
        header[28] = (byteRate and 0xff).toByte()
        header[29] = ((byteRate shr 8) and 0xff).toByte()
        header[30] = ((byteRate shr 16) and 0xff).toByte()
        header[31] = ((byteRate shr 24) and 0xff).toByte()
        header[32] = 2; header[33] = 0 // block align
        header[34] = 16; header[35] = 0 // bits per sample
        header[36] = 'd'.code.toByte(); header[37] = 'a'.code.toByte(); header[38] = 't'.code.toByte(); header[39] = 'a'.code.toByte()
        header[40] = (pcm.size and 0xff).toByte()
        header[41] = ((pcm.size shr 8) and 0xff).toByte()
        header[42] = ((pcm.size shr 16) and 0xff).toByte()
        header[43] = ((pcm.size shr 24) and 0xff).toByte()
        return header + pcm
    }

    fun startManualTalk() {
        val snap = synchronized(stateLock) { snapshot }
        if (snap.micMuted || !snap.micActive || !snap.connected) return
        if (snap.state == HubVoiceCallState.Speaking || snap.state == HubVoiceCallState.Thinking) {
            bargeIn()
        }
        manualRecording = true
        serverListening = true
        sendJson("""{"type":"start_listening"}""")
        synchronized(preRoll) {
            while (preRoll.isNotEmpty()) {
                sendBinary(preRoll.removeFirst())
            }
        }
        updateSnapshot { it.copy(state = HubVoiceCallState.Listening, partialUserText = "", error = "") }
    }

    fun stopManualTalk(cancel: Boolean = false) {
        if (!manualRecording && !serverListening) return
        manualRecording = false
        serverListening = false
        vad.reset()
        if (cancel) {
            sendJson("""{"type":"cancel_listening"}""")
            updateSnapshot { it.copy(state = HubVoiceCallState.Idle, partialUserText = "") }
        } else {
            sendJson("""{"type":"commit_utterance"}""")
            updateSnapshot { it.copy(state = HubVoiceCallState.Transcribing) }
        }
    }

    fun bargeIn() {
        stopPlaybackNow()
        sendJson("""{"type":"barge_in"}""")
        updateSnapshot {
            it.copy(
                state = HubVoiceCallState.Idle,
                activeToolLabel = "",
                assistantLevel = 0f,
            )
        }
    }

    fun sendText(text: String) {
        val trimmed = text.trim()
        if (trimmed.isEmpty()) return
        stopPlaybackNow()
        val escaped = escapeJsonString(trimmed)
        sendJson("""{"type":"text_input","text":"$escaped"}""")
        updateSnapshot { it.copy(error = "", partialUserText = "") }
    }

    private fun configureVoiceAudioRouting() {
        val am = audioManager ?: return
        runCatching {
            previousAudioMode = am.mode
            @Suppress("DEPRECATION")
            previousSpeakerphoneOn = am.isSpeakerphoneOn
            am.mode = AudioManager.MODE_IN_COMMUNICATION
            val hasExternalOutput = hasExternalVoiceDevice(am)
            if (!hasExternalOutput) {
                @Suppress("DEPRECATION")
                am.isSpeakerphoneOn = true
            }
            audioModeConfigured = true
        }
    }

    private fun hasExternalVoiceDevice(am: AudioManager): Boolean {
        val devices = am.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
        return devices.any { dev ->
            when (dev.type) {
                AudioDeviceInfo.TYPE_WIRED_HEADSET,
                AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
                AudioDeviceInfo.TYPE_USB_HEADSET,
                AudioDeviceInfo.TYPE_BLUETOOTH_SCO,
                AudioDeviceInfo.TYPE_BLUETOOTH_A2DP,
                AudioDeviceInfo.TYPE_BLE_HEADSET -> true
                else -> false
            }
        }
    }

    private fun restoreVoiceAudioRouting() {
        if (!audioModeConfigured) return
        audioModeConfigured = false
        val am = audioManager ?: return
        runCatching {
            @Suppress("DEPRECATION")
            am.isSpeakerphoneOn = previousSpeakerphoneOn
            am.mode = previousAudioMode
        }
    }

    private fun connectNextCandidate() {
        if (disposed.get()) return
        val ep = synchronized(wsLock) {
            if (candidateIdx >= candidateList.size) {
                updateSnapshot {
                    it.copy(
                        connected = false,
                        state = HubVoiceCallState.Closed,
                        error = "无法连接到 Astmora 语音会话服务",
                    )
                }
                return
            }
            candidateList[candidateIdx++]
        }
        val currentVoice = synchronized(stateLock) { snapshot.voice }
        val localOriginId = runCatching { WorkbenchApi.deviceId(appContext) }.getOrDefault("")
        val localOriginName = runCatching {
            val mfg = Build.MANUFACTURER.orEmpty().trim().replaceFirstChar { it.uppercase() }
            val model = Build.MODEL.orEmpty().trim()
            when {
                mfg.isNotEmpty() && model.startsWith(mfg, ignoreCase = true) -> model
                mfg.isNotEmpty() && model.isNotEmpty() -> "$mfg $model"
                model.isNotEmpty() -> model
                else -> "Android"
            }
        }.getOrDefault("Android")
        val wsUrl = buildVoiceSessionWsUrl(
            baseUrl = ep.baseUrl,
            deviceToken = ep.deviceToken,
            agentId = agentId,
            sessionId = sessionId,
            voice = currentVoice,
            language = language,
            ttsFormat = "pcm",
            continuous = continuousVad,
            callId = callId,
            openingLine = openingLine,
            originDeviceId = localOriginId,
            originDeviceName = localOriginName,
            originPlatform = "android",
        )
        val req = Request.Builder().url(wsUrl).build()
        val socket = wsClient.newWebSocket(
            req,
            object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    if (disposed.get()) {
                        webSocket.close(1000, "disposed")
                        return
                    }
                    ServerEndpointStore.markSuccess(ep.baseUrl)
                    synchronized(wsLock) { activeSocket = webSocket }
                    updateSnapshot { it.copy(connected = true, error = "") }
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    if (disposed.get()) return
                    handleServerTextMessage(text)
                }

                override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                    if (disposed.get()) return
                    val meta = pendingMeta
                    pendingMeta = null
                    if (meta == null) return
                    val ttsOn = synchronized(stateLock) { snapshot.ttsEnabled }
                    if (!ttsOn || meta.turnId < activeTurnId.get()) return
                    val pcm = extractPcm16Bytes(bytes.toByteArray(), meta.mime)
                    if (pcm.isEmpty()) return
                    playbackQueue.offer(
                        PlaybackChunk(
                            gen = playbackGen.get(),
                            turnId = meta.turnId,
                            sampleRate = if (meta.sampleRate > 0) meta.sampleRate else DEFAULT_PLAYBACK_SAMPLE_RATE,
                            pcm = pcm,
                        ),
                    )
                }

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                    synchronized(wsLock) {
                        if (activeSocket === webSocket) activeSocket = null
                    }
                    if (!disposed.get()) {
                        updateSnapshot { it.copy(connected = false, state = HubVoiceCallState.Closed) }
                    }
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    val wasOpened = synchronized(wsLock) {
                        val opened = activeSocket === webSocket
                        if (opened) activeSocket = null
                        opened
                    }
                    if (disposed.get()) return
                    if (!wasOpened && candidateIdx < candidateList.size) {
                        connectNextCandidate()
                        return
                    }
                    updateSnapshot {
                        it.copy(
                            connected = false,
                            state = HubVoiceCallState.Closed,
                            error = t.message?.takeIf { m -> m.isNotBlank() } ?: "语音通道连接中断",
                        )
                    }
                }
            },
        )
        synchronized(wsLock) {
            if (activeSocket == null) activeSocket = socket
        }
    }

    private fun handleServerTextMessage(raw: String) {
        val obj = runCatching { jsonParser.parseToJsonElement(raw) as? JsonObject }.getOrNull() ?: return
        val type = obj["type"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
        val turnId = (obj["turn_id"] as? JsonPrimitive)?.longOrNull ?: activeTurnId.get()

        when (type) {
            "ready" -> {
                val asrOk = (obj["asr_configured"] as? JsonPrimitive)?.booleanOrNull ?: false
                val ttsOk = (obj["tts_configured"] as? JsonPrimitive)?.booleanOrNull ?: false
                val srvVoice = obj["voice"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                val vadMode = obj["vad_mode"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                val vpEnabled = (obj["voiceprint_enabled"] as? JsonPrimitive)?.booleanOrNull ?: true
                val originId = obj["origin_device_id"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                val originName = obj["origin_device_name"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                val targetId = obj["active_target_device_id"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                val targetName = obj["active_target_device_name"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                serverVadEnabled.set(vadMode == "silero_server")
                updateSnapshot {
                    it.copy(
                        connected = true,
                        state = HubVoiceCallState.Idle,
                        asrConfigured = asrOk,
                        ttsConfigured = ttsOk,
                        voice = srvVoice.ifBlank { it.voice },
                        voiceprintEnabled = vpEnabled,
                        originDeviceId = originId.ifBlank { it.originDeviceId },
                        originDeviceName = originName.ifBlank { it.originDeviceName },
                        activeTargetDeviceId = targetId.ifBlank { it.activeTargetDeviceId },
                        activeTargetDeviceName = targetName.ifBlank { it.activeTargetDeviceName },
                    )
                }
            }
            "config_updated" -> {
                val vpEnabled = (obj["voiceprint_enabled"] as? JsonPrimitive)?.booleanOrNull
                if (vpEnabled != null) {
                    updateSnapshot { it.copy(voiceprintEnabled = vpEnabled) }
                }
            }
            "target_device_changed" -> {
                val devId = obj["device_id"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                val devName = obj["device_name"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                updateSnapshot {
                    it.copy(
                        activeTargetDeviceId = devId.ifBlank { it.activeTargetDeviceId },
                        activeTargetDeviceName = devName.ifBlank { devId.ifBlank { it.activeTargetDeviceName } },
                    )
                }
            }
            "confirm_requested" -> {
                val cfmObj = obj["confirm"] as? JsonObject
                val cid = cfmObj?.get("confirm_id")?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                if (cfmObj != null && cid.isNotEmpty()) {
                    val req = HubVoiceConfirmRequest(
                        confirmId = cid,
                        deviceId = cfmObj["device_id"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty(),
                        category = cfmObj["category"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty(),
                        summary = cfmObj["summary"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty().ifBlank { "高危操作确认" },
                        command = cfmObj["command"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty(),
                        timeoutSecs = (cfmObj["timeout_secs"] as? JsonPrimitive)?.longOrNull ?: 30L,
                        expiresAtMs = (cfmObj["expires_at_ms"] as? JsonPrimitive)?.longOrNull
                            ?: (System.currentTimeMillis() + 30_000L),
                    )
                    updateSnapshot { cur ->
                        cur.copy(pendingConfirms = cur.pendingConfirms.filterNot { it.confirmId == cid } + req)
                    }
                }
            }
            "confirm_resolved" -> {
                val cid = obj["confirm_id"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                if (cid.isNotEmpty()) {
                    updateSnapshot { cur ->
                        cur.copy(pendingConfirms = cur.pendingConfirms.filterNot { it.confirmId == cid })
                    }
                }
            }
            "confirm_voice_blocked" -> {
                val msg = obj["message"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                    .ifBlank { "声纹未验证通过，请在屏幕上点击确认高危操作" }
                updateSnapshot { it.copy(voiceprintNotice = msg) }
            }
            "speaker_rejected" -> {
                val score = (obj["score"] as? JsonPrimitive)?.doubleOrNull ?: 0.0
                val threshold = (obj["threshold"] as? JsonPrimitive)?.doubleOrNull ?: 0.58
                serverListening = false
                manualRecording = false
                vad.reset()
                updateSnapshot {
                    it.copy(
                        partialUserText = "",
                        lastSpeakerVerified = false,
                        lastSpeakerScore = score,
                        voiceprintNotice = "已过滤非主人声音（相似度 %.2f < %.2f）".format(score, threshold),
                    )
                }
            }
            "state" -> {
                val srvState = when (obj["state"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()) {
                    "listening" -> HubVoiceCallState.Listening
                    "transcribing" -> HubVoiceCallState.Transcribing
                    "thinking" -> HubVoiceCallState.Thinking
                    "speaking" -> HubVoiceCallState.Speaking
                    "interrupted" -> HubVoiceCallState.Interrupted
                    else -> HubVoiceCallState.Idle
                }
                if (turnId > activeTurnId.get()) {
                    activeTurnId.set(turnId)
                }
                if (srvState == HubVoiceCallState.Interrupted) {
                    stopPlaybackNow()
                    updateSnapshot { it.copy(state = HubVoiceCallState.Idle, activeToolLabel = "") }
                } else if (srvState == HubVoiceCallState.Idle && (playingAudio.get() || playbackQueue.isNotEmpty())) {
                    updateSnapshot { it.copy(state = HubVoiceCallState.Speaking) }
                } else {
                    updateSnapshot {
                        it.copy(
                            state = srvState,
                            activeToolLabel = if (srvState == HubVoiceCallState.Idle || srvState == HubVoiceCallState.Listening) {
                                ""
                            } else {
                                it.activeToolLabel
                            },
                        )
                    }
                }
            }
            "asr_partial" -> {
                val text = obj["text"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                if (text.isNotEmpty()) {
                    updateSnapshot { it.copy(partialUserText = text) }
                }
            }
            "asr_final" -> {
                val text = obj["text"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
                val vpVerified = (obj["speaker_verified"] as? JsonPrimitive)?.booleanOrNull
                val vpScore = (obj["speaker_score"] as? JsonPrimitive)?.doubleOrNull
                serverListening = false
                manualRecording = false
                vad.reset()
                if (text.isNotEmpty()) {
                    activeTurnId.set(turnId)
                    updateSnapshot { cur ->
                        val next = (cur.transcript + HubVoiceTranscriptItem(
                            id = "u-$turnId-${System.currentTimeMillis()}",
                            role = "user",
                            text = text,
                            turnId = turnId,
                            speakerVerified = vpVerified,
                            speakerScore = vpScore,
                        )).takeLast(24)
                        cur.copy(
                            partialUserText = "",
                            transcript = next,
                            voiceprintNotice = "",
                            lastSpeakerVerified = vpVerified ?: cur.lastSpeakerVerified,
                            lastSpeakerScore = vpScore ?: cur.lastSpeakerScore,
                        )
                    }
                } else {
                    updateSnapshot { it.copy(partialUserText = "") }
                }
            }
            "assistant_tool" -> {
                if (turnId < activeTurnId.get()) return
                val label = obj["label"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty().ifBlank { "正在调用工具处理" }
                updateSnapshot { it.copy(activeToolLabel = label) }
            }
            "assistant_delta" -> {
                if (turnId < activeTurnId.get()) return
                val delta = obj["text"]?.jsonPrimitive?.contentOrNull.orEmpty()
                if (delta.isEmpty()) return
                updateSnapshot { cur ->
                    val list = cur.transcript.toMutableList()
                    val last = list.lastOrNull()
                    if (last != null && last.role == "assistant" && last.turnId == turnId) {
                        list[list.lastIndex] = last.copy(text = last.text + delta, streaming = true)
                    } else {
                        list.add(
                            HubVoiceTranscriptItem(
                                id = "a-$turnId",
                                role = "assistant",
                                text = delta,
                                streaming = true,
                                turnId = turnId,
                            ),
                        )
                    }
                    cur.copy(activeToolLabel = "", transcript = list.takeLast(24))
                }
            }
            "assistant_done" -> {
                if (turnId < activeTurnId.get()) return
                val full = obj["text"]?.jsonPrimitive?.contentOrNull.orEmpty()
                updateSnapshot { cur ->
                    val list = cur.transcript.toMutableList()
                    val last = list.lastOrNull()
                    if (last != null && last.role == "assistant" && last.turnId == turnId) {
                        list[list.lastIndex] = last.copy(text = full.ifBlank { last.text }, streaming = false)
                    } else if (full.isNotBlank()) {
                        list.add(
                            HubVoiceTranscriptItem(
                                id = "a-$turnId",
                                role = "assistant",
                                text = full,
                                streaming = false,
                                turnId = turnId,
                            ),
                        )
                    }
                    cur.copy(activeToolLabel = "", transcript = list.takeLast(24))
                }
                mainHandler.post { if (!disposed.get()) onTurnCompleted() }
            }
            "tts_chunk_meta" -> {
                pendingMeta = PendingAudioMeta(
                    turnId = turnId,
                    seq = (obj["seq"] as? JsonPrimitive)?.intOrNull ?: 0,
                    mime = obj["mime"]?.jsonPrimitive?.contentOrNull ?: "audio/pcm",
                    sampleRate = (obj["sample_rate"] as? JsonPrimitive)?.intOrNull ?: DEFAULT_PLAYBACK_SAMPLE_RATE,
                )
            }
            "tts_done" -> {
                serverTtsDoneTurn.set(turnId)
                if (!playingAudio.get() && playbackQueue.isEmpty()) {
                    updateSnapshot { cur ->
                        if (cur.state == HubVoiceCallState.Speaking) {
                            cur.copy(state = HubVoiceCallState.Idle, assistantLevel = 0f)
                        } else {
                            cur
                        }
                    }
                }
            }
            "error" -> {
                val msg = obj["message"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty().ifBlank { "语音会话异常" }
                updateSnapshot { it.copy(error = msg) }
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun createAndStartAudioRecord(): Pair<AudioRecord, Boolean>? {
        val minBuf = AudioRecord.getMinBufferSize(
            CAPTURE_SAMPLE_RATE,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT,
        )
        if (minBuf <= 0) return null
        val bufferSize = maxOf(minBuf * 2, CAPTURE_FRAME_BYTES * 6)
        val sources = intArrayOf(
            MediaRecorder.AudioSource.VOICE_COMMUNICATION,
            MediaRecorder.AudioSource.VOICE_RECOGNITION,
            MediaRecorder.AudioSource.MIC,
        )
        for (source in sources) {
            val rec = runCatching {
                AudioRecord(
                    source,
                    CAPTURE_SAMPLE_RATE,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT,
                    bufferSize,
                )
            }.getOrNull() ?: continue
            if (rec.state != AudioRecord.STATE_INITIALIZED) {
                runCatching { rec.release() }
                continue
            }
            var aecEnabled = false
            val session = rec.audioSessionId
            if (AcousticEchoCanceler.isAvailable()) {
                aec = runCatching {
                    AcousticEchoCanceler.create(session)?.apply {
                        enabled = true
                        aecEnabled = enabled
                    }
                }.getOrNull()
            }
            if (NoiseSuppressor.isAvailable()) {
                ns = runCatching {
                    NoiseSuppressor.create(session)?.apply { enabled = true }
                }.getOrNull()
            }
            if (AutomaticGainControl.isAvailable()) {
                agc = runCatching {
                    AutomaticGainControl.create(session)?.apply { enabled = true }
                }.getOrNull()
            }
            val started = runCatching {
                rec.startRecording()
                rec.recordingState == AudioRecord.RECORDSTATE_RECORDING
            }.getOrDefault(false)
            if (started) return rec to aecEnabled
            releaseAudioEffects()
            runCatching { rec.release() }
        }
        return null
    }

    private fun releaseAudioEffects() {
        runCatching { aec?.release() }; aec = null
        runCatching { ns?.release() }; ns = null
        runCatching { agc?.release() }; agc = null
    }

    private fun releaseAudioRecord() {
        releaseAudioEffects()
        val rec = audioRecord
        audioRecord = null
        if (rec != null) {
            runCatching {
                if (rec.recordingState == AudioRecord.RECORDSTATE_RECORDING) {
                    rec.stop()
                }
            }
            runCatching { rec.release() }
        }
    }

    private fun captureLoop() {
        val pair = createAndStartAudioRecord()
        if (pair == null) {
            updateSnapshot { it.copy(micActive = false, error = "无法启动麦克风录音，请检查权限") }
            return
        }
        val (rec, aecOn) = pair
        audioRecord = rec
        updateSnapshot { it.copy(micActive = true, aecActive = aecOn) }

        val buf = ByteArray(CAPTURE_FRAME_BYTES)
        var lastUiMeterAt = 0L
        try {
            while (!disposed.get()) {
                val read = rec.read(buf, 0, buf.size)
                if (read <= 0) {
                    if (read < 0) break
                    continue
                }
                val snap = synchronized(stateLock) { snapshot }
                if (snap.micMuted || !snap.connected) {
                    smoothUserLevel = 0f
                    continue
                }

                val rawRms = computeRawRms(buf, read)
                val visualLevel = (rawRms * 6.5f).coerceIn(0f, 1f)
                smoothUserLevel = smoothUserLevel * 0.55f + visualLevel * 0.45f
                val chunk = buf.copyOf(read)

                if (clipCapturing) {
                    var finished = false
                    synchronized(clipLock) {
                        val b = clipBuffer
                        if (clipCapturing && b != null) {
                            b.write(chunk)
                            if (b.size() >= clipTargetBytes) {
                                clipCapturing = false
                                clipLatch?.countDown()
                                finished = true
                            }
                        }
                    }
                    val nowClip = System.currentTimeMillis()
                    if (nowClip - lastUiMeterAt >= 80L || finished) {
                        lastUiMeterAt = nowClip
                        val level = smoothUserLevel
                        updateSnapshot { it.copy(userLevel = level) }
                    }
                    continue
                }

                if (!serverListening) {
                    synchronized(preRoll) {
                        preRoll.addLast(chunk)
                        while (preRoll.size > PRE_ROLL_FRAMES) {
                            preRoll.removeFirst()
                        }
                    }
                }

                if (snap.mode == HubVoiceCallMode.Manual) {
                    if (manualRecording && (serverListening || serverVadEnabled.get())) {
                        sendBinary(chunk)
                    }
                } else if (serverVadEnabled.get()) {
                    // Server-side neural Silero VAD + Smart Turn full-duplex continuous stream
                    sendBinary(chunk)
                } else {
                    val assistantBusy = playingAudio.get() || snap.state == HubVoiceCallState.Speaking
                    val allowNew = snap.state == HubVoiceCallState.Idle || snap.state == HubVoiceCallState.Listening
                    when (vad.onFrame(rawRms, assistantSpeaking = assistantBusy, allowNewUtterance = allowNew)) {
                        VoiceCallVadEngine.Action.BargeInAndListen -> {
                            stopPlaybackNow()
                            sendJson("""{"type":"barge_in"}""")
                            beginVadStreaming()
                            sendBinary(chunk)
                        }
                        VoiceCallVadEngine.Action.StartListening -> {
                            beginVadStreaming()
                            sendBinary(chunk)
                        }
                        VoiceCallVadEngine.Action.StreamFrame -> {
                            sendBinary(chunk)
                        }
                        VoiceCallVadEngine.Action.CommitUtterance -> {
                            serverListening = false
                            sendJson("""{"type":"commit_utterance"}""")
                            updateSnapshot { it.copy(state = HubVoiceCallState.Transcribing) }
                        }
                        VoiceCallVadEngine.Action.None -> Unit
                    }
                }

                val now = System.currentTimeMillis()
                if (now - lastUiMeterAt >= 80L) {
                    lastUiMeterAt = now
                    val level = smoothUserLevel
                    updateSnapshot { it.copy(userLevel = level) }
                }
            }
        } finally {
            releaseAudioRecord()
        }
    }

    private fun beginVadStreaming() {
        serverListening = true
        sendJson("""{"type":"start_listening"}""")
        synchronized(preRoll) {
            while (preRoll.isNotEmpty()) {
                sendBinary(preRoll.removeFirst())
            }
        }
        updateSnapshot { it.copy(state = HubVoiceCallState.Listening, partialUserText = "", error = "") }
    }

    private fun ensureAudioTrack(sampleRate: Int): AudioTrack? {
        synchronized(trackLock) {
            val existing = audioTrack
            if (existing != null && audioTrackSampleRate == sampleRate && existing.state == AudioTrack.STATE_INITIALIZED) {
                return existing
            }
            if (existing != null) {
                runCatching { existing.pause() }
                runCatching { existing.flush() }
                runCatching { existing.release() }
                audioTrack = null
            }
            val minBuf = AudioTrack.getMinBufferSize(
                sampleRate,
                AudioFormat.CHANNEL_OUT_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
            )
            if (minBuf <= 0) return null
            val bufferBytes = maxOf(minBuf * 2, sampleRate * 2 / 5) // >= 200ms smooth buffer
            val attrs = AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                .build()
            val format = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(sampleRate)
                .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                .build()
            val track = runCatching {
                val builder = AudioTrack.Builder()
                    .setAudioAttributes(attrs)
                    .setAudioFormat(format)
                    .setBufferSizeInBytes(bufferBytes)
                    .setTransferMode(AudioTrack.MODE_STREAM)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    builder.setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                }
                builder.build()
            }.getOrNull() ?: return null
            if (track.state != AudioTrack.STATE_INITIALIZED) {
                runCatching { track.release() }
                return null
            }
            audioTrack = track
            audioTrackSampleRate = sampleRate
            return track
        }
    }

    private fun playbackLoop() {
        while (!disposed.get()) {
            val chunk = try {
                playbackQueue.poll(250, TimeUnit.MILLISECONDS)
            } catch (_: InterruptedException) {
                break
            } ?: continue
            if (disposed.get() || chunk.gen < 0) break
            if (chunk.gen != playbackGen.get() || chunk.turnId < activeTurnId.get()) continue

            val track = ensureAudioTrack(chunk.sampleRate) ?: continue
            playingAudio.set(true)
            reportAssistantPlayback(true)
            updateSnapshot { it.copy(state = HubVoiceCallState.Speaking) }
            runCatching {
                if (track.playState != AudioTrack.PLAYSTATE_PLAYING) {
                    track.play()
                }
            }

            // Write in small 80ms slices so barge-in aborts cleanly with sub-80ms granularity & live orb metering
            val sliceBytes = maxOf(1024, (chunk.sampleRate * 2 * 80 / 1000) and 0x7FFFFFFE)
            var offset = 0
            while (offset < chunk.pcm.size && !disposed.get() && chunk.gen == playbackGen.get()) {
                val len = min(sliceBytes, chunk.pcm.size - offset)
                val slice = chunk.pcm.copyOfRange(offset, offset + len)
                val level = (computeRawRms(slice) * 5.0f).coerceIn(0.1f, 1f)
                updateSnapshot { it.copy(assistantLevel = level) }
                val written = runCatching { track.write(slice, 0, len) }.getOrDefault(-1)
                if (written <= 0) break
                offset += len
            }

            if (playbackQueue.isEmpty() || chunk.gen != playbackGen.get()) {
                if (chunk.gen == playbackGen.get() && playbackQueue.isEmpty()) {
                    // Let the 200ms hardware AudioTrack buffer drain before releasing server echo guard
                    try {
                        Thread.sleep(220)
                    } catch (_: InterruptedException) {
                        break
                    }
                }
                if (playbackQueue.isEmpty() || chunk.gen != playbackGen.get()) {
                    playingAudio.set(false)
                    reportAssistantPlayback(false)
                    updateSnapshot { cur ->
                        val finishedAll = serverTtsDoneTurn.get() >= chunk.turnId && cur.state == HubVoiceCallState.Speaking
                        cur.copy(
                            assistantLevel = 0f,
                            state = if (finishedAll) HubVoiceCallState.Idle else cur.state,
                        )
                    }
                }
            }
        }
    }

    private fun reportAssistantPlayback(speaking: Boolean) {
        if (lastReportedPlayback.getAndSet(speaking) == speaking) return
        if (serverVadEnabled.get()) {
            sendJson("""{"type":"assistant_playback","speaking":$speaking}""")
        }
    }

    private fun stopPlaybackNow() {
        playbackGen.incrementAndGet()
        pendingMeta = null
        playbackQueue.clear()
        playingAudio.set(false)
        reportAssistantPlayback(false)
        synchronized(trackLock) {
            audioTrack?.let { track ->
                runCatching {
                    if (track.playState == AudioTrack.PLAYSTATE_PLAYING) {
                        track.pause()
                    }
                    track.flush()
                }
            }
        }
    }

    private fun stopAndReleaseAudioTrack() {
        synchronized(trackLock) {
            audioTrack?.let { track ->
                runCatching { track.pause() }
                runCatching { track.flush() }
                runCatching { track.release() }
            }
            audioTrack = null
            audioTrackSampleRate = 0
        }
    }

    private fun sendJson(json: String) {
        synchronized(wsLock) {
            activeSocket?.send(json)
        }
    }

    private fun sendBinary(bytes: ByteArray) {
        synchronized(wsLock) {
            activeSocket?.send(bytes.toByteString(0, bytes.size))
        }
    }

    private fun updateSnapshot(transform: (HubVoiceCallSnapshot) -> HubVoiceCallSnapshot) {
        val next = synchronized(stateLock) {
            snapshot = transform(snapshot)
            snapshot
        }
        mainHandler.post {
            if (!disposed.get()) {
                onSnapshot(next)
            }
        }
    }

    private fun escapeJsonString(s: String): String = buildString(s.length + 8) {
        for (ch in s) {
            when (ch) {
                '\\' -> append("\\\\")
                '"' -> append("\\\"")
                '\n' -> append("\\n")
                '\r' -> append("\\r")
                '\t' -> append("\\t")
                else -> append(ch)
            }
        }
    }
}
