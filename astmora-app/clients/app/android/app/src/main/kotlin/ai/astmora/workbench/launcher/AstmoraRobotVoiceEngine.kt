package ai.astmora.workbench.launcher

import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioTrack
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.speech.tts.TextToSpeech
import android.speech.tts.UtteranceProgressListener
import ai.astmora.workbench.MeshLiveProtocol
import ai.astmora.workbench.OverlayPreferences
import ai.astmora.workbench.ServerEndpointStore
import ai.astmora.workbench.StreamingVoiceListener
import ai.astmora.workbench.StreamingVoiceSession
import ai.astmora.workbench.WorkbenchApi
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.ConnectionPool
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedReader
import java.io.InputStreamReader
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.abs
import kotlin.math.min
import kotlin.math.sin
import kotlin.math.sqrt

internal enum class RobotVoicePhase {
    Idle,
    Listening,
    Thinking,
    Speaking,
}

internal data class RobotChatTurn(
    val id: Long,
    val isUser: Boolean,
    val text: String,
    val timestampMs: Long = System.currentTimeMillis(),
    val ok: Boolean = true,
)

internal data class RobotToolTraceEntry(
    val id: Long,
    val label: String,
    val running: Boolean,
    val ok: Boolean = true,
    val timestampMs: Long = System.currentTimeMillis(),
)

internal data class RobotVoiceUiState(
    val phase: RobotVoicePhase = RobotVoicePhase.Idle,
    val micRms: Float = 0f,
    val speakingRms: Float = 0f,
    val liveTranscript: String = "",
    val streamingReply: String = "",
    val activeToolNote: String = "",
    val toolTrace: List<RobotToolTraceEntry> = emptyList(),
    val toolTraceUpdatedMs: Long = 0L,
    val activeAgentId: String = "intelligence-hub",
    val activeAgentName: String = "",
    val ttsMuted: Boolean = false,
    val turns: List<RobotChatTurn> = emptyList(),
    val lastInteractionMs: Long = 0L,
)

/**
 * Self-contained Living Robot Voice & Streaming Conversation Engine for the Negative-One Hub:
 * - Dual-channel Speech-to-Text:
 *     Channel 1 (Primary): Astmora Hub Streaming ASR (`StreamingVoiceSession` -> 16kHz PCM `/api/audio/stream`
 *       + REST `/api/audio/transcriptions` WAV fallback -> Qwen3-ASR) with real-time RMS, partial transcripts,
 *       and adaptive auto-end-of-speech VAD (works on ColorOS / HyperOS / HarmonyOS without Google Speech Services!).
 *     Channel 2 (Fallback): Android system `SpeechRecognizer` when offline or when Hub ASR is disabled.
 * - 3-tier response router:
 *     1) Zero-latency offline atomic actions & natural offline chat/status replies.
 *     2) Multi-step phone automation delegation to `OnDevicePhoneAgent` with voice feedback.
 *     3) OpenAI-compatible SSE `stream: true` chat with sentence-by-sentence early TTS jump-start.
 * - Dual-channel Speech Output:
 *     Channel 1: 24kHz streaming PCM from Astmora Hub (`/api/audio/speech`) with real-time PCM RMS lip-sync.
 *     Channel 2: Seamless fallback to Android native Chinese `TextToSpeech` when offline.
 */
internal class AstmoraRobotVoiceEngine(context: Context) {
    private val appContext = context.applicationContext
    private val mainHandler = Handler(Looper.getMainLooper())
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val jsonParser = Json { ignoreUnknownKeys = true; isLenient = true }
    private val jsonMedia = "application/json; charset=utf-8".toMediaType()
    private val streamHttp = OkHttpClient.Builder()
        .connectionPool(ConnectionPool(4, 2, TimeUnit.MINUTES))
        .connectTimeout(12, TimeUnit.SECONDS)
        .readTimeout(60, TimeUnit.SECONDS)
        .writeTimeout(15, TimeUnit.SECONDS)
        .build()

    private val _state = MutableStateFlow(RobotVoiceUiState())
    val state: StateFlow<RobotVoiceUiState> = _state.asStateFlow()

    private val disposed = AtomicBoolean(false)
    private val turnIdSeq = AtomicLong(1L)
    private val speechGen = AtomicLong(0L)
    private val speechQueue = LinkedBlockingQueue<Pair<Long, String>>()
    private val ttsReady = AtomicBoolean(false)

    @Volatile
    private var recognizer: SpeechRecognizer? = null

    @Volatile
    private var streamingSession: StreamingVoiceSession? = null

    @Volatile
    private var streamingFinalizing: Boolean = false

    private var speechDetectedInTurn: Boolean = false
    private var lastVoiceActivityAtMs: Long = 0L
    private var voiceTurnStartedAtMs: Long = 0L
    private var lastPartialForVad: String = ""

    private val vadCheckRunnable = object : Runnable {
        override fun run() {
            if (disposed.get()) return
            val session = streamingSession ?: return
            if (streamingFinalizing || _state.value.phase != RobotVoicePhase.Listening) return
            val now = SystemClock.elapsedRealtime()
            when (
                evaluateVoiceTurnTimeout(
                    speechDetected = speechDetectedInTurn,
                    hasPartialText = lastPartialForVad.isNotBlank(),
                    spokenMs = now - voiceTurnStartedAtMs,
                    silenceMs = now - lastVoiceActivityAtMs,
                )
            ) {
                VoiceTurnVadDecision.FinishAndRecognize -> {
                    finishStreamingSessionOnMain(session)
                    return
                }
                VoiceTurnVadDecision.CancelNoSpeech -> {
                    cancelStreamingSessionOnMain()
                    _state.update {
                        it.copy(
                            phase = RobotVoicePhase.Idle,
                            micRms = 0f,
                            liveTranscript = "",
                        )
                    }
                    return
                }
                VoiceTurnVadDecision.KeepListening -> {
                    mainHandler.postDelayed(this, 220L)
                }
            }
        }
    }

    @Volatile
    private var activeRequestJob: Job? = null

    @Volatile
    private var ttsPulseJob: Job? = null

    @Volatile
    private var audioTrack: AudioTrack? = null

    @Volatile
    private var audioTrackSampleRate: Int = 0

    @Volatile
    private var androidTts: TextToSpeech? = null

    @Volatile
    private var activeUtteranceLatch: CountDownLatch? = null

    private var onRecognizedUtterance: ((String) -> Unit)? = null

    private val speechWorker = Thread({
        while (!disposed.get()) {
            val item = try {
                speechQueue.take()
            } catch (_: InterruptedException) {
                break
            }
            val (gen, text) = item
            if (disposed.get() || gen != speechGen.get() || _state.value.ttsMuted) continue
            speakSentenceBlocking(gen, text)
            if (speechQueue.isEmpty() && gen == speechGen.get() && !disposed.get()) {
                _state.update { st ->
                    if (st.phase == RobotVoicePhase.Speaking) {
                        st.copy(phase = RobotVoicePhase.Idle, speakingRms = 0f)
                    } else {
                        st.copy(speakingRms = 0f)
                    }
                }
            }
        }
    }, "AstmoraRobotSpeech").apply {
        isDaemon = true
        start()
    }

    init {
        val savedAgent = OverlayPreferences.quickAskAgent(appContext)
            .takeIf { it.isNotBlank() && it != "personal-assistant" }
            ?: "intelligence-hub"
        _state.update { it.copy(activeAgentId = savedAgent) }
        initAndroidTts()
    }

    fun selectAgent(agentId: String, agentName: String) {
        val cleanId = agentId.trim().ifEmpty { "intelligence-hub" }
        OverlayPreferences.setQuickAskAgent(appContext, cleanId)
        _state.update {
            it.copy(
                activeAgentId = cleanId,
                activeAgentName = agentName.trim(),
            )
        }
    }

    private fun initAndroidTts() {
        mainHandler.post {
            if (disposed.get()) return@post
            runCatching {
                androidTts = TextToSpeech(appContext) { status ->
                    if (status == TextToSpeech.SUCCESS) {
                        val tts = androidTts ?: return@TextToSpeech
                        val res = tts.setLanguage(Locale.SIMPLIFIED_CHINESE)
                        if (res == TextToSpeech.LANG_MISSING_DATA || res == TextToSpeech.LANG_NOT_SUPPORTED) {
                            tts.setLanguage(Locale.CHINA)
                        }
                        tts.setSpeechRate(1.06f)
                        tts.setPitch(1.02f)
                        tts.setOnUtteranceProgressListener(object : UtteranceProgressListener() {
                            override fun onStart(utteranceId: String?) {
                                startSyntheticSpeakingRms()
                            }

                            override fun onDone(utteranceId: String?) {
                                stopSyntheticSpeakingRms()
                                activeUtteranceLatch?.countDown()
                            }

                            @Suppress("OVERRIDE_DEPRECATION")
                            @Deprecated("Deprecated in Java")
                            override fun onError(utteranceId: String?) {
                                stopSyntheticSpeakingRms()
                                activeUtteranceLatch?.countDown()
                            }

                            override fun onError(utteranceId: String?, errorCode: Int) {
                                stopSyntheticSpeakingRms()
                                activeUtteranceLatch?.countDown()
                            }
                        })
                        ttsReady.set(true)
                    }
                }
            }
        }
    }

    fun setMuted(muted: Boolean) {
        _state.update { it.copy(ttsMuted = muted) }
        if (muted) stopSpeaking()
    }

    fun toggleMuted() = setMuted(!_state.value.ttsMuted)

    fun clearHistory() {
        _state.update {
            it.copy(
                turns = emptyList(),
                streamingReply = "",
                liveTranscript = "",
                toolTrace = emptyList(),
                toolTraceUpdatedMs = 0L,
            )
        }
    }

    fun clearToolTrace() {
        _state.update { it.copy(toolTrace = emptyList(), toolTraceUpdatedMs = 0L) }
    }

    private fun pushToolTrace(label: String, running: Boolean, ok: Boolean = true) {
        val clean = label.trim()
        if (clean.isEmpty()) return
        val now = System.currentTimeMillis()
        _state.update { st ->
            val updated = st.toolTrace.map { entry ->
                if (entry.running && !running && entry.label == clean) {
                    entry.copy(running = false, ok = ok, timestampMs = now)
                } else {
                    entry
                }
            }
            val alreadyMatched = !running && updated != st.toolTrace
            val nextList = if (alreadyMatched) {
                updated
            } else {
                (st.toolTrace.map { if (running) it else it.copy(running = false) } +
                    RobotToolTraceEntry(
                        id = turnIdSeq.getAndIncrement(),
                        label = clean,
                        running = running,
                        ok = ok,
                        timestampMs = now,
                    )).takeLast(6)
            }
            st.copy(toolTrace = nextList, toolTraceUpdatedMs = now)
        }
    }

    private fun finishRunningToolTraces(ok: Boolean = true) {
        val now = System.currentTimeMillis()
        _state.update { st ->
            if (st.toolTrace.none { it.running }) {
                st
            } else {
                st.copy(
                    toolTrace = st.toolTrace.map {
                        if (it.running) it.copy(running = false, ok = ok, timestampMs = now) else it
                    },
                    toolTraceUpdatedMs = now,
                )
            }
        }
    }

    fun stopAll() {
        activeRequestJob?.cancel()
        activeRequestJob = null
        stopListening()
        stopSpeaking()
        _state.update {
            it.copy(
                phase = RobotVoicePhase.Idle,
                micRms = 0f,
                speakingRms = 0f,
                liveTranscript = "",
            )
        }
    }

    fun stopSpeaking() {
        speechGen.incrementAndGet()
        speechQueue.clear()
        stopSyntheticSpeakingRms()
        activeUtteranceLatch?.countDown()
        runCatching { androidTts?.stop() }
        runCatching {
            audioTrack?.let { tr ->
                if (tr.playState == AudioTrack.PLAYSTATE_PLAYING) {
                    tr.pause()
                    tr.flush()
                }
            }
        }
        _state.update { st ->
            if (st.phase == RobotVoicePhase.Speaking) {
                st.copy(phase = RobotVoicePhase.Idle, speakingRms = 0f)
            } else {
                st.copy(speakingRms = 0f)
            }
        }
    }

    fun greetOnTouch(batteryPercent: Int, isCharging: Boolean) {
        if (_state.value.phase == RobotVoicePhase.Listening || _state.value.phase == RobotVoicePhase.Thinking) return
        val hour = SimpleDateFormat("H", Locale.getDefault()).format(Date()).toIntOrNull() ?: 12
        val greetings = when {
            hour in 5..10 -> listOf("早上好，今天想先处理什么？", "我在，随时准备为你效劳。")
            hour in 11..13 -> listOf("中午好，有什么需要我帮忙的吗？", "智能中枢在线，点下方语音随时聊。")
            hour in 14..17 -> listOf("下午好，我在听呢。", "状态满格，随时听候吩咐。")
            hour in 18..22 -> listOf("晚上好，辛苦了，有什么想让我代劳的？", "我在呢，说一句就能帮你操作手机。")
            else -> listOf("夜深了，我在轻声待命。", "还没休息吗？需要我开启勿扰或护眼吗？")
        }
        val line = greetings[(System.currentTimeMillis() / 1000L % greetings.size).toInt()]
        val gen = speechGen.incrementAndGet()
        speechQueue.clear()
        _state.update {
            it.copy(
                streamingReply = line,
                lastInteractionMs = System.currentTimeMillis(),
            )
        }
        enqueueSpeech(gen, line)
    }

    fun toggleListening(onFinalText: (String) -> Unit) {
        if (_state.value.phase == RobotVoicePhase.Listening) {
            finishListeningOrStop()
            return
        }
        if (streamingFinalizing) {
            return
        }
        if (_state.value.phase == RobotVoicePhase.Speaking) {
            stopSpeaking()
        }
        startListening(onFinalText)
    }

    fun startListening(onFinalText: (String) -> Unit) {
        onRecognizedUtterance = onFinalText
        stopSpeaking()
        mainHandler.post {
            if (disposed.get()) return@post
            cancelStreamingSessionOnMain()
            destroyRecognizerOnMain()

            ServerEndpointStore.init(appContext)
            val hasHubServer = ServerEndpointStore.candidateEndpoints(appContext)
                .any { it.baseUrl.isNotBlank() } ||
                ServerEndpointStore.activeBaseUrl(appContext).isNotBlank()
            val hasSystemSpeech = SpeechRecognizer.isRecognitionAvailable(appContext)

            when (selectVoiceSttBackend(hasHubServer = hasHubServer, hasSystemSpeech = hasSystemSpeech)) {
                VoiceSttBackend.HubStreamingAsr -> startHubStreamingListeningOnMain()
                VoiceSttBackend.SystemSpeechRecognizer -> startSystemSpeechListeningOnMain()
                VoiceSttBackend.Unavailable -> {
                    val msg = "尚未连接 Astmora 主机且本机未安装系统语音识别服务，请点左上角连接主机启用云端/本机语音识别，或点击左下角键盘文字交流。"
                    appendTurn(isUser = false, text = msg, ok = false)
                    speakStandalone(msg)
                }
            }
        }
    }

    private fun startHubStreamingListeningOnMain() {
        val now = SystemClock.elapsedRealtime()
        speechDetectedInTurn = false
        lastPartialForVad = ""
        voiceTurnStartedAtMs = now
        lastVoiceActivityAtMs = now
        streamingFinalizing = false

        _state.update {
            it.copy(
                phase = RobotVoicePhase.Listening,
                liveTranscript = "正在聆听…",
                micRms = 0.12f,
                lastInteractionMs = System.currentTimeMillis(),
            )
        }
        mainHandler.removeCallbacks(vadCheckRunnable)
        mainHandler.postDelayed(vadCheckRunnable, 400L)

        var sessionRef: StreamingVoiceSession? = null
        val session = StreamingVoiceSession.start(
            context = appContext,
            language = "zh",
            prompt = "",
            listener = object : StreamingVoiceListener {
                private fun isCurrent(): Boolean =
                    !disposed.get() && (sessionRef == null || streamingSession === sessionRef)

                override fun onReady() {
                    if (!isCurrent()) return
                    lastVoiceActivityAtMs = SystemClock.elapsedRealtime()
                    _state.update {
                        it.copy(
                            phase = RobotVoicePhase.Listening,
                            liveTranscript = it.liveTranscript.ifBlank { "正在聆听…" },
                            micRms = it.micRms.coerceAtLeast(0.12f),
                            lastInteractionMs = System.currentTimeMillis(),
                        )
                    }
                }

                override fun onRms(level: Float) {
                    if (!isCurrent() || streamingFinalizing) return
                    val clamped = level.coerceIn(0.06f, 1f)
                    if (clamped >= 0.16f) {
                        speechDetectedInTurn = true
                        lastVoiceActivityAtMs = SystemClock.elapsedRealtime()
                    }
                    _state.update { it.copy(micRms = clamped) }
                }

                override fun onPartial(text: String) {
                    if (!isCurrent() || streamingFinalizing) return
                    val clean = text.trim()
                    if (clean.isNotEmpty()) {
                        if (clean != lastPartialForVad) {
                            lastPartialForVad = clean
                            speechDetectedInTurn = true
                            lastVoiceActivityAtMs = SystemClock.elapsedRealtime()
                        }
                        _state.update { it.copy(liveTranscript = clean) }
                    }
                }

                override fun onFinalizing() {
                    if (!isCurrent()) return
                    streamingFinalizing = true
                    mainHandler.removeCallbacks(vadCheckRunnable)
                    _state.update {
                        it.copy(
                            micRms = 0f,
                            liveTranscript = lastPartialForVad.ifBlank { "正在识别语音…" },
                        )
                    }
                }

                override fun onFinal(text: String) {
                    if (!isCurrent()) return
                    streamingSession = null
                    streamingFinalizing = false
                    mainHandler.removeCallbacks(vadCheckRunnable)
                    val spoken = text.trim().ifBlank { lastPartialForVad.trim() }
                    _state.update {
                        it.copy(
                            phase = RobotVoicePhase.Idle,
                            micRms = 0f,
                            liveTranscript = "",
                        )
                    }
                    if (spoken.isNotBlank()) {
                        onRecognizedUtterance?.invoke(spoken)
                    }
                }

                override fun onUnavailable(reason: String) {
                    if (!isCurrent()) return
                    streamingSession = null
                    streamingFinalizing = false
                    mainHandler.removeCallbacks(vadCheckRunnable)
                    if (SpeechRecognizer.isRecognitionAvailable(appContext)) {
                        startSystemSpeechListeningOnMain()
                    } else {
                        _state.update {
                            it.copy(
                                phase = RobotVoicePhase.Idle,
                                micRms = 0f,
                                liveTranscript = "",
                            )
                        }
                        val cleanReason = reason.trim().ifBlank { "主机尚未启用语音识别 (ASR)" }
                        val msg = "$cleanReason，且手机未安装系统语音识别服务；请在主机开启 ASR 或点击左下角键盘文字交流。"
                        appendTurn(isUser = false, text = msg, ok = false)
                        speakStandalone(msg)
                    }
                }

                override fun onError(message: String) {
                    if (!isCurrent()) return
                    streamingSession = null
                    streamingFinalizing = false
                    mainHandler.removeCallbacks(vadCheckRunnable)
                    val prevPartial = lastPartialForVad.trim()
                    if (prevPartial.isNotBlank()) {
                        _state.update {
                            it.copy(
                                phase = RobotVoicePhase.Idle,
                                micRms = 0f,
                                liveTranscript = "",
                            )
                        }
                        onRecognizedUtterance?.invoke(prevPartial)
                        return
                    }
                    // If Hub streaming failed before any speech was recognized and system speech exists, try system speech cleanly
                    val isShortSpeech = message.contains("太短") || message.contains("未识别")
                    if (!isShortSpeech && SpeechRecognizer.isRecognitionAvailable(appContext)) {
                        startSystemSpeechListeningOnMain()
                        return
                    }
                    _state.update {
                        it.copy(
                            phase = RobotVoicePhase.Idle,
                            micRms = 0f,
                            liveTranscript = "",
                        )
                    }
                    val hint = message.trim().ifBlank { "语音识别连接失败，请检查与 Astmora 主机的连接" }
                    appendTurn(isUser = false, text = hint, ok = false)
                }
            },
        )
        sessionRef = session
        streamingSession = session
    }

    private fun startSystemSpeechListeningOnMain() {
        if (!SpeechRecognizer.isRecognitionAvailable(appContext)) {
            val msg = "当前系统未安装语音识别服务，请连接 Astmora 主机或点击左下角键盘文字交流。"
            appendTurn(isUser = false, text = msg, ok = false)
            speakStandalone(msg)
            return
        }
        destroyRecognizerOnMain()
        val sr = runCatching { SpeechRecognizer.createSpeechRecognizer(appContext) }.getOrNull()
        if (sr == null) {
            appendTurn(isUser = false, text = "无法初始化语音识别，请改用键盘输入。", ok = false)
            return
        }
        recognizer = sr
        sr.setRecognitionListener(object : RecognitionListener {
            override fun onReadyForSpeech(params: Bundle?) {
                _state.update {
                    it.copy(
                        phase = RobotVoicePhase.Listening,
                        liveTranscript = "正在聆听…",
                        micRms = 0.14f,
                        lastInteractionMs = System.currentTimeMillis(),
                    )
                }
            }

            override fun onBeginningOfSpeech() = Unit

            override fun onRmsChanged(rmsdB: Float) {
                val norm = ((rmsdB + 2f) / 11f).coerceIn(0.06f, 1f)
                _state.update { it.copy(micRms = norm) }
            }

            override fun onBufferReceived(buffer: ByteArray?) = Unit

            override fun onEndOfSpeech() {
                _state.update { it.copy(micRms = 0f) }
            }

            override fun onError(error: Int) {
                destroyRecognizerOnMain()
                val prevPartial = _state.value.liveTranscript
                    .takeIf { it.isNotBlank() && it != "正在聆听…" }
                    .orEmpty()
                _state.update {
                    it.copy(
                        phase = RobotVoicePhase.Idle,
                        micRms = 0f,
                        liveTranscript = "",
                    )
                }
                if (prevPartial.isNotBlank()) {
                    onRecognizedUtterance?.invoke(prevPartial)
                }
            }

            override fun onResults(results: Bundle?) {
                val best = results
                    ?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)
                    ?.firstOrNull()
                    ?.trim()
                    .orEmpty()
                destroyRecognizerOnMain()
                _state.update {
                    it.copy(
                        phase = RobotVoicePhase.Idle,
                        micRms = 0f,
                        liveTranscript = "",
                    )
                }
                if (best.isNotBlank()) {
                    onRecognizedUtterance?.invoke(best)
                }
            }

            override fun onPartialResults(partialResults: Bundle?) {
                val partial = partialResults
                    ?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)
                    ?.firstOrNull()
                    ?.trim()
                    .orEmpty()
                if (partial.isNotBlank()) {
                    _state.update { it.copy(liveTranscript = partial) }
                }
            }

            override fun onEvent(eventType: Int, params: Bundle?) = Unit
        })

        val intent = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
            putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
            putExtra(RecognizerIntent.EXTRA_LANGUAGE, "zh-CN")
            putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
            putExtra(RecognizerIntent.EXTRA_MAX_RESULTS, 1)
        }
        _state.update {
            it.copy(
                phase = RobotVoicePhase.Listening,
                liveTranscript = "正在聆听…",
                micRms = 0.1f,
                lastInteractionMs = System.currentTimeMillis(),
            )
        }
        runCatching { sr.startListening(intent) }.onFailure {
            destroyRecognizerOnMain()
            _state.update { st -> st.copy(phase = RobotVoicePhase.Idle, micRms = 0f, liveTranscript = "") }
        }
    }

    private fun finishListeningOrStop() {
        mainHandler.post {
            val stream = streamingSession
            if (stream != null) {
                finishStreamingSessionOnMain(stream)
                return@post
            }
            val sr = recognizer
            if (sr != null) {
                runCatching { sr.stopListening() }
                return@post
            }
            _state.update { st ->
                if (st.phase == RobotVoicePhase.Listening) {
                    st.copy(phase = RobotVoicePhase.Idle, micRms = 0f, liveTranscript = "")
                } else {
                    st.copy(micRms = 0f)
                }
            }
        }
    }

    private fun finishStreamingSessionOnMain(session: StreamingVoiceSession) {
        if (streamingFinalizing) return
        streamingFinalizing = true
        mainHandler.removeCallbacks(vadCheckRunnable)
        _state.update {
            it.copy(
                micRms = 0f,
                liveTranscript = lastPartialForVad.ifBlank { "正在识别语音…" },
            )
        }
        session.finish()
    }

    private fun cancelStreamingSessionOnMain() {
        mainHandler.removeCallbacks(vadCheckRunnable)
        streamingFinalizing = false
        val session = streamingSession
        streamingSession = null
        session?.cancel()
    }

    fun stopListening() {
        mainHandler.post {
            cancelStreamingSessionOnMain()
            runCatching { recognizer?.stopListening() }
            destroyRecognizerOnMain()
            _state.update { st ->
                if (st.phase == RobotVoicePhase.Listening) {
                    st.copy(phase = RobotVoicePhase.Idle, micRms = 0f, liveTranscript = "")
                } else {
                    st.copy(micRms = 0f)
                }
            }
        }
    }

    private fun destroyRecognizerOnMain() {
        val sr = recognizer
        recognizer = null
        if (sr != null) {
            runCatching { sr.cancel() }
            runCatching { sr.destroy() }
        }
    }

    /**
     * Core conversational + action dispatch entry point for the Living Robot Hub.
     */
    fun submitUserInput(
        rawText: String,
        installedApps: List<LauncherAppEntry>,
        batteryPercent: Int,
        isCharging: Boolean,
        hasRemoteServerConnected: Boolean,
        onDelegateToRemoteServer: (String) -> Unit,
    ) {
        val text = rawText.trim()
        if (text.isEmpty()) return

        activeRequestJob?.cancel()
        stopSpeaking()
        AstmoraDutyPrefs.recordDialogueTurn(appContext)
        appendTurn(isUser = true, text = text, ok = true)
        _state.update {
            it.copy(
                liveTranscript = "",
                streamingReply = "",
                lastInteractionMs = System.currentTimeMillis(),
            )
        }

        // 1. Emergency stop
        if (text == "急停" || text == "停止" || text == "别动" || text == "停下") {
            OnDevicePhoneAgent.stop(appContext, "已停止执行")
            val curAgent = _state.value.activeAgentId
            scope.launch { WorkbenchApi.stop(curAgent, "main") }
            val reply = "好的，已经全部停下来了。"
            commitReply(reply, ok = true, speak = true)
            return
        }

        // 2. Instant zero-latency offline local atomic command
        val localAction = LauncherLocalCommandRouter.parseLocalAction(text, installedApps)
        if (localAction != null) {
            _state.update { it.copy(phase = RobotVoicePhase.Thinking, activeToolNote = "本机直达：$text") }
            pushToolTrace("本机快路径：$text", running = true)
            activeRequestJob = scope.launch {
                val outcome = LauncherLocalCommandRouter.execute(appContext, localAction)
                finishRunningToolTraces(ok = outcome.ok)
                _state.update { it.copy(activeToolNote = "") }
                commitReply(outcome.message, ok = outcome.ok, speak = true)
            }
            return
        }

        val llmCfg = OnDeviceLlmStore.read(appContext)
        ServerEndpointStore.init(appContext)
        val hasAstmoraServer = ServerEndpointStore.activeBaseUrl(appContext).isNotBlank()

        // 3. Multi-step phone automation goal when On-Device LLM is configured
        if (llmCfg.configured && isPhoneControlGoal(text)) {
            val ack = "收到，我来帮你操作手机。"
            commitReply(ack, ok = true, speak = true)
            OnDevicePhoneAgent.startGoal(appContext, text, installedApps)
            return
        }

        // 4. Connected Astmora Hub Agent — real SSE streaming chat with real Agents, Plugins, Tools & Memory!
        if (hasAstmoraServer) {
            streamAstmoraAgentChat(_state.value.activeAgentId, text)
            return
        }

        // 5. Instant offline natural chat / device telemetry replies when no server is configured
        val offlineChat = resolveOfflineChatReply(
            input = text,
            nowMs = System.currentTimeMillis(),
            batteryPercent = batteryPercent,
            isCharging = isCharging,
        )
        if (offlineChat != null) {
            commitReply(offlineChat, ok = true, speak = true)
            return
        }

        // 6. Standalone On-Device SSE Streaming LLM
        if (llmCfg.configured) {
            streamConversationalLlm(llmCfg, text)
            return
        }

        // 7. Connected WS fallback
        if (hasRemoteServerConnected) {
            _state.update { it.copy(phase = RobotVoicePhase.Thinking, streamingReply = "正在思考…") }
            onDelegateToRemoteServer(text)
            return
        }

        // 8. Polite offline guidance
        val guide = "当前未连接 Astmora 主机且未配置本机模型。点左上角连接主机或右上角配置模型后，就能调用完整智能体和工具能力。"
        commitReply(guide, ok = false, speak = true)
    }

    private fun streamAstmoraAgentChat(agentId: String, userText: String) {
        val gen = speechGen.incrementAndGet()
        speechQueue.clear()
        _state.update {
            it.copy(
                phase = RobotVoicePhase.Thinking,
                streamingReply = "",
                activeToolNote = "",
                lastInteractionMs = System.currentTimeMillis(),
            )
        }

        activeRequestJob = scope.launch {
            val fullText = StringBuilder()
            val pendingSpeech = StringBuilder()
            var streamFailedMsg = ""
            var targetAgent = agentId
            var result = WorkbenchApi.chat(
                agent = targetAgent,
                session = "main",
                message = userText,
                context = appContext,
            ) { ev ->
                if (!isActive) return@chat
                when (ev.event) {
                    "answer_delta" -> {
                        val delta = ev.text
                        if (delta.isNotEmpty()) {
                            fullText.append(delta)
                            pendingSpeech.append(delta)
                            val snap = fullText.toString()
                            _state.update { st ->
                                st.copy(
                                    streamingReply = snap,
                                    activeToolNote = "",
                                    lastInteractionMs = System.currentTimeMillis(),
                                )
                            }
                            for (sentence in extractCompleteSentences(pendingSpeech)) {
                                enqueueSpeech(gen, sentence)
                            }
                        }
                    }
                    "tools_started" -> {
                        val toolName = ev.calls.firstOrNull()?.detail?.ifBlank {
                            ev.calls.firstOrNull()?.name.orEmpty()
                        }.orEmpty()
                        if (toolName.isNotBlank()) {
                            _state.update { it.copy(activeToolNote = "正在调用：$toolName") }
                            pushToolTrace(toolName, running = true)
                        }
                    }
                    "tool_finished" -> {
                        finishRunningToolTraces(ok = true)
                        _state.update { it.copy(activeToolNote = "") }
                    }
                    "finished" -> {
                        if (fullText.isEmpty() && ev.content.isNotBlank()) {
                            fullText.append(ev.content)
                            pendingSpeech.append(ev.content)
                            _state.update { it.copy(streamingReply = ev.content) }
                        }
                    }
                    "error" -> {
                        streamFailedMsg = ev.message.ifBlank { "智能体执行出错" }
                    }
                }
            }

            // If a previously selected custom agent ID no longer exists (HTTP 404), auto-recover to canonical intelligence-hub
            if (result.isFailure && fullText.isEmpty() && streamFailedMsg.isBlank() && targetAgent != "intelligence-hub") {
                targetAgent = "intelligence-hub"
                selectAgent("intelligence-hub", "智能中枢")
                result = WorkbenchApi.chat(
                    agent = targetAgent,
                    session = "main",
                    message = userText,
                    context = appContext,
                ) { ev ->
                    if (!isActive) return@chat
                    when (ev.event) {
                        "answer_delta" -> {
                            val delta = ev.text
                            if (delta.isNotEmpty()) {
                                fullText.append(delta)
                                pendingSpeech.append(delta)
                                val snap = fullText.toString()
                                _state.update { st ->
                                    st.copy(
                                        streamingReply = snap,
                                        activeToolNote = "",
                                        lastInteractionMs = System.currentTimeMillis(),
                                    )
                                }
                                for (sentence in extractCompleteSentences(pendingSpeech)) {
                                    enqueueSpeech(gen, sentence)
                                }
                            }
                        }
                        "tools_started" -> {
                            val toolName = ev.calls.firstOrNull()?.detail?.ifBlank {
                                ev.calls.firstOrNull()?.name.orEmpty()
                            }.orEmpty()
                            if (toolName.isNotBlank()) {
                                _state.update { it.copy(activeToolNote = "正在调用：$toolName") }
                                pushToolTrace(toolName, running = true)
                            }
                        }
                        "tool_finished" -> {
                            finishRunningToolTraces(ok = true)
                            _state.update { it.copy(activeToolNote = "") }
                        }
                        "finished" -> {
                            if (fullText.isEmpty() && ev.content.isNotBlank()) {
                                fullText.append(ev.content)
                                pendingSpeech.append(ev.content)
                                _state.update { it.copy(streamingReply = ev.content) }
                            }
                        }
                        "error" -> {
                            streamFailedMsg = ev.message.ifBlank { "智能体执行出错" }
                        }
                    }
                }
            }

            finishRunningToolTraces(ok = streamFailedMsg.isBlank() && result.isSuccess)
            _state.update { it.copy(activeToolNote = "") }
            if (streamFailedMsg.isNotBlank()) {
                commitReply(streamFailedMsg, ok = false, speak = true)
                return@launch
            }
            if (result.isFailure && fullText.isEmpty()) {
                // Graceful fallback to offline chat or local LLM when server is temporarily unreachable
                val errHint = result.exceptionOrNull()?.message?.take(48) ?: "无法连接主机"
                val offline = resolveOfflineChatReply(userText, System.currentTimeMillis(), -1, false)
                if (offline != null) {
                    commitReply(offline, ok = true, speak = true)
                } else {
                    val llmCfg = OnDeviceLlmStore.read(appContext)
                    if (llmCfg.configured) {
                        streamConversationalLlm(llmCfg, userText)
                    } else {
                        commitReply("暂时连不上 Astmora 主机（$errHint）", ok = false, speak = true)
                    }
                }
                return@launch
            }

            val tail = pendingSpeech.toString().trim()
            if (tail.isNotEmpty()) {
                enqueueSpeech(gen, tail)
            }
            val finalReply = fullText.toString().trim()
            if (finalReply.isNotEmpty()) {
                appendTurn(isUser = false, text = finalReply, ok = true)
                _state.update { st ->
                    st.copy(
                        streamingReply = finalReply,
                        phase = if (st.ttsMuted || (speechQueue.isEmpty() && st.phase == RobotVoicePhase.Thinking)) {
                            RobotVoicePhase.Idle
                        } else {
                            st.phase
                        },
                        lastInteractionMs = System.currentTimeMillis(),
                    )
                }
            } else {
                _state.update { it.copy(phase = RobotVoicePhase.Idle) }
            }
        }
    }

    fun onExternalReplyReceived(reply: String, ok: Boolean) {
        val clean = reply.trim()
        if (clean.isEmpty()) return
        commitReply(clean, ok = ok, speak = true)
    }

    private fun streamConversationalLlm(cfg: OnDeviceLlmConfig, userText: String) {
        val gen = speechGen.incrementAndGet()
        speechQueue.clear()
        _state.update {
            it.copy(
                phase = RobotVoicePhase.Thinking,
                streamingReply = "",
                lastInteractionMs = System.currentTimeMillis(),
            )
        }

        activeRequestJob = scope.launch {
            val fullText = StringBuilder()
            val pendingSpeech = StringBuilder()
            try {
                val base = cfg.baseUrl.trim().trimEnd('/')
                val endpoint = if (base.endsWith("/chat/completions")) base else "$base/chat/completions"

                val messages = JSONArray().put(
                    JSONObject()
                        .put("role", "system")
                        .put(
                            "content",
                            "你是 Astmora 智能中枢机器人，住在用户手机负一屏里。风格简洁、克制、温暖、有未来科技感，适合语音朗读。回答尽量精炼自然（通常 1～3 句话），不要使用繁琐的 Markdown 符号。",
                        ),
                )
                // Include last 6 turns of short context for coherent multi-turn conversation
                _state.value.turns.takeLast(6).forEach { turn ->
                    messages.put(
                        JSONObject()
                            .put("role", if (turn.isUser) "user" else "assistant")
                            .put("content", turn.text.take(360)),
                    )
                }

                val payload = JSONObject()
                    .put("model", cfg.model.trim())
                    .put("stream", true)
                    .put("temperature", 0.65)
                    .put("max_tokens", 360)
                    .put("messages", messages)

                val req = Request.Builder()
                    .url(endpoint)
                    .header("Authorization", "Bearer ${cfg.apiKey.trim()}")
                    .header("Accept", "text/event-stream")
                    .post(payload.toString().toRequestBody(jsonMedia))
                    .build()

                streamHttp.newCall(req).execute().use { resp ->
                    if (!resp.isSuccessful) {
                        val err = "模型请求失败（HTTP ${resp.code}），请检查右上角模型配置。"
                        commitReply(err, ok = false, speak = true)
                        return@launch
                    }
                    val body = resp.body ?: run {
                        commitReply("模型返回空响应。", ok = false, speak = true)
                        return@launch
                    }
                    BufferedReader(InputStreamReader(body.byteStream(), Charsets.UTF_8)).use { reader ->
                        while (isActive) {
                            val line = reader.readLine() ?: break
                            val trimmed = line.trim()
                            if (!trimmed.startsWith("data:")) continue
                            val data = trimmed.removePrefix("data:").trim()
                            if (data == "[DONE]") break
                            val delta = extractSseDelta(data)
                            if (delta.isNotEmpty()) {
                                fullText.append(delta)
                                pendingSpeech.append(delta)
                                val snapshot = fullText.toString()
                                _state.update { st ->
                                    st.copy(
                                        streamingReply = snapshot,
                                        lastInteractionMs = System.currentTimeMillis(),
                                    )
                                }
                                // Early sentence-level TTS jump-start!
                                val readySentences = extractCompleteSentences(pendingSpeech)
                                for (sentence in readySentences) {
                                    enqueueSpeech(gen, sentence)
                                }
                            }
                        }
                    }
                }

                val tail = pendingSpeech.toString().trim()
                if (tail.isNotEmpty()) {
                    enqueueSpeech(gen, tail)
                }
                val finalAnswer = fullText.toString().trim()
                if (finalAnswer.isNotEmpty()) {
                    appendTurn(isUser = false, text = finalAnswer, ok = true)
                    _state.update { st ->
                        st.copy(
                            streamingReply = finalAnswer,
                            phase = if (st.ttsMuted || speechQueue.isEmpty() && st.phase == RobotVoicePhase.Thinking) {
                                RobotVoicePhase.Idle
                            } else {
                                st.phase
                            },
                            lastInteractionMs = System.currentTimeMillis(),
                        )
                    }
                } else {
                    commitReply("我暂时没想出合适的回答，可以换个说法再问我。", ok = false, speak = true)
                }
            } catch (t: Throwable) {
                if (isActive) {
                    val msg = "连接模型失败：${t.message?.take(60) ?: "请检查网络或配置"}"
                    commitReply(msg, ok = false, speak = true)
                }
            }
        }
    }

    private fun extractSseDelta(jsonLine: String): String {
        return runCatching {
            val root = jsonParser.parseToJsonElement(jsonLine).jsonObject
            val choice = root["choices"]?.jsonArray?.firstOrNull()?.jsonObject ?: return ""
            val delta = choice["delta"]?.jsonObject ?: choice["message"]?.jsonObject ?: return ""
            delta["content"]?.jsonPrimitive?.contentOrNull.orEmpty()
        }.getOrDefault("")
    }

    private fun commitReply(reply: String, ok: Boolean, speak: Boolean) {
        val clean = reply.trim()
        if (clean.isEmpty()) return
        appendTurn(isUser = false, text = clean, ok = ok)
        _state.update {
            it.copy(
                streamingReply = clean,
                phase = if (!speak || it.ttsMuted) RobotVoicePhase.Idle else it.phase,
                lastInteractionMs = System.currentTimeMillis(),
            )
        }
        if (speak) {
            speakStandalone(clean)
        }
    }

    fun speakStandalone(text: String) {
        if (_state.value.ttsMuted) return
        val gen = speechGen.incrementAndGet()
        speechQueue.clear()
        enqueueSpeech(gen, text)
    }

    private fun enqueueSpeech(gen: Long, rawSentence: String) {
        if (_state.value.ttsMuted || disposed.get()) return
        val clean = MeshLiveProtocol.prepareTtsText(rawSentence).trim()
        if (clean.isEmpty()) return
        speechQueue.offer(gen to clean)
    }

    private fun speakSentenceBlocking(gen: Long, text: String) {
        if (disposed.get() || gen != speechGen.get() || _state.value.ttsMuted) return
        // Channel 1: Try high-fidelity 24kHz PCM streaming from Astmora Hub if configured
        if (tryPlayHubPcmBlocking(gen, text)) return
        if (disposed.get() || gen != speechGen.get() || _state.value.ttsMuted) return
        // Channel 2: Seamless zero-latency Android native Chinese TTS fallback
        playAndroidTtsBlocking(gen, text)
    }

    private fun tryPlayHubPcmBlocking(gen: Long, clean: String): Boolean {
        ServerEndpointStore.init(appContext)
        val activeBase = ServerEndpointStore.activeBaseUrl(appContext).trim()
        if (activeBase.isEmpty()) return false
        val candidates = MeshLiveProtocol.resolveOrderedHubUrls(
            activeBase,
            ServerEndpointStore.candidateEndpoints(appContext).map { it.baseUrl },
            "",
        )
        if (candidates.isEmpty()) return false

        val payload = JSONObject()
            .put("input", clean)
            .put("response_format", "pcm")
            .put("language", "zh")
            .put("stream", true)
            .toString()

        for (base in candidates.take(2)) {
            if (disposed.get() || gen != speechGen.get()) return true
            val token = ServerEndpointStore.tokenForUrl(base)
            val reqBuilder = Request.Builder()
                .url("${base.trimEnd('/')}/api/audio/speech")
                .post(payload.toRequestBody(jsonMedia))
            if (token.isNotBlank()) {
                reqBuilder.header("Authorization", "Bearer $token")
            }
            val played = runCatching {
                WorkbenchApi.httpClient.newCall(reqBuilder.build()).execute().use { resp ->
                    if (!resp.isSuccessful) return@use false
                    val rate = resp.header("x-audio-sample-rate")?.trim()?.toIntOrNull() ?: 24_000
                    val stream = resp.body?.byteStream() ?: return@use false
                    val track = ensureAudioTrack(rate) ?: return@use false
                    if (gen != speechGen.get() || disposed.get()) return@use true

                    _state.update { it.copy(phase = RobotVoicePhase.Speaking) }
                    if (track.playState != AudioTrack.PLAYSTATE_PLAYING) {
                        runCatching { track.play() }
                    }
                    val buf = ByteArray(4096)
                    var pendingOdd: Byte? = null
                    while (!disposed.get() && gen == speechGen.get() && !_state.value.ttsMuted) {
                        val read = stream.read(buf)
                        if (read <= 0) break
                        var total = read + if (pendingOdd != null) 1 else 0
                        val pcm = ByteArray(total)
                        var off = 0
                        pendingOdd?.let { b ->
                            pcm[0] = b
                            off = 1
                            pendingOdd = null
                        }
                        System.arraycopy(buf, 0, pcm, off, read)
                        if ((total and 1) == 1) {
                            pendingOdd = pcm[total - 1]
                            total -= 1
                        }
                        if (total > 0 && gen == speechGen.get()) {
                            // Real-time PCM lip-sync envelope for the Obsidian Visor!
                            val rms = computePcm16Rms(pcm, total)
                            _state.update { it.copy(phase = RobotVoicePhase.Speaking, speakingRms = rms) }
                            var pos = 0
                            while (pos < total && gen == speechGen.get() && !disposed.get()) {
                                val chunk = min(3840, total - pos)
                                val written = runCatching { track.write(pcm, pos, chunk) }.getOrDefault(-1)
                                if (written <= 0) break
                                pos += written
                            }
                        }
                    }
                    true
                }
            }.getOrDefault(false)
            if (played) return true
        }
        return false
    }

    private fun playAndroidTtsBlocking(gen: Long, text: String) {
        val tts = androidTts ?: return
        if (!ttsReady.get()) {
            // Brief wait if engine is still warming up on cold launch
            repeat(12) {
                if (ttsReady.get() || gen != speechGen.get()) return@repeat
                Thread.sleep(80L)
            }
        }
        if (!ttsReady.get() || gen != speechGen.get() || disposed.get()) return

        val latch = CountDownLatch(1)
        activeUtteranceLatch = latch
        _state.update { it.copy(phase = RobotVoicePhase.Speaking) }
        val uttId = "astmora_${gen}_${System.nanoTime()}"
        val params = Bundle().apply {
            putInt(TextToSpeech.Engine.KEY_PARAM_STREAM, AudioManager.STREAM_MUSIC)
        }
        val queued = runCatching {
            tts.speak(text, TextToSpeech.QUEUE_FLUSH, params, uttId) == TextToSpeech.SUCCESS
        }.getOrDefault(false)
        if (!queued) {
            stopSyntheticSpeakingRms()
            return
        }
        runCatching { latch.await(22, TimeUnit.SECONDS) }
        stopSyntheticSpeakingRms()
    }

    private fun startSyntheticSpeakingRms() {
        ttsPulseJob?.cancel()
        ttsPulseJob = scope.launch {
            var tick = 0f
            while (isActive && _state.value.phase == RobotVoicePhase.Speaking) {
                val wave = (0.34f + 0.42f * abs(sin(tick.toDouble())).toFloat() +
                    0.20f * abs(sin((tick * 2.3f + 0.7f).toDouble())).toFloat()).coerceIn(0.18f, 0.96f)
                _state.update { it.copy(speakingRms = wave) }
                tick += 0.42f
                delay(55L)
            }
        }
    }

    private fun stopSyntheticSpeakingRms() {
        ttsPulseJob?.cancel()
        ttsPulseJob = null
        _state.update { it.copy(speakingRms = 0f) }
    }

    private fun ensureAudioTrack(sampleRate: Int): AudioTrack? {
        val existing = audioTrack
        if (existing != null && audioTrackSampleRate == sampleRate && existing.state == AudioTrack.STATE_INITIALIZED) {
            return existing
        }
        runCatching { existing?.release() }
        val minBuf = AudioTrack.getMinBufferSize(
            sampleRate,
            AudioFormat.CHANNEL_OUT_MONO,
            AudioFormat.ENCODING_PCM_16BIT,
        ).coerceAtLeast(4096)
        val created = runCatching {
            AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_ASSISTANT)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                        .build(),
                )
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(sampleRate)
                        .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                        .build(),
                )
                .setBufferSizeInBytes(minBuf * 2)
                .setTransferMode(AudioTrack.MODE_STREAM)
                .build()
        }.getOrNull()
        audioTrack = created
        audioTrackSampleRate = sampleRate
        return created
    }

    private fun appendTurn(isUser: Boolean, text: String, ok: Boolean) {
        val turn = RobotChatTurn(
            id = turnIdSeq.getAndIncrement(),
            isUser = isUser,
            text = text,
            ok = ok,
        )
        _state.update { st -> st.copy(turns = (st.turns + turn).takeLast(40)) }
    }

    fun close() {
        if (!disposed.compareAndSet(false, true)) return
        stopAll()
        speechWorker.interrupt()
        runCatching { audioTrack?.release() }
        audioTrack = null
        mainHandler.post {
            destroyRecognizerOnMain()
            runCatching { androidTts?.shutdown() }
            androidTts = null
        }
    }

    companion object {
        internal enum class VoiceSttBackend {
            HubStreamingAsr,
            SystemSpeechRecognizer,
            Unavailable,
        }

        internal enum class VoiceTurnVadDecision {
            KeepListening,
            FinishAndRecognize,
            CancelNoSpeech,
        }

        internal fun selectVoiceSttBackend(
            hasHubServer: Boolean,
            hasSystemSpeech: Boolean,
        ): VoiceSttBackend = when {
            hasHubServer -> VoiceSttBackend.HubStreamingAsr
            hasSystemSpeech -> VoiceSttBackend.SystemSpeechRecognizer
            else -> VoiceSttBackend.Unavailable
        }

        internal fun evaluateVoiceTurnTimeout(
            speechDetected: Boolean,
            hasPartialText: Boolean,
            spokenMs: Long,
            silenceMs: Long,
        ): VoiceTurnVadDecision {
            if (!speechDetected) {
                return if (spokenMs >= 9_000L) {
                    VoiceTurnVadDecision.CancelNoSpeech
                } else {
                    VoiceTurnVadDecision.KeepListening
                }
            }
            if (hasPartialText && spokenMs >= 850L && silenceMs >= 1_150L) {
                return VoiceTurnVadDecision.FinishAndRecognize
            }
            if (!hasPartialText && spokenMs >= 1_200L && silenceMs >= 1_550L) {
                return VoiceTurnVadDecision.FinishAndRecognize
            }
            return VoiceTurnVadDecision.KeepListening
        }

        private val PHONE_ACTION_TRIGGERS = listOf(
            "帮我打开", "打开并", "去微信", "在微信", "发微信", "发消息", "扫一扫",
            "搜附近", "搜索", "查附近", "导航到", "导航去", "打车去", "点外卖", "下单",
            "帮我查", "帮我操作", "点击", "打卡", "领积分", "帮我发", "看看设置",
        )

        internal fun isPhoneControlGoal(input: String): Boolean {
            val clean = input.trim()
            if (clean.length < 4) return false
            return PHONE_ACTION_TRIGGERS.any { clean.contains(it) }
        }

        internal fun resolveOfflineChatReply(
            input: String,
            nowMs: Long,
            batteryPercent: Int,
            isCharging: Boolean,
        ): String? {
            val q = input.trim().lowercase(Locale.ROOT)
            return when {
                q in setOf("你好", "hi", "hello", "嗨", "哈喽", "在吗", "在不在", "astmora") ->
                    "你好，我在。随时可以用语音或文字吩咐我。"
                q.contains("你是谁") || q.contains("你叫什么") ->
                    "我是 Astmora 智能中枢，你的本机与跨端 AI 协作核心。"
                q.contains("几点") || q == "时间" || q == "现在时间" -> {
                    val t = SimpleDateFormat("H点m分", Locale.CHINA).format(Date(nowMs))
                    "现在是 $t。"
                }
                q.contains("几号") || q.contains("星期几") || q.contains("周几") || q.contains("今天日期") -> {
                    val d = SimpleDateFormat("M月d日 EEEE", Locale.CHINA).format(Date(nowMs))
                    "今天是 $d。"
                }
                q.contains("电量") || q.contains("还有多少电") -> {
                    if (batteryPercent >= 0) {
                        val suffix = if (isCharging) "，正在充电中" else ""
                        "当前电量 ${batteryPercent}%$suffix。"
                    } else {
                        "暂时未能读取电池信息。"
                    }
                }
                q in setOf("谢谢", "多谢", "感谢", "辛苦了") ->
                    "不客气，有需要随时叫我。"
                else -> null
            }
        }

        internal fun extractCompleteSentences(buffer: StringBuilder): List<String> {
            val out = ArrayList<String>()
            while (true) {
                var splitIdx = -1
                for (i in 0 until buffer.length) {
                    val ch = buffer[i]
                    if (ch == '。' || ch == '！' || ch == '？' || ch == '!' || ch == '?' || ch == '\n') {
                        if (i >= 5 || ch == '\n') {
                            splitIdx = i
                            break
                        }
                    }
                }
                if (splitIdx < 0) break
                val sentence = buffer.substring(0, splitIdx + 1).trim()
                buffer.delete(0, splitIdx + 1)
                if (sentence.length >= 2) out.add(sentence)
            }
            return out
        }

        internal fun computePcm16Rms(pcm: ByteArray, length: Int): Float {
            val validBytes = length.coerceAtMost(pcm.size) and 1.inv()
            if (validBytes <= 0) return 0f
            var sumSq = 0.0
            var samples = 0
            var i = 0
            while (i < validBytes) {
                val lo = pcm[i].toInt() and 0xFF
                val hi = pcm[i + 1].toInt()
                val sample = ((hi shl 8) or lo).toShort().toDouble() / 32768.0
                sumSq += sample * sample
                samples++
                i += 2
            }
            if (samples == 0) return 0f
            val rms = sqrt(sumSq / samples).toFloat()
            return (rms * 4.2f).coerceIn(0.08f, 1f)
        }
    }
}
