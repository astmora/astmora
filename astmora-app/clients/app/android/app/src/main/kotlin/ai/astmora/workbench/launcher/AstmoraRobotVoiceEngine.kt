package ai.astmora.workbench.launcher

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.media.audiofx.AcousticEchoCanceler
import android.media.audiofx.AutomaticGainControl
import android.media.audiofx.NoiseSuppressor
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.speech.tts.TextToSpeech
import android.speech.tts.UtteranceProgressListener
import android.util.Log
import ai.astmora.workbench.AstmoraRobotProfileStore
import ai.astmora.workbench.AstmoraRobotSfx
import ai.astmora.workbench.AstmoraRobotSfxKind
import ai.astmora.workbench.MeshLiveProtocol
import ai.astmora.workbench.OverlayPreferences
import ai.astmora.workbench.ServerEndpointStore
import ai.astmora.workbench.StreamingVoiceListener
import ai.astmora.workbench.StreamingVoiceSession
import ai.astmora.workbench.VoiceCallVadEngine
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
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedReader
import java.io.InputStreamReader
import java.net.URLEncoder
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.locks.ReentrantReadWriteLock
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
    val continuousActive: Boolean = false,
    val continuousStatusNote: String = "",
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

internal data class ContinuousDialogueContext(
    val installedApps: () -> List<LauncherAppEntry>,
    val batteryPercent: () -> Int,
    val isCharging: () -> Boolean,
    val hasRemoteServerConnected: () -> Boolean,
    val onDelegateToRemoteServer: (String) -> Unit,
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
    private val pcmStreamQueue = LinkedBlockingQueue<PcmStreamPacket>()
    private val ttsReady = AtomicBoolean(false)

    private data class PcmStreamPacket(
        val gen: Long,
        val sampleRate: Int,
        val pcm: ByteArray,
        val endOfTurn: Boolean = false,
    )

    private data class PendingWsAudioMeta(
        val turnId: Long,
        val sampleRate: Int,
        val mime: String,
    )

    private val voiceWsClient = WorkbenchApi.httpClient.newBuilder()
        .connectTimeout(5, TimeUnit.SECONDS)
        .readTimeout(0, TimeUnit.MILLISECONDS)
        .pingInterval(18, TimeUnit.SECONDS)
        .build()

    private val voiceWsLock = Any()
    private var voiceWs: WebSocket? = null
    private var voiceWsAgentId: String = ""
    private var voiceWsBaseUrl: String = ""
    private var voiceWsReady: Boolean = false
    private var voiceWsTtsConfigured: Boolean = true
    private var voiceWsReadyLatch: CountDownLatch? = null

    @Volatile
    private var activeWsTurnSpeechGen: Long = -1L

    @Volatile
    private var activeWsTurnServerId: Long = 0L

    @Volatile
    private var activeWsTurnBuilder: StringBuilder? = null

    @Volatile
    private var activeWsTurnDoneLatch: CountDownLatch? = null

    @Volatile
    private var activeWsTurnAudioStartLatch: CountDownLatch? = null

    @Volatile
    private var activeWsTurnError: String = ""

    @Volatile
    private var activeWsTurnHadDelta: Boolean = false

    @Volatile
    private var activeWsTurnQueuedAudio: Boolean = false

    @Volatile
    private var activeWsTurnTtsFailed: Boolean = false

    @Volatile
    private var pendingWsAudioMeta: PendingWsAudioMeta? = null

    // Full-duplex continuous conversation state (16kHz AudioRecord + AEC/NS/AGC + WS /api/voice/session?continuous=true)
    private val continuousLock = Any()
    private val continuousSessionGen = AtomicLong(0L)
    private val continuousPlaybackReported = AtomicBoolean(false)
    private var continuousWs: WebSocket? = null
    private var continuousCaptureThread: Thread? = null
    private var continuousAudioRecord: AudioRecord? = null
    private var continuousAec: AcousticEchoCanceler? = null
    private var continuousNs: NoiseSuppressor? = null
    private var continuousAgc: AutomaticGainControl? = null

    @Volatile
    private var continuousServerVad: Boolean = true

    @Volatile
    private var continuousOfflineLoop: Boolean = false

    @Volatile
    private var continuousContext: ContinuousDialogueContext? = null

    @Volatile
    private var continuousActiveSpeechGen: Long = -1L

    @Volatile
    private var continuousActiveTurnId: Long = 0L

    @Volatile
    private var continuousTurnBuilder: StringBuilder? = null

    @Volatile
    private var continuousTurnQueuedAudio: Boolean = false

    @Volatile
    private var continuousPendingAudioMeta: PendingWsAudioMeta? = null

    @Volatile
    private var continuousPendingRedispatchText: String? = null

    @Volatile
    private var lastContinuousActivityAtMs: Long = 0L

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
                    mainHandler.postDelayed(this, 80L)
                }
            }
        }
    }

    @Volatile
    private var activeRequestJob: Job? = null

    @Volatile
    private var ttsPulseJob: Job? = null

    private val audioTrackRwLock = ReentrantReadWriteLock()
    private val audioManager: AudioManager? by lazy {
        appContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
    }
    private val audioFocusLock = Any()
    private var activeAudioFocusRequest: AudioFocusRequest? = null
    private var legacyAudioFocusHeld: Boolean = false

    @Volatile
    private var audioTrack: AudioTrack? = null

    @Volatile
    private var audioTrackSampleRate: Int = 0

    @Volatile
    private var audioTrackOwnerGen: Long = -1L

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
                drainAndReleaseAudioTrack(gen)
                if (speechQueue.isEmpty() && pcmStreamQueue.isEmpty() && gen == speechGen.get() && !disposed.get()) {
                    val resumeOfflineContinuous = continuousOfflineLoop && _state.value.continuousActive
                    _state.update { st ->
                        if (st.phase == RobotVoicePhase.Speaking) {
                            st.copy(
                                phase = if (resumeOfflineContinuous) RobotVoicePhase.Listening else RobotVoicePhase.Idle,
                                speakingRms = 0f,
                            )
                        } else {
                            st.copy(speakingRms = 0f)
                        }
                    }
                    if (resumeOfflineContinuous) {
                        scheduleOfflineContinuousNextTurn(continuousSessionGen.get())
                    }
                }
            }
        }
    }, "AstmoraRobotSpeech").apply {
        isDaemon = true
        start()
    }

    private val pcmStreamWorker = Thread({
        while (!disposed.get()) {
            val pkt = try {
                pcmStreamQueue.take()
            } catch (_: InterruptedException) {
                break
            }
            if (disposed.get()) break
            if (pkt.gen != speechGen.get() || _state.value.ttsMuted) continue
            if (pkt.endOfTurn) {
                if (pcmStreamQueue.isEmpty() && pkt.gen == speechGen.get() && !disposed.get()) {
                    drainAndReleaseAudioTrack(pkt.gen)
                    reportContinuousAssistantPlayback(false)
                    if (pcmStreamQueue.isEmpty() && speechQueue.isEmpty() && pkt.gen == speechGen.get() && !disposed.get()) {
                        val stayListening = _state.value.continuousActive && !continuousOfflineLoop
                        if (stayListening) {
                            lastContinuousActivityAtMs = SystemClock.elapsedRealtime()
                        }
                        _state.update { st ->
                            if (st.phase == RobotVoicePhase.Speaking || (stayListening && st.phase == RobotVoicePhase.Thinking)) {
                                st.copy(
                                    phase = if (stayListening) RobotVoicePhase.Listening else RobotVoicePhase.Idle,
                                    speakingRms = 0f,
                                )
                            } else {
                                st.copy(speakingRms = 0f)
                            }
                        }
                    }
                }
                continue
            }
            if (pkt.pcm.isEmpty()) continue
            if (_state.value.continuousActive && !continuousOfflineLoop) {
                reportContinuousAssistantPlayback(true)
                lastContinuousActivityAtMs = SystemClock.elapsedRealtime()
            }
            val sliceBytes = maxOf(960, (pkt.sampleRate * 2 * 60 / 1000) and 1.inv())
            var pos = 0
            while (pos < pkt.pcm.size && pkt.gen == speechGen.get() && !disposed.get() && !_state.value.ttsMuted) {
                val len = min(sliceBytes, pkt.pcm.size - pos)
                val rms = computePcm16RmsRange(pkt.pcm, pos, len)
                _state.update { it.copy(phase = RobotVoicePhase.Speaking, speakingRms = rms) }
                val written = writePcmBlocking(pkt.gen, pkt.sampleRate, pkt.pcm, pos, len)
                if (written <= 0) break
                pos += written
            }
        }
    }, "AstmoraRobotPcmStream").apply {
        isDaemon = true
        start()
    }

    init {
        val savedAgent = OverlayPreferences.quickAskAgent(appContext)
            .takeIf { it.isNotBlank() && it != "personal-assistant" }
            ?: "intelligence-hub"
        _state.update { it.copy(activeAgentId = savedAgent) }
        initAndroidTts()
        scope.launch {
            prewarmVoiceSession(savedAgent)
        }
    }

    fun selectAgent(agentId: String, agentName: String) {
        val cleanId = agentId.trim().ifEmpty { "intelligence-hub" }
        OverlayPreferences.setQuickAskAgent(appContext, cleanId)
        val wasContinuous = _state.value.continuousActive
        val prevCtx = continuousContext
        _state.update {
            it.copy(
                activeAgentId = cleanId,
                activeAgentName = agentName.trim(),
            )
        }
        scope.launch {
            closeVoiceWs()
            if (wasContinuous && prevCtx != null) {
                stopContinuousDialogue(playExitSfx = false)
                startContinuousDialogue(prevCtx)
            } else {
                prewarmVoiceSession(cleanId)
            }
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
        sendVoiceWsJson("""{"type":"set_config","tts_enabled":${!muted}}""")
        sendContinuousWsJson("""{"type":"set_config","tts_enabled":${!muted}}""")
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
        stopContinuousDialogue(playExitSfx = false)
        stopListening()
        stopSpeaking()
        _state.update {
            it.copy(
                phase = RobotVoicePhase.Idle,
                continuousActive = false,
                continuousStatusNote = "",
                micRms = 0f,
                speakingRms = 0f,
                liveTranscript = "",
            )
        }
    }

    fun stopSpeaking() {
        speechGen.incrementAndGet()
        speechQueue.clear()
        pcmStreamQueue.clear()
        pendingWsAudioMeta = null
        activeWsTurnSpeechGen = -1L
        activeWsTurnAudioStartLatch?.countDown()
        sendVoiceWsJson("""{"type":"barge_in"}""")
        stopSyntheticSpeakingRms()
        activeUtteranceLatch?.countDown()
        runCatching { androidTts?.stop() }
        // Immediately pause+flush outside writeLock to unblock any in-flight AudioTrack.write(),
        // then cleanly release the track on IO so the next utterance always gets a fresh healthy AudioTrack.
        val staleTrack = audioTrack
        if (staleTrack != null) {
            runCatching {
                if (staleTrack.playState == AudioTrack.PLAYSTATE_PLAYING) {
                    staleTrack.pause()
                }
                staleTrack.flush()
            }
            scope.launch {
                releaseAudioTrack(expectedTrack = staleTrack)
            }
        } else {
            abandonTransientVoiceFocus()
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
        if (_state.value.continuousActive) {
            // During continuous dialogue, tapping the robot while it is speaking acts as instant barge-in.
            if (_state.value.phase == RobotVoicePhase.Speaking) {
                interruptContinuousPlaybackOnly()
                sendContinuousWsJson("""{"type":"barge_in"}""")
            }
            return
        }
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
        stopSpeaking()
        val gen = speechGen.incrementAndGet()
        _state.update {
            it.copy(
                streamingReply = line,
                lastInteractionMs = System.currentTimeMillis(),
            )
        }
        enqueueSpeech(gen, line)
    }

    /**
     * Toggles full-duplex hands-free continuous conversation directly on the Living Robot stage:
     * - Tap once when Idle -> starts continuous multi-turn voice dialogue (Silero server VAD +
     *   hardware AEC/NS/AGC + streaming 24kHz PCM TTS + instant barge-in + local phone commands).
     * - Tap again while active -> stops continuous dialogue cleanly.
     */
    fun toggleContinuousDialogue(ctx: ContinuousDialogueContext) {
        if (_state.value.continuousActive) {
            stopContinuousDialogue(playExitSfx = true)
            return
        }
        if (_state.value.phase == RobotVoicePhase.Listening && !streamingFinalizing) {
            finishListeningOrStop()
            return
        }
        startContinuousDialogue(ctx)
    }

    fun startContinuousDialogue(ctx: ContinuousDialogueContext) {
        if (disposed.get()) return
        continuousContext = ctx
        activeRequestJob?.cancel()
        activeRequestJob = null
        stopListening()
        stopSpeaking()
        teardownContinuousTransportOnly()

        val mySessionGen = continuousSessionGen.incrementAndGet()
        continuousOfflineLoop = false
        continuousServerVad = true
        continuousActiveSpeechGen = -1L
        continuousActiveTurnId = 0L
        continuousTurnBuilder = null
        continuousTurnQueuedAudio = false
        continuousPendingAudioMeta = null
        continuousPendingRedispatchText = null
        continuousPlaybackReported.set(false)
        lastContinuousActivityAtMs = SystemClock.elapsedRealtime()

        val profile = AstmoraRobotProfileStore.current
        val playedEntryChirp = profile.sfxEnabled && !_state.value.ttsMuted
        if (playedEntryChirp) {
            AstmoraRobotSfx.play(AstmoraRobotSfxKind.Listen, profile.isGirl)
        }

        _state.update {
            it.copy(
                continuousActive = true,
                continuousStatusNote = "连续对话中 · 直接说话，随时可打断",
                phase = RobotVoicePhase.Listening,
                liveTranscript = "正在连接连续对话…",
                micRms = 0.12f,
                speakingRms = 0f,
                lastInteractionMs = System.currentTimeMillis(),
            )
        }

        scope.launch {
            if (playedEntryChirp) {
                // Let the 180ms entry chirp finish before opening the live mic stream.
                delay(200L)
            }
            if (disposed.get() || continuousSessionGen.get() != mySessionGen) return@launch

            ServerEndpointStore.init(appContext)
            val activeBase = ServerEndpointStore.activeBaseUrl(appContext).trim()
            val candidates = if (activeBase.isNotEmpty()) {
                MeshLiveProtocol.resolveOrderedHubUrls(
                    activeBase,
                    ServerEndpointStore.candidateEndpoints(appContext).map { it.baseUrl },
                    "",
                )
            } else {
                emptyList()
            }

            if (candidates.isEmpty()) {
                fallbackToOfflineContinuousLoop(mySessionGen)
                return@launch
            }
            connectContinuousWsCandidate(mySessionGen, candidates, 0)
        }
    }

    fun stopContinuousDialogue(
        speakFarewell: String = "",
        statusNote: String = "",
        playExitSfx: Boolean = true,
    ) {
        val wasActive = _state.value.continuousActive
        continuousSessionGen.incrementAndGet()
        continuousOfflineLoop = false
        continuousActiveSpeechGen = -1L
        continuousTurnBuilder = null
        continuousPendingAudioMeta = null
        continuousPendingRedispatchText = null
        teardownContinuousTransportOnly()
        cancelStreamingSessionOnMain()
        destroyRecognizerOnMain()

        val cleanFarewell = speakFarewell.trim()
        if (cleanFarewell.isNotEmpty()) {
            stopSpeaking()
            _state.update {
                it.copy(
                    continuousActive = false,
                    continuousStatusNote = statusNote,
                    micRms = 0f,
                    liveTranscript = "",
                    streamingReply = cleanFarewell,
                    lastInteractionMs = System.currentTimeMillis(),
                )
            }
            if (!_state.value.ttsMuted) {
                speakStandalone(cleanFarewell)
            }
            return
        }

        stopSpeaking()
        _state.update {
            it.copy(
                continuousActive = false,
                continuousStatusNote = statusNote,
                phase = RobotVoicePhase.Idle,
                micRms = 0f,
                speakingRms = 0f,
                liveTranscript = "",
                activeToolNote = "",
            )
        }
        if (wasActive && playExitSfx && !_state.value.ttsMuted) {
            val profile = AstmoraRobotProfileStore.current
            if (profile.sfxEnabled) {
                AstmoraRobotSfx.play(AstmoraRobotSfxKind.Sleep, profile.isGirl)
            }
        }
    }

    private fun teardownContinuousTransportOnly() {
        continuousPlaybackReported.set(false)
        val ws = synchronized(continuousLock) {
            val old = continuousWs
            continuousWs = null
            old
        }
        if (ws != null) {
            runCatching { ws.send("""{"type":"cancel_listening"}""") }
            runCatching { ws.close(1000, "stop_continuous") }
        }
        releaseContinuousAudioRecord()
        synchronized(continuousLock) {
            continuousCaptureThread?.interrupt()
            continuousCaptureThread = null
        }
    }

    private fun sendContinuousWsJson(json: String): Boolean =
        synchronized(continuousLock) {
            continuousWs?.send(json) ?: false
        }

    private fun sendContinuousWsBinary(pcm: ByteArray): Boolean =
        synchronized(continuousLock) {
            continuousWs?.send(pcm.toByteString(0, pcm.size)) ?: false
        }

    private fun reportContinuousAssistantPlayback(speaking: Boolean) {
        if (!_state.value.continuousActive || continuousOfflineLoop) return
        if (continuousPlaybackReported.getAndSet(speaking) == speaking) return
        if (continuousServerVad) {
            sendContinuousWsJson("""{"type":"assistant_playback","speaking":$speaking}""")
        }
    }

    private fun interruptContinuousPlaybackOnly() {
        speechGen.incrementAndGet()
        speechQueue.clear()
        pcmStreamQueue.clear()
        continuousPendingAudioMeta = null
        continuousActiveSpeechGen = -1L
        reportContinuousAssistantPlayback(false)
        stopSyntheticSpeakingRms()
        activeUtteranceLatch?.countDown()
        runCatching { androidTts?.stop() }
        val staleTrack = audioTrack
        if (staleTrack != null) {
            runCatching {
                if (staleTrack.playState == AudioTrack.PLAYSTATE_PLAYING) {
                    staleTrack.pause()
                }
                staleTrack.flush()
            }
            scope.launch {
                releaseAudioTrack(expectedTrack = staleTrack)
            }
        } else {
            abandonTransientVoiceFocus()
        }
        lastContinuousActivityAtMs = SystemClock.elapsedRealtime()
        _state.update { st ->
            st.copy(
                phase = if (st.continuousActive) RobotVoicePhase.Listening else RobotVoicePhase.Idle,
                speakingRms = 0f,
                activeToolNote = "",
            )
        }
    }

    private fun connectContinuousWsCandidate(
        sessionGen: Long,
        candidates: List<String>,
        idx: Int,
    ) {
        if (disposed.get() || continuousSessionGen.get() != sessionGen) return
        if (idx >= candidates.size) {
            fallbackToOfflineContinuousLoop(sessionGen)
            return
        }
        val base = candidates[idx].trim()
        if (base.isEmpty()) {
            connectContinuousWsCandidate(sessionGen, candidates, idx + 1)
            return
        }
        val token = ServerEndpointStore.tokenForUrl(base)
        val agentId = _state.value.activeAgentId.ifBlank { "intelligence-hub" }
        val wsUrl = buildHubVoiceSessionWsUrl(
            baseUrl = base,
            deviceToken = token,
            agentId = agentId,
            sessionId = "main",
            language = "zh",
            continuous = true,
        )
        val openedRef = AtomicBoolean(false)
        val req = Request.Builder().url(wsUrl).build()
        val socket = voiceWsClient.newWebSocket(
            req,
            object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    if (disposed.get() || continuousSessionGen.get() != sessionGen) {
                        webSocket.close(1000, "stale")
                        return
                    }
                    openedRef.set(true)
                    ServerEndpointStore.markSuccess(base)
                    synchronized(continuousLock) { continuousWs = webSocket }
                    if (_state.value.ttsMuted) {
                        webSocket.send("""{"type":"set_config","tts_enabled":false}""")
                    }
                    webSocket.send("""{"type":"start_listening"}""")
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    if (disposed.get() || continuousSessionGen.get() != sessionGen) return
                    handleContinuousWsTextMessage(sessionGen, webSocket, text)
                }

                override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                    if (disposed.get() || continuousSessionGen.get() != sessionGen) return
                    val meta = continuousPendingAudioMeta
                    continuousPendingAudioMeta = null
                    if (meta == null) return
                    if (_state.value.ttsMuted) return
                    if (continuousActiveTurnId > 0L && meta.turnId < continuousActiveTurnId) return
                    var curGen = continuousActiveSpeechGen
                    if (curGen < 0L || curGen != speechGen.get()) {
                        curGen = speechGen.incrementAndGet()
                        continuousActiveSpeechGen = curGen
                    }
                    val pcm = stripWavHeaderIfPresent(bytes.toByteArray())
                    if (pcm.isEmpty()) return
                    continuousTurnQueuedAudio = true
                    lastContinuousActivityAtMs = SystemClock.elapsedRealtime()
                    pcmStreamQueue.offer(
                        PcmStreamPacket(
                            gen = curGen,
                            sampleRate = if (meta.sampleRate > 0) meta.sampleRate else 24_000,
                            pcm = pcm,
                        ),
                    )
                }

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                    val wasCurrent = synchronized(continuousLock) {
                        val same = continuousWs === webSocket
                        if (same) continuousWs = null
                        same
                    }
                    if (!wasCurrent || disposed.get() || continuousSessionGen.get() != sessionGen) return
                    stopContinuousDialogue(
                        statusNote = "连续对话已断开，轻点麦克风可重新开始",
                        playExitSfx = false,
                    )
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    synchronized(continuousLock) {
                        if (continuousWs === webSocket) continuousWs = null
                    }
                    if (disposed.get() || continuousSessionGen.get() != sessionGen) return
                    if (!openedRef.get() && idx + 1 < candidates.size) {
                        connectContinuousWsCandidate(sessionGen, candidates, idx + 1)
                        return
                    }
                    if (!openedRef.get()) {
                        fallbackToOfflineContinuousLoop(sessionGen)
                        return
                    }
                    Log.w(TAG, "Continuous WS failed: ${t.message}")
                    stopContinuousDialogue(
                        statusNote = "语音连接中断，点麦克风可重新开启",
                        playExitSfx = false,
                    )
                }
            },
        )
        synchronized(continuousLock) {
            if (continuousSessionGen.get() == sessionGen) {
                continuousWs = socket
            } else {
                socket.close(1000, "superseded")
            }
        }
    }

    private fun handleContinuousWsTextMessage(sessionGen: Long, webSocket: WebSocket, raw: String) {
        val obj = runCatching { JSONObject(raw) }.getOrNull() ?: return
        val type = obj.optString("type", "").trim()
        val turnId = obj.optLong("turn_id", 0L)
        when (type) {
            "ready" -> {
                val asrOk = obj.optBoolean("asr_configured", false)
                val vadMode = obj.optString("vad_mode", "").trim()
                continuousServerVad = (vadMode == "silero_server")
                continuousActiveTurnId = 0L
                if (!asrOk) {
                    teardownContinuousTransportOnly()
                    fallbackToOfflineContinuousLoop(sessionGen)
                    return
                }
                lastContinuousActivityAtMs = SystemClock.elapsedRealtime()
                _state.update {
                    it.copy(
                        continuousActive = true,
                        continuousStatusNote = "连续对话中 · 直接说话，随时可打断",
                        phase = RobotVoicePhase.Listening,
                        liveTranscript = "",
                    )
                }
                startContinuousCaptureThread(sessionGen)
            }
            "state" -> {
                val st = obj.optString("state", "").trim()
                when (st) {
                    "interrupted" -> {
                        if (turnId > continuousActiveTurnId) continuousActiveTurnId = turnId
                        interruptContinuousPlaybackOnly()
                    }
                    "listening" -> {
                        if (pcmStreamQueue.isEmpty() && _state.value.phase != RobotVoicePhase.Speaking) {
                            _state.update { it.copy(phase = RobotVoicePhase.Listening) }
                        }
                    }
                    "transcribing", "thinking" -> {
                        lastContinuousActivityAtMs = SystemClock.elapsedRealtime()
                        _state.update { it.copy(phase = RobotVoicePhase.Thinking) }
                    }
                    "speaking" -> {
                        lastContinuousActivityAtMs = SystemClock.elapsedRealtime()
                        _state.update { it.copy(phase = RobotVoicePhase.Speaking) }
                    }
                    "idle" -> {
                        if (pcmStreamQueue.isEmpty() && _state.value.phase != RobotVoicePhase.Speaking) {
                            _state.update { it.copy(phase = RobotVoicePhase.Listening, activeToolNote = "") }
                        }
                    }
                }
            }
            "asr_partial" -> {
                val partial = obj.optString("text", "").trim()
                if (partial.isNotEmpty()) {
                    lastContinuousActivityAtMs = SystemClock.elapsedRealtime()
                    _state.update {
                        it.copy(
                            phase = if (it.phase == RobotVoicePhase.Speaking) it.phase else RobotVoicePhase.Listening,
                            liveTranscript = partial,
                            lastInteractionMs = System.currentTimeMillis(),
                        )
                    }
                }
            }
            "speaker_rejected" -> {
                _state.update {
                    it.copy(
                        liveTranscript = "",
                        continuousStatusNote = "已忽略非主人声音 · 继续倾听中",
                    )
                }
            }
            "asr_final" -> {
                val text = obj.optString("text", "").trim()
                val empty = obj.optBoolean("empty", false)
                val ignored = obj.optBoolean("ignored", false)
                val deferredToLive = obj.optBoolean("deferred_to_live", false)
                if (empty || text.isEmpty()) {
                    _state.update { it.copy(liveTranscript = "") }
                    return
                }
                if (ignored && !isEndContinuousVoiceCommand(text)) {
                    _state.update { it.copy(liveTranscript = "") }
                    return
                }
                lastContinuousActivityAtMs = SystemClock.elapsedRealtime()
                if (turnId > continuousActiveTurnId) {
                    continuousActiveTurnId = turnId
                }
                _state.update { it.copy(liveTranscript = "") }

                // Deduplicate echoed `asr_final` from our own `deferred_to_live` -> `text_input` re-dispatch.
                val pendingRedisp = continuousPendingRedispatchText
                if (!deferredToLive && pendingRedisp != null && pendingRedisp == text) {
                    continuousPendingRedispatchText = null
                    return
                }

                handleContinuousAsrFinal(sessionGen, text, deferredToLive)
            }
            "assistant_tool" -> {
                if (continuousActiveTurnId > 0L && turnId < continuousActiveTurnId) return
                lastContinuousActivityAtMs = SystemClock.elapsedRealtime()
                val label = obj.optString("label", "").trim().ifBlank {
                    obj.optString("name", "").trim()
                }
                if (label.isNotEmpty()) {
                    _state.update { it.copy(phase = RobotVoicePhase.Thinking, activeToolNote = label) }
                    pushToolTrace(label, running = true)
                }
            }
            "assistant_delta" -> {
                if (continuousActiveTurnId > 0L && turnId < continuousActiveTurnId) return
                val delta = obj.optString("text", "")
                if (delta.isNotEmpty()) {
                    lastContinuousActivityAtMs = SystemClock.elapsedRealtime()
                    val builder = continuousTurnBuilder ?: StringBuilder().also { continuousTurnBuilder = it }
                    val snap = synchronized(builder) {
                        builder.append(delta)
                        builder.toString()
                    }
                    _state.update {
                        it.copy(
                            streamingReply = snap,
                            activeToolNote = "",
                            lastInteractionMs = System.currentTimeMillis(),
                        )
                    }
                }
            }
            "assistant_done" -> {
                if (continuousActiveTurnId > 0L && turnId < continuousActiveTurnId) return
                lastContinuousActivityAtMs = SystemClock.elapsedRealtime()
                val full = obj.optString("text", "").trim().ifBlank {
                    continuousTurnBuilder?.let { b -> synchronized(b) { b.toString().trim() } }.orEmpty()
                }
                continuousTurnBuilder = null
                finishRunningToolTraces(ok = true)
                if (full.isNotEmpty()) {
                    appendTurn(isUser = false, text = full, ok = true)
                    _state.update {
                        it.copy(
                            streamingReply = full,
                            activeToolNote = "",
                            lastInteractionMs = System.currentTimeMillis(),
                        )
                    }
                } else {
                    _state.update { it.copy(activeToolNote = "") }
                }
            }
            "tts_chunk_meta" -> {
                continuousPendingAudioMeta = PendingWsAudioMeta(
                    turnId = turnId,
                    sampleRate = obj.optInt("sample_rate", 24_000),
                    mime = obj.optString("mime", "audio/pcm"),
                )
            }
            "tts_done" -> {
                val curGen = continuousActiveSpeechGen
                if (curGen >= 0L && curGen == speechGen.get() && continuousTurnQueuedAudio) {
                    pcmStreamQueue.offer(
                        PcmStreamPacket(
                            gen = curGen,
                            sampleRate = 24_000,
                            pcm = ByteArray(0),
                            endOfTurn = true,
                        ),
                    )
                } else {
                    reportContinuousAssistantPlayback(false)
                    lastContinuousActivityAtMs = SystemClock.elapsedRealtime()
                    _state.update { st ->
                        if (st.continuousActive) {
                            st.copy(phase = RobotVoicePhase.Listening, speakingRms = 0f, activeToolNote = "")
                        } else {
                            st
                        }
                    }
                }
            }
            "error" -> {
                val code = obj.optString("code", "").trim()
                val msg = obj.optString("message", "").trim()
                if (code == "asr_connect_failed" || code == "asr_stream_error") {
                    teardownContinuousTransportOnly()
                    fallbackToOfflineContinuousLoop(sessionGen)
                } else if (code == "tts_synthesis_failed" || code == "tts_not_configured" || code == "tts_config_error") {
                    reportContinuousAssistantPlayback(false)
                    _state.update { st ->
                        if (st.continuousActive) st.copy(phase = RobotVoicePhase.Listening) else st
                    }
                } else if (msg.isNotEmpty()) {
                    _state.update { it.copy(continuousStatusNote = msg.take(36)) }
                }
            }
        }
    }

    private fun handleContinuousAsrFinal(sessionGen: Long, text: String, deferredToLive: Boolean) {
        if (disposed.get() || continuousSessionGen.get() != sessionGen) return
        AstmoraDutyPrefs.recordDialogueTurn(appContext)
        appendTurn(isUser = true, text = text, ok = true)

        // 1. Voice farewell / exit continuous conversation
        if (isEndContinuousVoiceCommand(text)) {
            val farewell = "好的，随时叫我。"
            appendTurn(isUser = false, text = farewell, ok = true)
            sendContinuousWsJson("""{"type":"barge_in"}""")
            stopContinuousDialogue(speakFarewell = farewell, playExitSfx = false)
            return
        }

        // 2. Emergency stop
        if (text == "急停" || text == "停止" || text == "别动" || text == "停下") {
            sendContinuousWsJson("""{"type":"barge_in"}""")
            OnDevicePhoneAgent.stop(appContext, "已停止执行")
            val curAgent = _state.value.activeAgentId
            scope.launch { WorkbenchApi.stop(curAgent, "main") }
            speakViaContinuousWsOrLocal("好的，已经全部停下来了。")
            return
        }

        val ctx = continuousContext
        val apps = ctx?.installedApps?.invoke().orEmpty()

        // 3. Phone-local atomic action (open app, torch, alarm, volume, lockscreen, etc.)
        val localAction = LauncherLocalCommandRouter.parseLocalAction(text, apps)
        if (localAction != null) {
            sendContinuousWsJson("""{"type":"barge_in"}""")
            _state.update { it.copy(phase = RobotVoicePhase.Thinking, activeToolNote = "本机直达：$text") }
            pushToolTrace("本机快路径：$text", running = true)
            scope.launch {
                val outcome = LauncherLocalCommandRouter.execute(appContext, localAction)
                finishRunningToolTraces(ok = outcome.ok)
                _state.update { it.copy(activeToolNote = "") }
                if (disposed.get() || continuousSessionGen.get() != sessionGen) return@launch
                appendTurn(isUser = false, text = outcome.message, ok = outcome.ok)
                val leavesLauncher = localAction is LocalLauncherAction.OpenApp ||
                    localAction is LocalLauncherAction.OpenUrl ||
                    (localAction is LocalLauncherAction.SystemAction && localAction.action == "lock")
                if (leavesLauncher) {
                    stopContinuousDialogue(speakFarewell = outcome.message, playExitSfx = false)
                } else {
                    speakViaContinuousWsOrLocal(outcome.message)
                }
            }
            return
        }

        // 4. Phone battery query (only the phone knows its real battery state!)
        val battery = ctx?.batteryPercent?.invoke() ?: -1
        val charging = ctx?.isCharging?.invoke() ?: false
        if (battery >= 0 && (text.contains("电量") || text.contains("多少电"))) {
            val instant = resolveInstantLocalDeviceReply(text, System.currentTimeMillis(), battery, charging)
            if (instant != null) {
                sendContinuousWsJson("""{"type":"barge_in"}""")
                appendTurn(isUser = false, text = instant, ok = true)
                speakViaContinuousWsOrLocal(instant)
                return
            }
        }

        // 5. Deferred action from server (`defer_actions=true`): either run on-device phone automation
        //    or re-dispatch cleanly to Hub agent (`text_input`) for knowledge/weather/tool lookup.
        if (deferredToLive) {
            val llmCfg = OnDeviceLlmStore.read(appContext)
            if (llmCfg.configured && isPhoneControlGoal(text)) {
                val ack = "收到，我来帮你操作手机。"
                appendTurn(isUser = false, text = ack, ok = true)
                stopContinuousDialogue(speakFarewell = ack, playExitSfx = false)
                OnDevicePhoneAgent.startGoal(appContext, text, apps)
                return
            }
            val nextGen = speechGen.incrementAndGet()
            continuousActiveSpeechGen = nextGen
            continuousTurnBuilder = StringBuilder()
            continuousTurnQueuedAudio = false
            continuousPendingRedispatchText = text
            _state.update {
                it.copy(
                    phase = RobotVoicePhase.Thinking,
                    streamingReply = "",
                    activeToolNote = "",
                    lastInteractionMs = System.currentTimeMillis(),
                )
            }
            val payload = JSONObject()
                .put("type", "text_input")
                .put("text", text)
                .toString()
            sendContinuousWsJson(payload)
            return
        }

        // 6. Standard Hub voice turn: server is ALREADY streaming LLM + 24kHz PCM TTS!
        val nextGen = speechGen.incrementAndGet()
        continuousActiveSpeechGen = nextGen
        continuousTurnBuilder = StringBuilder()
        continuousTurnQueuedAudio = false
        _state.update {
            it.copy(
                phase = RobotVoicePhase.Thinking,
                streamingReply = "",
                activeToolNote = "",
                lastInteractionMs = System.currentTimeMillis(),
            )
        }
    }

    private fun speakViaContinuousWsOrLocal(reply: String) {
        val clean = reply.trim()
        if (clean.isEmpty()) return
        val nextGen = speechGen.incrementAndGet()
        continuousActiveSpeechGen = nextGen
        continuousTurnQueuedAudio = false
        _state.update {
            it.copy(
                streamingReply = clean,
                lastInteractionMs = System.currentTimeMillis(),
            )
        }
        if (_state.value.ttsMuted) {
            _state.update { st ->
                st.copy(phase = if (st.continuousActive) RobotVoicePhase.Listening else RobotVoicePhase.Idle)
            }
            return
        }
        val payload = JSONObject()
            .put("type", "speak")
            .put("text", clean)
            .toString()
        if (!sendContinuousWsJson(payload)) {
            enqueueSpeech(nextGen, clean)
        }
    }

    @SuppressLint("MissingPermission")
    private fun createAndStartContinuousAudioRecord(): AudioRecord? {
        val minBuf = AudioRecord.getMinBufferSize(
            CONTINUOUS_CAPTURE_RATE,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT,
        )
        if (minBuf <= 0) return null
        val bufferSize = maxOf(minBuf * 2, CONTINUOUS_FRAME_BYTES * 6)
        val sources = intArrayOf(
            MediaRecorder.AudioSource.VOICE_COMMUNICATION,
            MediaRecorder.AudioSource.VOICE_RECOGNITION,
            MediaRecorder.AudioSource.MIC,
        )
        for (source in sources) {
            val rec = runCatching {
                AudioRecord(
                    source,
                    CONTINUOUS_CAPTURE_RATE,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT,
                    bufferSize,
                )
            }.getOrNull() ?: continue
            if (rec.state != AudioRecord.STATE_INITIALIZED) {
                runCatching { rec.release() }
                continue
            }
            val session = rec.audioSessionId
            if (AcousticEchoCanceler.isAvailable()) {
                continuousAec = runCatching {
                    AcousticEchoCanceler.create(session)?.apply { enabled = true }
                }.getOrNull()
            }
            if (NoiseSuppressor.isAvailable()) {
                continuousNs = runCatching {
                    NoiseSuppressor.create(session)?.apply { enabled = true }
                }.getOrNull()
            }
            if (AutomaticGainControl.isAvailable()) {
                continuousAgc = runCatching {
                    AutomaticGainControl.create(session)?.apply { enabled = true }
                }.getOrNull()
            }
            val started = runCatching {
                rec.startRecording()
                rec.recordingState == AudioRecord.RECORDSTATE_RECORDING
            }.getOrDefault(false)
            if (started) return rec
            releaseContinuousAudioEffects()
            runCatching { rec.release() }
        }
        return null
    }

    private fun releaseContinuousAudioEffects() {
        runCatching { continuousAec?.release() }; continuousAec = null
        runCatching { continuousNs?.release() }; continuousNs = null
        runCatching { continuousAgc?.release() }; continuousAgc = null
    }

    private fun releaseContinuousAudioRecord() {
        releaseContinuousAudioEffects()
        val rec = synchronized(continuousLock) {
            val old = continuousAudioRecord
            continuousAudioRecord = null
            old
        }
        if (rec != null) {
            runCatching {
                if (rec.recordingState == AudioRecord.RECORDSTATE_RECORDING) {
                    rec.stop()
                }
            }
            runCatching { rec.release() }
        }
    }

    private fun startContinuousCaptureThread(sessionGen: Long) {
        synchronized(continuousLock) {
            if (continuousCaptureThread?.isAlive == true) return
            val thread = Thread({
                runContinuousCaptureLoop(sessionGen)
            }, "AstmoraRobotContinuousMic").apply {
                isDaemon = true
                start()
            }
            continuousCaptureThread = thread
        }
    }

    private fun runContinuousCaptureLoop(sessionGen: Long) {
        val rec = createAndStartContinuousAudioRecord()
        if (rec == null) {
            Log.w(TAG, "Failed to start AudioRecord for continuous dialogue")
            stopContinuousDialogue(
                statusNote = "无法启动麦克风，请检查录音权限",
                playExitSfx = false,
            )
            return
        }
        synchronized(continuousLock) {
            if (continuousSessionGen.get() != sessionGen || disposed.get()) {
                runCatching { rec.stop() }
                runCatching { rec.release() }
                return
            }
            continuousAudioRecord = rec
        }

        val buf = ByteArray(CONTINUOUS_FRAME_BYTES)
        val preRoll = ArrayDeque<ByteArray>()
        val clientVad = VoiceCallVadEngine(frameMs = CONTINUOUS_FRAME_MS)
        var clientListening = false
        var smoothLevel = 0f
        var lastMeterUiMs = 0L

        try {
            while (!disposed.get() && continuousSessionGen.get() == sessionGen) {
                val read = rec.read(buf, 0, buf.size)
                if (read <= 0) {
                    if (read < 0) break
                    continue
                }

                // Auto-sleep if idle in Listening with no voice/turn activity for 60s
                val nowElapsed = SystemClock.elapsedRealtime()
                val curPhase = _state.value.phase
                if (curPhase == RobotVoicePhase.Listening &&
                    nowElapsed - lastContinuousActivityAtMs >= CONTINUOUS_IDLE_TIMEOUT_MS
                ) {
                    stopContinuousDialogue(
                        statusNote = "长时间未说话，已自动退出连续对话",
                        playExitSfx = true,
                    )
                    return
                }

                val chunk = buf.copyOf(read)
                val rawRms = computeRawPcm16Rms(chunk, read)
                val visual = (rawRms * 6.5f).coerceIn(0.06f, 1f)
                smoothLevel = smoothLevel * 0.55f + visual * 0.45f

                if (continuousServerVad) {
                    if (!sendContinuousWsBinary(chunk)) break
                } else {
                    if (!clientListening) {
                        preRoll.addLast(chunk)
                        while (preRoll.size > 8) preRoll.removeFirst()
                    }
                    val assistantBusy = curPhase == RobotVoicePhase.Speaking || pcmStreamQueue.isNotEmpty()
                    val allowNew = curPhase == RobotVoicePhase.Listening || curPhase == RobotVoicePhase.Idle
                    when (clientVad.onFrame(rawRms, assistantSpeaking = assistantBusy, allowNewUtterance = allowNew)) {
                        VoiceCallVadEngine.Action.BargeInAndListen -> {
                            interruptContinuousPlaybackOnly()
                            sendContinuousWsJson("""{"type":"barge_in"}""")
                            clientListening = true
                            sendContinuousWsJson("""{"type":"start_listening"}""")
                            while (preRoll.isNotEmpty()) sendContinuousWsBinary(preRoll.removeFirst())
                            sendContinuousWsBinary(chunk)
                        }
                        VoiceCallVadEngine.Action.StartListening -> {
                            clientListening = true
                            lastContinuousActivityAtMs = nowElapsed
                            sendContinuousWsJson("""{"type":"start_listening"}""")
                            while (preRoll.isNotEmpty()) sendContinuousWsBinary(preRoll.removeFirst())
                            sendContinuousWsBinary(chunk)
                        }
                        VoiceCallVadEngine.Action.StreamFrame -> {
                            lastContinuousActivityAtMs = nowElapsed
                            sendContinuousWsBinary(chunk)
                        }
                        VoiceCallVadEngine.Action.CommitUtterance -> {
                            clientListening = false
                            lastContinuousActivityAtMs = nowElapsed
                            sendContinuousWsJson("""{"type":"commit_utterance"}""")
                            _state.update { it.copy(phase = RobotVoicePhase.Thinking) }
                        }
                        VoiceCallVadEngine.Action.None -> Unit
                    }
                }

                if (nowElapsed - lastMeterUiMs >= 70L) {
                    lastMeterUiMs = nowElapsed
                    val lvl = smoothLevel
                    _state.update { st ->
                        if (st.phase == RobotVoicePhase.Listening) st.copy(micRms = lvl) else st
                    }
                }
            }
        } finally {
            releaseContinuousAudioRecord()
        }
    }

    private fun fallbackToOfflineContinuousLoop(sessionGen: Long) {
        if (disposed.get() || continuousSessionGen.get() != sessionGen) return
        val hasSystemSpeech = SpeechRecognizer.isRecognitionAvailable(appContext)
        if (!hasSystemSpeech) {
            val msg = "主机未连接且本机无系统语音识别，请连接 Astmora 主机后使用连续对话。"
            stopContinuousDialogue(statusNote = msg, playExitSfx = false)
            appendTurn(isUser = false, text = msg, ok = false)
            return
        }
        continuousOfflineLoop = true
        _state.update {
            it.copy(
                continuousActive = true,
                continuousStatusNote = "离线连续对话中 · 说完自动接下一轮",
                liveTranscript = "正在聆听…",
            )
        }
        startOfflineContinuousTurn(sessionGen)
    }

    private fun scheduleOfflineContinuousNextTurn(sessionGen: Long) {
        mainHandler.postDelayed({
            if (disposed.get() || continuousSessionGen.get() != sessionGen || !continuousOfflineLoop || !_state.value.continuousActive) {
                return@postDelayed
            }
            startOfflineContinuousTurn(sessionGen)
        }, 380L)
    }

    private fun startOfflineContinuousTurn(sessionGen: Long) {
        if (disposed.get() || continuousSessionGen.get() != sessionGen || !continuousOfflineLoop) return
        val ctx = continuousContext ?: return
        startListening { spoken ->
            if (disposed.get() || continuousSessionGen.get() != sessionGen) return@startListening
            if (isEndContinuousVoiceCommand(spoken)) {
                appendTurn(isUser = true, text = spoken, ok = true)
                appendTurn(isUser = false, text = "好的，随时叫我。", ok = true)
                stopContinuousDialogue(speakFarewell = "好的，随时叫我。", playExitSfx = false)
                return@startListening
            }
            submitUserInput(
                rawText = spoken,
                installedApps = ctx.installedApps(),
                batteryPercent = ctx.batteryPercent(),
                isCharging = ctx.isCharging(),
                hasRemoteServerConnected = ctx.hasRemoteServerConnected(),
                onDelegateToRemoteServer = ctx.onDelegateToRemoteServer,
                keepOfflineContinuous = true,
            )
        }
    }

    fun toggleListening(onFinalText: (String) -> Unit) {
        if (_state.value.continuousActive) {
            stopContinuousDialogue(playExitSfx = true)
            return
        }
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
        mainHandler.postDelayed(vadCheckRunnable, 250L)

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
        keepOfflineContinuous: Boolean = false,
    ) {
        val text = rawText.trim()
        if (text.isEmpty()) return

        if (_state.value.continuousActive && !keepOfflineContinuous) {
            stopContinuousDialogue(playExitSfx = false)
        }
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

        // 2b. Zero-latency exact device-local replies (real phone clock/date/battery/greetings)
        // answered in <20ms directly on-device instead of making a multi-second remote LLM round-trip.
        val instantLocal = resolveInstantLocalDeviceReply(
            input = text,
            nowMs = System.currentTimeMillis(),
            batteryPercent = batteryPercent,
            isCharging = isCharging,
        )
        if (instantLocal != null) {
            commitReply(instantLocal, ok = true, speak = true)
            return
        }

        // 3. Multi-step phone automation goal when On-Device LLM is configured
        if (llmCfg.configured && isPhoneControlGoal(text)) {
            val ack = "收到，我来帮你操作手机。"
            commitReply(ack, ok = true, speak = true)
            OnDevicePhoneAgent.startGoal(appContext, text, installedApps)
            return
        }

        // 4. Connected Astmora Hub Agent — ultra-low-latency persistent WS /api/voice/session
        // (single WS with fast-lane LLM + direct streaming 24kHz PCM TTS) with automatic SSE fallback!
        if (hasAstmoraServer) {
            streamAstmoraVoiceSession(_state.value.activeAgentId, text)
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

    private fun sendVoiceWsJson(json: String): Boolean {
        return synchronized(voiceWsLock) {
            voiceWs?.send(json) ?: false
        }
    }

    private fun closeVoiceWs() {
        synchronized(voiceWsLock) {
            runCatching { voiceWs?.close(1000, "reset") }
            voiceWs = null
            voiceWsReady = false
            voiceWsReadyLatch?.countDown()
            voiceWsReadyLatch = null
        }
        activeWsTurnDoneLatch?.countDown()
    }

    private fun prewarmVoiceSession(agentId: String) {
        if (disposed.get()) return
        ensureVoiceSessionConnected(agentId, waitMs = 0L)
    }

    private fun ensureVoiceSessionConnected(agentId: String, waitMs: Long): Boolean {
        if (disposed.get()) return false
        ServerEndpointStore.init(appContext)
        val activeBase = ServerEndpointStore.activeBaseUrl(appContext).trim()
        if (activeBase.isEmpty()) return false
        val candidates = MeshLiveProtocol.resolveOrderedHubUrls(
            activeBase,
            ServerEndpointStore.candidateEndpoints(appContext).map { it.baseUrl },
            "",
        )
        val targetBase = candidates.firstOrNull()?.trim().orEmpty()
        if (targetBase.isEmpty()) return false

        val existingLatch: CountDownLatch? = synchronized(voiceWsLock) {
            if (voiceWs != null && voiceWsReady && voiceWsAgentId == agentId && voiceWsBaseUrl == targetBase) {
                return true
            }
            if (voiceWs != null && voiceWsAgentId == agentId && voiceWsBaseUrl == targetBase && voiceWsReadyLatch != null) {
                voiceWsReadyLatch
            } else {
                runCatching { voiceWs?.close(1000, "reconnect") }
                voiceWs = null
                voiceWsReady = false
                voiceWsAgentId = agentId
                voiceWsBaseUrl = targetBase
                val latch = CountDownLatch(1)
                voiceWsReadyLatch = latch
                val token = ServerEndpointStore.tokenForUrl(targetBase)
                val wsUrl = buildHubVoiceSessionWsUrl(
                    baseUrl = targetBase,
                    deviceToken = token,
                    agentId = agentId,
                    sessionId = "main",
                    language = "zh",
                )
                val req = Request.Builder().url(wsUrl).build()
                voiceWs = voiceWsClient.newWebSocket(
                    req,
                    object : WebSocketListener() {
                        override fun onOpen(webSocket: WebSocket, response: Response) {
                            if (disposed.get()) {
                                webSocket.close(1000, "disposed")
                                return
                            }
                            ServerEndpointStore.markSuccess(targetBase)
                            if (_state.value.ttsMuted) {
                                webSocket.send("""{"type":"set_config","tts_enabled":false}""")
                            }
                        }

                        override fun onMessage(webSocket: WebSocket, text: String) {
                            if (disposed.get()) return
                            handleVoiceSessionTextMessage(webSocket, text)
                        }

                        override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                            if (disposed.get()) return
                            val meta = pendingWsAudioMeta
                            pendingWsAudioMeta = null
                            if (meta == null) return
                            val curGen = activeWsTurnSpeechGen
                            if (curGen < 0L || curGen != speechGen.get() || _state.value.ttsMuted) return
                            if (activeWsTurnServerId > 0L && meta.turnId < activeWsTurnServerId) return
                            val raw = bytes.toByteArray()
                            val pcm = stripWavHeaderIfPresent(raw)
                            if (pcm.isEmpty()) return
                            activeWsTurnQueuedAudio = true
                            activeWsTurnAudioStartLatch?.countDown()
                            pcmStreamQueue.offer(
                                PcmStreamPacket(
                                    gen = curGen,
                                    sampleRate = if (meta.sampleRate > 0) meta.sampleRate else 24_000,
                                    pcm = pcm,
                                ),
                            )
                        }

                        override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                            synchronized(voiceWsLock) {
                                if (voiceWs === webSocket) {
                                    voiceWs = null
                                    voiceWsReady = false
                                    voiceWsReadyLatch?.countDown()
                                    voiceWsReadyLatch = null
                                }
                            }
                            activeWsTurnDoneLatch?.countDown()
                            activeWsTurnAudioStartLatch?.countDown()
                        }

                        override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                            synchronized(voiceWsLock) {
                                if (voiceWs === webSocket) {
                                    voiceWs = null
                                    voiceWsReady = false
                                    voiceWsReadyLatch?.countDown()
                                    voiceWsReadyLatch = null
                                }
                            }
                            if (activeWsTurnSpeechGen == speechGen.get() && !activeWsTurnHadDelta) {
                                activeWsTurnError = t.message?.take(48).orEmpty()
                            }
                            activeWsTurnDoneLatch?.countDown()
                            activeWsTurnAudioStartLatch?.countDown()
                        }
                    },
                )
                latch
            }
        }
        if (waitMs <= 0L) return false
        runCatching { existingLatch?.await(waitMs, TimeUnit.MILLISECONDS) }
        return synchronized(voiceWsLock) { voiceWs != null && voiceWsReady }
    }

    private fun handleVoiceSessionTextMessage(webSocket: WebSocket, raw: String) {
        val obj = runCatching { JSONObject(raw) }.getOrNull() ?: return
        val type = obj.optString("type", "").trim()
        val turnId = obj.optLong("turn_id", 0L)
        when (type) {
            "ready" -> {
                val ttsOk = obj.optBoolean("tts_configured", true)
                synchronized(voiceWsLock) {
                    if (voiceWs === webSocket) {
                        voiceWsReady = true
                        voiceWsTtsConfigured = ttsOk
                        activeWsTurnServerId = 0L
                        voiceWsReadyLatch?.countDown()
                    }
                }
            }
            "asr_final" -> {
                if (turnId > activeWsTurnServerId) {
                    activeWsTurnServerId = turnId
                }
            }
            "assistant_tool" -> {
                val curGen = activeWsTurnSpeechGen
                if (curGen < 0L || curGen != speechGen.get()) return
                if (activeWsTurnServerId > 0L && turnId < activeWsTurnServerId) return
                val label = obj.optString("label", "").trim().ifBlank {
                    obj.optString("name", "").trim()
                }
                if (label.isNotEmpty()) {
                    _state.update { it.copy(activeToolNote = label) }
                    pushToolTrace(label, running = true)
                }
            }
            "assistant_delta" -> {
                val curGen = activeWsTurnSpeechGen
                if (curGen < 0L || curGen != speechGen.get()) return
                if (activeWsTurnServerId > 0L && turnId < activeWsTurnServerId) return
                val delta = obj.optString("text", "")
                if (delta.isNotEmpty()) {
                    activeWsTurnHadDelta = true
                    val builder = activeWsTurnBuilder
                    val snap = if (builder != null) {
                        synchronized(builder) {
                            builder.append(delta)
                            builder.toString()
                        }
                    } else {
                        delta
                    }
                    _state.update {
                        it.copy(
                            streamingReply = snap,
                            activeToolNote = "",
                            lastInteractionMs = System.currentTimeMillis(),
                        )
                    }
                }
            }
            "assistant_done" -> {
                val curGen = activeWsTurnSpeechGen
                if (curGen < 0L || curGen != speechGen.get()) return
                if (activeWsTurnServerId > 0L && turnId < activeWsTurnServerId) return
                val full = obj.optString("text", "").trim()
                val builder = activeWsTurnBuilder
                if (builder != null && full.isNotEmpty()) {
                    synchronized(builder) {
                        if (builder.isEmpty()) builder.append(full)
                    }
                }
                finishRunningToolTraces(ok = true)
                _state.update {
                    it.copy(
                        streamingReply = full.ifBlank { it.streamingReply },
                        activeToolNote = "",
                        lastInteractionMs = System.currentTimeMillis(),
                    )
                }
                activeWsTurnDoneLatch?.countDown()
            }
            "tts_chunk_meta" -> {
                pendingWsAudioMeta = PendingWsAudioMeta(
                    turnId = turnId,
                    sampleRate = obj.optInt("sample_rate", 24_000),
                    mime = obj.optString("mime", "audio/pcm"),
                )
            }
            "tts_done" -> {
                val curGen = activeWsTurnSpeechGen
                if (curGen >= 0L && curGen == speechGen.get()) {
                    activeWsTurnAudioStartLatch?.countDown()
                    pcmStreamQueue.offer(
                        PcmStreamPacket(
                            gen = curGen,
                            sampleRate = 24_000,
                            pcm = ByteArray(0),
                            endOfTurn = true,
                        ),
                    )
                }
            }
            "error" -> {
                val curGen = activeWsTurnSpeechGen
                if (curGen < 0L || curGen != speechGen.get()) return
                val code = obj.optString("code", "")
                if (code == "tts_synthesis_failed" || code == "tts_not_configured" || code == "tts_config_error") {
                    activeWsTurnTtsFailed = true
                    activeWsTurnAudioStartLatch?.countDown()
                    return
                }
                val msg = obj.optString("message", "").trim()
                if (msg.isNotEmpty()) {
                    activeWsTurnError = msg
                }
                activeWsTurnDoneLatch?.countDown()
                activeWsTurnAudioStartLatch?.countDown()
            }
        }
    }

    private fun streamAstmoraVoiceSession(agentId: String, userText: String) {
        val gen = speechGen.incrementAndGet()
        speechQueue.clear()
        pcmStreamQueue.clear()
        pendingWsAudioMeta = null
        _state.update {
            it.copy(
                phase = RobotVoicePhase.Thinking,
                streamingReply = "",
                activeToolNote = "",
                lastInteractionMs = System.currentTimeMillis(),
            )
        }

        activeRequestJob = scope.launch {
            val connected = ensureVoiceSessionConnected(agentId, waitMs = 1_400L)
            if (!isActive || gen != speechGen.get()) return@launch
            if (!connected) {
                streamAstmoraAgentChat(agentId, userText)
                return@launch
            }

            val builder = StringBuilder()
            val doneLatch = CountDownLatch(1)
            val audioStartLatch = CountDownLatch(1)
            activeWsTurnSpeechGen = gen
            activeWsTurnBuilder = builder
            activeWsTurnDoneLatch = doneLatch
            activeWsTurnAudioStartLatch = audioStartLatch
            activeWsTurnError = ""
            activeWsTurnHadDelta = false
            activeWsTurnQueuedAudio = false
            activeWsTurnTtsFailed = false

            val payload = JSONObject()
                .put("type", "text_input")
                .put("text", userText)
                .toString()
            if (!sendVoiceWsJson(payload)) {
                closeVoiceWs()
                streamAstmoraAgentChat(agentId, userText)
                return@launch
            }

            runCatching { doneLatch.await(45, TimeUnit.SECONDS) }
            if (!isActive || gen != speechGen.get()) return@launch

            val finalReply = synchronized(builder) { builder.toString().trim() }
            val errMsg = activeWsTurnError.trim()

            if (finalReply.isEmpty() && !activeWsTurnHadDelta) {
                if (errMsg.isNotEmpty() && !errMsg.contains("404")) {
                    closeVoiceWs()
                }
                streamAstmoraAgentChat(agentId, userText)
                return@launch
            }

            finishRunningToolTraces(ok = errMsg.isEmpty())
            _state.update { it.copy(activeToolNote = "") }
            if (finalReply.isNotEmpty()) {
                appendTurn(isUser = false, text = finalReply, ok = true)
                _state.update { st ->
                    st.copy(
                        streamingReply = finalReply,
                        phase = if (st.ttsMuted) RobotVoicePhase.Idle else st.phase,
                        lastInteractionMs = System.currentTimeMillis(),
                    )
                }
                // Wait for WS /api/voice/session's streaming TTS first chunk (normally ~250-500ms)
                // instead of firing a duplicate competing HTTP /api/audio/speech request on the same turn.
                if (!_state.value.ttsMuted && voiceWsTtsConfigured && !activeWsTurnQueuedAudio && !activeWsTurnTtsFailed) {
                    runCatching { audioStartLatch.await(2_500L, TimeUnit.MILLISECONDS) }
                }
                if (!isActive || gen != speechGen.get()) return@launch
                if (shouldFallbackToHttpTts(
                        ttsMuted = _state.value.ttsMuted,
                        wsTtsConfigured = voiceWsTtsConfigured,
                        wsQueuedAudio = activeWsTurnQueuedAudio,
                        wsTtsFailed = activeWsTurnTtsFailed,
                    )
                ) {
                    enqueueSpeech(gen, finalReply)
                }
                _state.update { st ->
                    st.copy(
                        phase = if (st.ttsMuted || (!activeWsTurnQueuedAudio && speechQueue.isEmpty() && st.phase == RobotVoicePhase.Thinking)) {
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

    private fun streamAstmoraAgentChat(agentId: String, userText: String) {
        val gen = speechGen.incrementAndGet()
        speechQueue.clear()
        pcmStreamQueue.clear()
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
            var emittedFirstClause = false
            var streamFailedMsg = ""
            var targetAgent = agentId
            val voiceTaggedMessage = if (userText.startsWith("[语音]")) userText else "[语音] $userText"
            var result = WorkbenchApi.chat(
                agent = targetAgent,
                session = "main",
                message = voiceTaggedMessage,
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
                            for (sentence in extractCompleteSentences(pendingSpeech, isFirstClause = !emittedFirstClause)) {
                                emittedFirstClause = true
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
                    message = voiceTaggedMessage,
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
                                for (sentence in extractCompleteSentences(pendingSpeech, isFirstClause = !emittedFirstClause)) {
                                    emittedFirstClause = true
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
        pcmStreamQueue.clear()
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
            var emittedFirstClause = false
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
                                // Early clause-level TTS jump-start!
                                val readySentences = extractCompleteSentences(
                                    pendingSpeech,
                                    isFirstClause = !emittedFirstClause,
                                )
                                for (sentence in readySentences) {
                                    emittedFirstClause = true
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
                    if (gen != speechGen.get() || disposed.get()) return@use true

                    val buf = ByteArray(4096)
                    var pendingOdd: Byte? = null
                    var totalWrittenBytes = 0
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
                            while (pos < total && gen == speechGen.get() && !disposed.get() && !_state.value.ttsMuted) {
                                val chunk = min(3840, total - pos)
                                val written = writePcmBlocking(gen, rate, pcm, pos, chunk)
                                if (written <= 0) break
                                totalWrittenBytes += written
                                pos += written
                            }
                        }
                    }
                    totalWrittenBytes > 0 || gen != speechGen.get() || disposed.get() || _state.value.ttsMuted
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

    private fun buildVoiceAudioAttributes(): AudioAttributes =
        AudioAttributes.Builder()
            // Always route robot speech through STREAM_MUSIC (USAGE_MEDIA + CONTENT_TYPE_SPEECH)
            // instead of USAGE_ASSISTANT (STREAM_ASSISTANT), which on ColorOS/OEM ROMs has an
            // independent hidden volume slider that defaults to 0 on speaker or mutes silently.
            .setUsage(AudioAttributes.USAGE_MEDIA)
            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
            .build()

    private fun requestTransientVoiceFocus() {
        val am = audioManager ?: return
        synchronized(audioFocusLock) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                if (activeAudioFocusRequest != null) return
                val req = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK)
                    .setAudioAttributes(buildVoiceAudioAttributes())
                    .setAcceptsDelayedFocusGain(false)
                    .setOnAudioFocusChangeListener { }
                    .build()
                runCatching { am.requestAudioFocus(req) }
                activeAudioFocusRequest = req
            } else {
                if (legacyAudioFocusHeld) return
                @Suppress("DEPRECATION")
                runCatching {
                    am.requestAudioFocus(
                        null,
                        AudioManager.STREAM_MUSIC,
                        AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK,
                    )
                }
                legacyAudioFocusHeld = true
            }
        }
    }

    private fun abandonTransientVoiceFocus() {
        val am = audioManager ?: return
        synchronized(audioFocusLock) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                activeAudioFocusRequest?.let { req ->
                    runCatching { am.abandonAudioFocusRequest(req) }
                }
                activeAudioFocusRequest = null
            } else if (legacyAudioFocusHeld) {
                @Suppress("DEPRECATION")
                runCatching { am.abandonAudioFocus(null) }
                legacyAudioFocusHeld = false
            }
        }
    }

    private fun createFreshAudioTrack(sampleRate: Int): AudioTrack? {
        val minBuf = AudioTrack.getMinBufferSize(
            sampleRate,
            AudioFormat.CHANNEL_OUT_MONO,
            AudioFormat.ENCODING_PCM_16BIT,
        ).coerceAtLeast(4096)
        val targetBuf = maxOf(minBuf * 2, sampleRate * 2 * 160 / 1000) // ~160ms smooth buffer for Speaker & BT A2DP
        val created = runCatching {
            AudioTrack.Builder()
                .setAudioAttributes(buildVoiceAudioAttributes())
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(sampleRate)
                        .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                        .build(),
                )
                .setBufferSizeInBytes(targetBuf)
                .setTransferMode(AudioTrack.MODE_STREAM)
                .build()
        }.getOrNull() ?: return null
        if (created.state != AudioTrack.STATE_INITIALIZED) {
            runCatching { created.release() }
            return null
        }
        runCatching { created.setVolume(AudioTrack.getMaxVolume()) }
        return created
    }

    private fun ensureAudioTrack(gen: Long, sampleRate: Int, forceRecreate: Boolean = false): AudioTrack? {
        if (!forceRecreate) {
            val existing = audioTrack
            if (existing != null &&
                audioTrackOwnerGen == gen &&
                audioTrackSampleRate == sampleRate &&
                existing.state == AudioTrack.STATE_INITIALIZED
            ) {
                return existing
            }
        }
        val wl = audioTrackRwLock.writeLock()
        wl.lock()
        try {
            val existing = audioTrack
            if (!forceRecreate &&
                existing != null &&
                audioTrackOwnerGen == gen &&
                audioTrackSampleRate == sampleRate &&
                existing.state == AudioTrack.STATE_INITIALIZED
            ) {
                return existing
            }
            if (existing != null) {
                runCatching { existing.pause() }
                runCatching { existing.flush() }
                runCatching { existing.stop() }
                runCatching { existing.release() }
                audioTrack = null
                audioTrackSampleRate = 0
                audioTrackOwnerGen = -1L
            }
            val created = createFreshAudioTrack(sampleRate) ?: return null
            audioTrack = created
            audioTrackSampleRate = sampleRate
            audioTrackOwnerGen = gen
            return created
        } finally {
            wl.unlock()
        }
    }

    private fun writePcmBlocking(
        gen: Long,
        sampleRate: Int,
        pcm: ByteArray,
        offset: Int,
        length: Int,
    ): Int {
        repeat(2) { attempt ->
            if (disposed.get() || gen != speechGen.get() || _state.value.ttsMuted) return -1
            val track = ensureAudioTrack(gen, sampleRate, forceRecreate = attempt > 0) ?: return -1
            val rl = audioTrackRwLock.readLock()
            rl.lock()
            val written = try {
                if (audioTrack !== track || disposed.get() || gen != speechGen.get() || _state.value.ttsMuted) {
                    -1
                } else {
                    if (track.playState != AudioTrack.PLAYSTATE_PLAYING) {
                        requestTransientVoiceFocus()
                        runCatching { track.play() }
                    }
                    runCatching {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
                            track.write(pcm, offset, length, AudioTrack.WRITE_BLOCKING)
                        } else {
                            track.write(pcm, offset, length)
                        }
                    }.getOrDefault(-1)
                }
            } finally {
                rl.unlock()
            }
            if (written > 0) return written
            if (disposed.get() || gen != speechGen.get() || _state.value.ttsMuted) return -1
            Log.w(TAG, "AudioTrack.write returned $written on attempt ${attempt + 1}, recreating fresh track")
        }
        return -1
    }

    private fun drainAndReleaseAudioTrack(gen: Long) {
        // Let the ~160ms hardware/Bluetooth A2DP buffer finish playing the last syllable cleanly,
        // while staying instantly interruptible if a new turn or barge-in arrives.
        var waitedMs = 0L
        while (waitedMs < 220L) {
            if (disposed.get() || gen != speechGen.get() || pcmStreamQueue.isNotEmpty() || speechQueue.isNotEmpty()) {
                return
            }
            try {
                Thread.sleep(30L)
            } catch (_: InterruptedException) {
                return
            }
            waitedMs += 30L
        }
        if (disposed.get() || gen != speechGen.get() || pcmStreamQueue.isNotEmpty() || speechQueue.isNotEmpty()) {
            return
        }
        releaseAudioTrack(expectedTrack = audioTrack)
    }

    private fun releaseAudioTrack(expectedTrack: AudioTrack? = null) {
        val wl = audioTrackRwLock.writeLock()
        wl.lock()
        try {
            val cur = audioTrack
            if (cur != null && (expectedTrack == null || cur === expectedTrack)) {
                runCatching {
                    if (cur.playState == AudioTrack.PLAYSTATE_PLAYING) {
                        cur.pause()
                    }
                    cur.flush()
                    cur.stop()
                }
                runCatching { cur.release() }
                audioTrack = null
                audioTrackSampleRate = 0
                audioTrackOwnerGen = -1L
                abandonTransientVoiceFocus()
            }
        } finally {
            wl.unlock()
        }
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
        closeVoiceWs()
        speechWorker.interrupt()
        pcmStreamWorker.interrupt()
        releaseAudioTrack()
        mainHandler.post {
            destroyRecognizerOnMain()
            runCatching { androidTts?.shutdown() }
            androidTts = null
        }
    }

    companion object {
        private const val TAG = "AstmoraRobotVoice"
        private const val CONTINUOUS_CAPTURE_RATE = 16_000
        private const val CONTINUOUS_FRAME_MS = 40
        private const val CONTINUOUS_FRAME_BYTES = CONTINUOUS_CAPTURE_RATE * 2 * CONTINUOUS_FRAME_MS / 1000 // 1280B
        private const val CONTINUOUS_IDLE_TIMEOUT_MS = 60_000L

        private val END_CONTINUOUS_COMMANDS = setOf(
            "退下",
            "退下吧",
            "行了退下",
            "好了退下",
            "你可以退下了",
            "先退下",
            "挂断",
            "挂了吧",
            "先挂了",
            "拜拜",
            "再见",
            "先这样",
            "先这样吧",
            "没事了",
            "不用了",
            "不需要了",
            "闭麦",
            "结束对话",
            "停止对话",
            "退出连续对话",
            "关闭连续对话",
            "停止连续对话",
        )

        internal fun isEndContinuousVoiceCommand(raw: String): Boolean {
            val clean = raw.trim()
                .replace(Regex("[，,。.？?!！、~～\\s；;]+"), "")
                .lowercase(Locale.ROOT)
            if (clean.isEmpty()) return false
            return clean in END_CONTINUOUS_COMMANDS
        }

        internal fun shouldFallbackToHttpTts(
            ttsMuted: Boolean,
            wsTtsConfigured: Boolean,
            wsQueuedAudio: Boolean,
            wsTtsFailed: Boolean,
        ): Boolean {
            if (ttsMuted || wsQueuedAudio) return false
            return !wsTtsConfigured || wsTtsFailed || !wsQueuedAudio
        }

        internal fun buildHubVoiceSessionWsUrl(
            baseUrl: String,
            deviceToken: String,
            agentId: String,
            sessionId: String = "main",
            language: String = "zh",
            continuous: Boolean = false,
        ): String {
            val cleanBase = baseUrl.trim().trimEnd('/')
            val wsOrigin = when {
                cleanBase.startsWith("https://", ignoreCase = true) -> "wss://" + cleanBase.substring(8)
                cleanBase.startsWith("http://", ignoreCase = true) -> "ws://" + cleanBase.substring(7)
                cleanBase.startsWith("wss://", ignoreCase = true) ||
                    cleanBase.startsWith("ws://", ignoreCase = true) -> cleanBase
                else -> "ws://$cleanBase"
            }
            val params = buildList {
                if (deviceToken.isNotBlank()) {
                    add("token=${URLEncoder.encode(deviceToken.trim(), "UTF-8")}")
                }
                add("agent_id=${URLEncoder.encode(agentId.trim().ifEmpty { "intelligence-hub" }, "UTF-8")}")
                add("session_id=${URLEncoder.encode(sessionId.trim().ifEmpty { "main" }, "UTF-8")}")
                add("tts_format=pcm")
                if (language.isNotBlank()) {
                    add("language=${URLEncoder.encode(language.trim(), "UTF-8")}")
                }
                if (continuous) {
                    add("continuous=true")
                }
                add("defer_actions=true")
            }
            return "$wsOrigin/api/voice/session?${params.joinToString("&")}"
        }

        internal fun computeRawPcm16Rms(pcm: ByteArray, length: Int): Float {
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
            return if (samples == 0) 0f else sqrt(sumSq / samples).toFloat().coerceIn(0f, 1f)
        }

        internal fun stripWavHeaderIfPresent(raw: ByteArray): ByteArray {
            if (raw.size >= 44 &&
                raw[0] == 'R'.code.toByte() &&
                raw[1] == 'I'.code.toByte() &&
                raw[2] == 'F'.code.toByte() &&
                raw[3] == 'F'.code.toByte()
            ) {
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
            return raw
        }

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
            if (hasPartialText && spokenMs >= 500L && silenceMs >= 580L) {
                return VoiceTurnVadDecision.FinishAndRecognize
            }
            if (!hasPartialText && spokenMs >= 750L && silenceMs >= 880L) {
                return VoiceTurnVadDecision.FinishAndRecognize
            }
            return VoiceTurnVadDecision.KeepListening
        }

        internal fun resolveInstantLocalDeviceReply(
            input: String,
            nowMs: Long,
            batteryPercent: Int,
            isCharging: Boolean,
        ): String? {
            val clean = input.trim()
                .replace(Regex("[，,。.？?!！、~～\\s]+"), "")
                .lowercase(Locale.ROOT)
            if (clean.isEmpty() || clean.length > 14) return null
            val stripped = clean
                .removePrefix("你好")
                .removePrefix("请问")
                .removePrefix("帮我看下")
                .removePrefix("帮我看一下")
                .removePrefix("手机")
                .removePrefix("当前")
                .removeSuffix("啊")
                .removeSuffix("呀")
                .removeSuffix("呢")
                .removeSuffix("嘛")
                .removeSuffix("了")
            return when {
                clean in setOf("你好", "hi", "hello", "嗨", "哈喽", "在吗", "在不在", "astmora") ->
                    "我在呢，你说。"
                clean in setOf("谢谢", "多谢", "感谢", "辛苦了", "谢谢你") ->
                    "不客气，随时叫我。"
                stripped in setOf("现在几点", "几点", "几点钟", "现在几点钟", "现在时间", "当前时间", "报时") -> {
                    val t = SimpleDateFormat("H点mm分", Locale.CHINA).format(Date(nowMs))
                    "现在是 $t。"
                }
                stripped in setOf("今天几号", "今天是几号", "今天日期", "今天星期几", "今天是星期几", "今天周几", "今天是周几") -> {
                    val d = SimpleDateFormat("M月d日 EEEE", Locale.CHINA).format(Date(nowMs))
                    "今天是 $d。"
                }
                stripped in setOf("电量", "电量多少", "还有多少电", "剩多少电", "手机电量", "当前电量") -> {
                    if (batteryPercent >= 0) {
                        val suffix = if (isCharging) "，正在充电" else ""
                        "当前电量 ${batteryPercent}%$suffix。"
                    } else {
                        null
                    }
                }
                else -> null
            }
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

        internal fun extractCompleteSentences(
            buffer: StringBuilder,
            isFirstClause: Boolean = false,
        ): List<String> {
            val out = ArrayList<String>()
            var first = isFirstClause
            while (true) {
                var splitIdx = -1
                var lastSoftIdx = -1
                val minStrong = if (first) 8 else 10
                val minSoft = 24
                val softTrigger = if (first) 52 else 64
                for (i in 0 until buffer.length) {
                    val ch = buffer[i]
                    if (ch == '。' || ch == '！' || ch == '？' || ch == '!' || ch == '?' || ch == '；' || ch == ';' || ch == '\n') {
                        if (i + 1 >= minStrong || ch == '\n') {
                            splitIdx = i
                            break
                        }
                    } else if (ch == '，' || ch == '、' || ch == '：' || ch == ',' || ch == ':') {
                        if (i + 1 >= minSoft) {
                            lastSoftIdx = i
                        }
                    }
                }
                if (splitIdx < 0 && buffer.length >= softTrigger && lastSoftIdx >= 0) {
                    splitIdx = lastSoftIdx
                }
                if (splitIdx < 0) break
                val sentence = buffer.substring(0, splitIdx + 1).trim()
                buffer.delete(0, splitIdx + 1)
                if (sentence.length >= 2) {
                    out.add(sentence)
                    first = false
                }
            }
            return out
        }

        internal fun computePcm16Rms(pcm: ByteArray, length: Int): Float =
            computePcm16RmsRange(pcm, 0, length)

        internal fun computePcm16RmsRange(pcm: ByteArray, offset: Int, length: Int): Float {
            val start = offset.coerceIn(0, pcm.size)
            val validBytes = length.coerceAtMost(pcm.size - start) and 1.inv()
            if (validBytes <= 0) return 0f
            var sumSq = 0.0
            var samples = 0
            var i = start
            val end = start + validBytes
            while (i < end) {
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
