package ai.astmora.workbench

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.json.put
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONObject as OrgJsonObject
import java.net.URLEncoder
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.min

internal enum class MeshLiveMode(
    val wireValue: String,
    val label: String,
    val hint: String,
) {
    Background("background", "隔离屏", "多智能体常驻隔离屏，不抢主屏键鼠"),
    Drive("drive", "主屏幕", "直接操控物理主屏幕（高危操作需确认）");

    companion object {
        fun fromWire(raw: String?): MeshLiveMode = when (raw?.trim()?.lowercase()) {
            "drive", "main" -> Drive
            else -> Background
        }
    }
}

internal enum class MeshVoiceListeningPhase {
    Idle,
    Listening,
    Finalizing,
    Thinking,
    Speaking,
}

internal data class MeshLiveConfirmRequest(
    val confirmId: String,
    val deviceId: String,
    val category: String,
    val summary: String,
    val command: String,
    val timeoutSecs: Long,
    val expiresAtMs: Long,
)

internal data class MeshLiveFeedItem(
    val id: Long,
    val role: String,
    val text: String,
    val ok: Boolean = true,
    val elapsedMs: Long? = null,
)

internal data class MeshLiveUiState(
    val wsConnected: Boolean = false,
    val activeBaseUrl: String = "",
    val targetDeviceId: String = "local",
    val targetDeviceName: String = "本机",
    val targetIsPhone: Boolean = false,
    val mode: MeshLiveMode = MeshLiveMode.Background,
    val humanTakeover: Boolean = false,
    val busy: Boolean = false,
    val statusText: String = "",
    val voicePhase: MeshVoiceListeningPhase = MeshVoiceListeningPhase.Idle,
    val rmsLevel: Float = 0f,
    val partialTranscript: String = "",
    val ttsEnabled: Boolean = true,
    val pendingConfirms: List<MeshLiveConfirmRequest> = emptyList(),
    val feed: List<MeshLiveFeedItem> = emptyList(),
    val lastError: String = "",
)

internal sealed interface MeshLiveServerEvent {
    data class Init(
        val deviceId: String,
        val mode: MeshLiveMode,
        val humanTakeover: Boolean,
        val pendingConfirms: List<MeshLiveConfirmRequest>,
    ) : MeshLiveServerEvent

    data class StateChanged(
        val mode: MeshLiveMode,
        val humanTakeover: Boolean,
    ) : MeshLiveServerEvent

    data class ConfirmRequested(val confirm: MeshLiveConfirmRequest) : MeshLiveServerEvent
    data class ConfirmResolved(val confirmId: String) : MeshLiveServerEvent

    data class PlannerEvent(
        val eventType: String,
        val message: String,
        val line: String,
        val index: Int,
        val ok: Boolean,
        val elapsedMs: Long?,
    ) : MeshLiveServerEvent

    data class CommandResult(
        val ok: Boolean,
        val error: String,
        val source: String,
        val reply: String,
        val summary: String,
        val executedLines: Int?,
        val dryRun: Boolean,
        val totalMs: Long?,
        val targetDeviceId: String,
        val targetDeviceName: String,
        val targetSwitched: Boolean,
    ) : MeshLiveServerEvent
}

internal object MeshLiveProtocol {
    private val json = Json { ignoreUnknownKeys = true; isLenient = true }

    fun resolveTargetKey(deviceId: String, deviceName: String, overrideBaseUrl: String): String {
        val cleanId = deviceId.trim()
        val cleanName = deviceName.trim()
        val hasDirectOverride = overrideBaseUrl.trim().isNotBlank()
        if (hasDirectOverride && (cleanId.isEmpty() || cleanId.equals("local", ignoreCase = true)) && cleanName.isNotEmpty()) {
            return cleanName
        }
        if (cleanId.isNotEmpty()) return cleanId
        if (cleanName.isNotEmpty()) return cleanName
        return "local"
    }

    fun resolveOrderedHubUrls(
        activeBaseUrl: String,
        candidateBaseUrls: List<String>,
        overrideBaseUrl: String,
    ): List<String> {
        val seen = LinkedHashSet<String>()
        fun addNormalized(raw: String) {
            val norm = (normalizeServerBaseUrl(raw) ?: raw.trim().trimEnd('/')).trim()
            if (norm.startsWith("http://", ignoreCase = true) || norm.startsWith("https://", ignoreCase = true)) {
                seen.add(norm)
            }
        }
        addNormalized(activeBaseUrl)
        candidateBaseUrls.forEach(::addNormalized)
        addNormalized(overrideBaseUrl)
        return seen.toList()
    }

    fun buildLiveWsUrl(baseUrl: String, deviceKey: String, token: String): String {
        val norm = (normalizeServerBaseUrl(baseUrl) ?: baseUrl.trim().trimEnd('/')).trim()
        val wsOrigin = when {
            norm.startsWith("https://", ignoreCase = true) -> "wss://" + norm.substring(8)
            norm.startsWith("http://", ignoreCase = true) -> "ws://" + norm.substring(7)
            norm.startsWith("wss://", ignoreCase = true) || norm.startsWith("ws://", ignoreCase = true) -> norm
            else -> "ws://$norm"
        }.trimEnd('/')
        val effectiveDev = deviceKey.trim().ifEmpty { "local" }
        val params = buildList {
            add("device_id=${URLEncoder.encode(effectiveDev, "UTF-8")}")
            if (token.isNotBlank()) {
                add("token=${URLEncoder.encode(token.trim(), "UTF-8")}")
            }
        }
        return "$wsOrigin/api/live-control/ws?${params.joinToString("&")}"
    }

    fun buildCommandPayloadJson(
        text: String,
        mode: MeshLiveMode,
        displayId: Int = 0,
    ): String = buildJsonObject {
        put("type", "command")
        put("text", text)
        put("display_id", displayId)
        if (mode == MeshLiveMode.Background) {
            put("display", "@virtual")
        }
    }.toString()

    fun buildHttpCommandPayloadJson(
        deviceId: String,
        text: String,
        mode: MeshLiveMode,
    ): String = buildJsonObject {
        put("device_id", deviceId)
        put("text", text)
        put("allow_confirm", true)
        if (mode == MeshLiveMode.Background) {
            put("display", "@virtual")
        }
    }.toString()

    fun parseLiveWsFrame(rawText: String): List<MeshLiveServerEvent> {
        val obj = runCatching { json.parseToJsonElement(rawText) as? JsonObject }.getOrNull() ?: return emptyList()
        return when (obj.str("type")) {
            "init" -> {
                val cs = obj["controlState"] as? JsonObject
                val mode = MeshLiveMode.fromWire(cs?.str("control_mode"))
                val takeover = cs?.bool("human_takeover", false) ?: false
                val confirms = parseConfirmArray(obj["pendingConfirms"])
                listOf(
                    MeshLiveServerEvent.Init(
                        deviceId = obj.str("device_id"),
                        mode = mode,
                        humanTakeover = takeover,
                        pendingConfirms = confirms,
                    ),
                )
            }
            "takeover_changed", "mode_changed", "state" -> {
                val cs = (obj["controlState"] as? JsonObject) ?: obj
                listOf(
                    MeshLiveServerEvent.StateChanged(
                        mode = MeshLiveMode.fromWire(cs.str("control_mode")),
                        humanTakeover = cs.bool("human_takeover", false),
                    ),
                )
            }
            "confirm_request" -> {
                val cObj = (obj["confirm"] as? JsonObject) ?: return emptyList()
                val req = parseConfirmObject(cObj) ?: return emptyList()
                listOf(MeshLiveServerEvent.ConfirmRequested(req))
            }
            "confirm_resolved" -> {
                val resObj = obj["resolution"] as? JsonObject
                val cid = resObj?.str("confirm_id")?.ifBlank { null } ?: obj.str("confirm_id")
                if (cid.isBlank()) emptyList() else listOf(MeshLiveServerEvent.ConfirmResolved(cid))
            }
            "planner_event" -> {
                val ev = (obj["event"] as? JsonObject) ?: return emptyList()
                val evType = ev.str("type")
                val msg = ev.str("message")
                val line = ev.str("line")
                val idx = (ev["index"] as? JsonPrimitive)?.intOrNull ?: 0
                val ok = ev.bool("ok", true)
                val elapsed = (ev["elapsed_ms"] as? JsonPrimitive)?.longOrNull
                listOf(
                    MeshLiveServerEvent.PlannerEvent(
                        eventType = evType,
                        message = msg,
                        line = line,
                        index = idx,
                        ok = ok,
                        elapsedMs = elapsed,
                    ),
                )
            }
            "command_result" -> {
                val ok = obj.bool("ok", false)
                val error = obj.str("error")
                val res = obj["result"] as? JsonObject
                val source = res?.str("source").orEmpty()
                val reply = res?.str("reply").orEmpty()
                val summary = res?.str("summary").orEmpty()
                val executedLines = (res?.get("executed_lines") as? JsonPrimitive)?.intOrNull
                val steps = res?.get("steps") as? JsonArray
                val firstStep = steps?.firstOrNull() as? JsonObject
                val dryRun = firstStep?.bool("dry_run", false) ?: false
                val clocks = res?.get("clocks") as? JsonObject
                val totalMs = (clocks?.get("total_ms") as? JsonPrimitive)?.longOrNull
                val targetDeviceId = res?.str("target_device_id").orEmpty()
                    .ifBlank { obj.str("device_id") }
                val targetDeviceName = res?.str("target_device_name").orEmpty()
                val targetSwitched = res?.bool("target_switched", false) ?: false
                listOf(
                    MeshLiveServerEvent.CommandResult(
                        ok = ok,
                        error = error,
                        source = source,
                        reply = reply,
                        summary = summary,
                        executedLines = executedLines,
                        dryRun = dryRun,
                        totalMs = totalMs,
                        targetDeviceId = targetDeviceId,
                        targetDeviceName = targetDeviceName,
                        targetSwitched = targetSwitched,
                    ),
                )
            }
            else -> emptyList()
        }
    }

    fun summarizeCommandResult(ev: MeshLiveServerEvent.CommandResult): String {
        if (!ev.ok) {
            return ev.error.ifBlank { "执行未成功" }
        }
        val base = ev.reply.ifBlank { ev.summary }.ifBlank {
            when {
                ev.executedLines != null -> "已完成 ${ev.executedLines} 步流式指令"
                ev.source == "instant" -> "瞬时指令已执行"
                else -> "指令执行完成"
            }
        }
        return if (ev.targetSwitched && ev.targetDeviceName.isNotBlank() && !base.startsWith("[→")) {
            "[→ ${ev.targetDeviceName}] $base"
        } else {
            base
        }
    }

    fun prepareTtsText(raw: String): String {
        var clean = raw.trim()
        if (clean.startsWith("[→ ")) {
            val endIdx = clean.indexOf("] ")
            if (endIdx > 0 && endIdx + 2 < clean.length) {
                clean = clean.substring(endIdx + 2).trim()
            }
        }
        val timingIdx = clean.lastIndexOf(" · ")
        if (timingIdx > 0) {
            val tail = clean.substring(timingIdx + 3).trim()
            if (tail.endsWith("ms") && tail.dropLast(2).all { it.isDigit() }) {
                clean = clean.substring(0, timingIdx).trim()
            }
        }
        clean = clean
            .replace('`', ' ')
            .replace('*', ' ')
            .replace('#', ' ')
            .replace('~', ' ')
            .replace(Regex("\\s+"), " ")
            .trim()
        return if (clean.length > 110) clean.substring(0, 110) else clean
    }

    private fun parseConfirmArray(elem: JsonElement?): List<MeshLiveConfirmRequest> {
        val arr = elem as? JsonArray ?: return emptyList()
        return arr.mapNotNull { item -> parseConfirmObject(item.jsonObjectOrNull() ?: return@mapNotNull null) }
    }

    private fun parseConfirmObject(obj: JsonObject): MeshLiveConfirmRequest? {
        val cid = obj.str("confirm_id")
        if (cid.isBlank()) return null
        return MeshLiveConfirmRequest(
            confirmId = cid,
            deviceId = obj.str("device_id"),
            category = obj.str("category"),
            summary = obj.str("summary").ifBlank { "高危桌面/设备操作待确认" },
            command = obj.str("command"),
            timeoutSecs = (obj["timeout_secs"] as? JsonPrimitive)?.longOrNull ?: 30L,
            expiresAtMs = (obj["expires_at_ms"] as? JsonPrimitive)?.longOrNull
                ?: (System.currentTimeMillis() + 30_000L),
        )
    }

    private fun JsonElement.jsonObjectOrNull(): JsonObject? = this as? JsonObject
    private fun JsonObject.str(key: String): String =
        (this[key] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty()

    private fun JsonObject.bool(key: String, fallback: Boolean): Boolean =
        (this[key] as? JsonPrimitive)?.booleanOrNull ?: fallback
}

internal class MeshLiveVoiceClient(context: Context) {
    private val appContext = context.applicationContext
    private val mainHandler = Handler(Looper.getMainLooper())
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val ioPool = Executors.newCachedThreadPool()
    private val feedSeq = AtomicLong(1L)
    private val disposed = AtomicBoolean(false)

    private val _state = MutableStateFlow(MeshLiveUiState())
    val state: StateFlow<MeshLiveUiState> = _state.asStateFlow()

    private val jsonMedia = "application/json; charset=utf-8".toMediaType()
    private val wsClient = WorkbenchApi.httpClient.newBuilder()
        .connectTimeout(5, TimeUnit.SECONDS)
        .readTimeout(0, TimeUnit.MILLISECONDS)
        .pingInterval(15, TimeUnit.SECONDS)
        .build()

    private val wsLock = Any()
    private var activeWs: WebSocket? = null
    private var activeWsToken = 0L
    private var reconnectJob: Job? = null
    private var orderedHubUrls: List<String> = emptyList()
    private var hubIdx = 0
    private var overrideBaseUrlHint = ""
    private var initialVirtualModeSynced = false

    private var voiceSession: StreamingVoiceSession? = null
    private var speechDetectedInTurn = false
    private var lastVoiceActivityAtMs = 0L
    private var voiceTurnStartedAtMs = 0L
    private var lastPartialForVad = ""
    private val vadCheckRunnable = object : Runnable {
        override fun run() {
            if (disposed.get()) return
            val session = voiceSession ?: return
            if (_state.value.voicePhase != MeshVoiceListeningPhase.Listening) return
            val now = SystemClock.elapsedRealtime()
            val silenceMs = now - lastVoiceActivityAtMs
            val spokenMs = now - voiceTurnStartedAtMs
            if (speechDetectedInTurn &&
                lastPartialForVad.isNotBlank() &&
                spokenMs >= 900L &&
                silenceMs >= 1050L
            ) {
                stopListeningAndSend(session)
                return
            }
            mainHandler.postDelayed(this, 220L)
        }
    }

    private val ttsGeneration = AtomicLong(0L)
    private val trackLock = Any()
    private var audioTrack: AudioTrack? = null
    private var audioTrackSampleRate = 0

    @Volatile
    var localCommandInterceptor: ((String) -> Boolean)? = null

    fun connect(
        deviceId: String,
        deviceName: String,
        isPhone: Boolean = false,
        overrideBaseUrl: String = "",
    ) {
        if (disposed.get()) return
        ServerEndpointStore.init(appContext)
        overrideBaseUrlHint = overrideBaseUrl.trim()
        val initialKey = MeshLiveProtocol.resolveTargetKey(deviceId, deviceName, overrideBaseUrl)
        val displayName = deviceName.trim().ifBlank { initialKey }
        val activeUrl = ServerEndpointStore.activeBaseUrl(appContext)
        val candidateUrls = ServerEndpointStore.candidateEndpoints(appContext).map { it.baseUrl }
        orderedHubUrls = MeshLiveProtocol.resolveOrderedHubUrls(activeUrl, candidateUrls, overrideBaseUrl)
        hubIdx = 0
        initialVirtualModeSynced = false

        _state.update {
            it.copy(
                targetDeviceId = initialKey,
                targetDeviceName = displayName,
                targetIsPhone = isPhone,
                lastError = "",
            )
        }
        openWebSocketFromCurrentIdx()
    }

    fun refreshEndpointsAndReconnect(force: Boolean = false) {
        if (disposed.get()) return
        ServerEndpointStore.init(appContext)
        val activeUrl = ServerEndpointStore.activeBaseUrl(appContext)
        val candidateUrls = ServerEndpointStore.candidateEndpoints(appContext).map { it.baseUrl }
        val nextUrls = MeshLiveProtocol.resolveOrderedHubUrls(activeUrl, candidateUrls, overrideBaseUrlHint)
        val activeChanged = _state.value.activeBaseUrl.isNotBlank() &&
            !_state.value.activeBaseUrl.equals(activeUrl, ignoreCase = true)
        orderedHubUrls = nextUrls
        if (force || !_state.value.wsConnected || activeChanged) {
            hubIdx = 0
            openWebSocketFromCurrentIdx()
        }
    }

    fun recordLocalAction(commandText: String, replyText: String, ok: Boolean = true) {
        val cmd = commandText.trim()
        val reply = replyText.trim()
        if (cmd.isNotEmpty()) {
            appendFeed(role = "user", text = cmd)
        }
        if (reply.isNotEmpty()) {
            appendFeed(role = if (ok) "hub" else "err", text = reply, ok = ok)
        }
        _state.update {
            it.copy(
                busy = false,
                voicePhase = MeshVoiceListeningPhase.Idle,
                statusText = reply,
                lastError = if (ok) "" else reply,
            )
        }
    }

    fun clearFeed() {
        _state.update {
            it.copy(
                feed = emptyList(),
                lastError = "",
                statusText = "",
            )
        }
    }

    fun switchDevice(
        deviceId: String,
        deviceName: String,
        isPhone: Boolean = false,
    ) {
        if (disposed.get()) return
        val nextId = deviceId.trim().ifBlank { "local" }
        val nextName = deviceName.trim().ifBlank { nextId }
        _state.update {
            it.copy(
                targetDeviceId = nextId,
                targetDeviceName = nextName,
                targetIsPhone = isPhone,
                pendingConfirms = emptyList(),
                statusText = "已切换到 $nextName",
                lastError = "",
            )
        }
        val sent = sendWsJson(
            OrgJsonObject()
                .put("type", "switch_device")
                .put("device_id", nextId),
        )
        if (!sent) {
            openWebSocketFromCurrentIdx()
        }
    }

    fun setMode(mode: MeshLiveMode) {
        _state.update {
            it.copy(
                mode = mode,
                humanTakeover = false,
                statusText = "已切到「${mode.label}」",
            )
        }
        val sent = sendWsJson(
            OrgJsonObject()
                .put("type", "set_mode")
                .put("mode", mode.wireValue),
        )
        if (!sent) {
            scope.launch {
                postJsonToHub(
                    "/api/live-control/mode",
                    OrgJsonObject()
                        .put("device_id", _state.value.targetDeviceId)
                        .put("mode", mode.wireValue),
                )
            }
        }
    }

    fun sendCommand(rawText: String) {
        val text = rawText.trim()
        if (text.isEmpty() || disposed.get()) return
        interruptSpeech()
        if (localCommandInterceptor?.invoke(text) == true) {
            return
        }
        appendFeed(role = "user", text = text)
        _state.update {
            it.copy(
                busy = true,
                statusText = "🧠 正在分析与执行…",
                lastError = "",
                voicePhase = MeshVoiceListeningPhase.Thinking,
            )
        }
        val curMode = _state.value.mode
        val wsPayload = MeshLiveProtocol.buildCommandPayloadJson(text, curMode, displayId = 0)
        val sent = sendWsRaw(wsPayload)
        if (!sent) {
            val httpPayload = MeshLiveProtocol.buildHttpCommandPayloadJson(
                _state.value.targetDeviceId,
                text,
                curMode,
            )
            scope.launch {
                val res = postRawJsonToHub("/api/live-control/command", httpPayload)
                handleHttpCommandResponse(res)
            }
        }
    }

    fun respondConfirm(confirmId: String, allow: Boolean) {
        if (confirmId.isBlank()) return
        _state.update { st ->
            st.copy(pendingConfirms = st.pendingConfirms.filterNot { it.confirmId == confirmId })
        }
        val sent = sendWsJson(
            OrgJsonObject()
                .put("type", "confirm_response")
                .put("confirm_id", confirmId)
                .put("allow", allow),
        )
        if (!sent) {
            scope.launch {
                val encodedId = URLEncoder.encode(confirmId, "UTF-8")
                postJsonToHub(
                    "/api/live-control/confirm/$encodedId",
                    OrgJsonObject()
                        .put("confirm_id", confirmId)
                        .put("allow", allow),
                )
            }
        }
    }

    fun emergencyStop() {
        cancelVoiceSession()
        interruptSpeech()
        _state.update {
            it.copy(
                busy = false,
                humanTakeover = true,
                pendingConfirms = emptyList(),
                voicePhase = MeshVoiceListeningPhase.Idle,
                rmsLevel = 0f,
                partialTranscript = "",
                statusText = "🛑 已紧急停止所有设备操控",
            )
        }
        sendWsJson(
            OrgJsonObject()
                .put("type", "emergency_stop")
                .put("reason", "Android 组网声控急停"),
        )
        scope.launch {
            postJsonToHub(
                "/api/live-control/emergency-stop",
                OrgJsonObject()
                    .put("device_id", _state.value.targetDeviceId)
                    .put("reason", "Android 组网声控急停"),
            )
        }
    }

    fun toggleVoiceListening(context: Context = appContext) {
        if (disposed.get()) return
        val phase = _state.value.voicePhase
        if (phase == MeshVoiceListeningPhase.Listening) {
            stopListeningAndSend(voiceSession)
            return
        }
        if (phase == MeshVoiceListeningPhase.Speaking) {
            interruptSpeech()
        }
        interruptSpeech()
        cancelVoiceSession()

        speechDetectedInTurn = false
        lastPartialForVad = ""
        val now = SystemClock.elapsedRealtime()
        voiceTurnStartedAtMs = now
        lastVoiceActivityAtMs = now

        _state.update {
            it.copy(
                voicePhase = MeshVoiceListeningPhase.Listening,
                rmsLevel = 0.08f,
                partialTranscript = "",
                statusText = "🎙 请直接说出指令…",
                lastError = "",
            )
        }
        mainHandler.removeCallbacks(vadCheckRunnable)
        mainHandler.postDelayed(vadCheckRunnable, 400L)

        val session = StreamingVoiceSession.start(
            context = context,
            language = "zh",
            prompt = "",
            listener = object : StreamingVoiceListener {
                override fun onReady() {
                    if (disposed.get()) return
                    lastVoiceActivityAtMs = SystemClock.elapsedRealtime()
                }

                override fun onRms(level: Float) {
                    if (disposed.get()) return
                    if (_state.value.voicePhase != MeshVoiceListeningPhase.Listening) return
                    if (level >= 0.16f) {
                        speechDetectedInTurn = true
                        lastVoiceActivityAtMs = SystemClock.elapsedRealtime()
                    }
                    _state.update { it.copy(rmsLevel = level) }
                }

                override fun onPartial(text: String) {
                    if (disposed.get()) return
                    if (_state.value.voicePhase != MeshVoiceListeningPhase.Listening) return
                    val clean = text.trim()
                    if (clean.isNotEmpty() && clean != lastPartialForVad) {
                        lastPartialForVad = clean
                        speechDetectedInTurn = true
                        lastVoiceActivityAtMs = SystemClock.elapsedRealtime()
                    }
                    _state.update {
                        it.copy(
                            partialTranscript = clean,
                            statusText = if (clean.isNotEmpty()) "听: $clean" else it.statusText,
                        )
                    }
                }

                override fun onFinalizing() {
                    if (disposed.get()) return
                    mainHandler.removeCallbacks(vadCheckRunnable)
                    _state.update {
                        it.copy(
                            voicePhase = MeshVoiceListeningPhase.Finalizing,
                            rmsLevel = 0f,
                            statusText = "识别收尾中…",
                        )
                    }
                }

                override fun onFinal(text: String) {
                    voiceSession = null
                    mainHandler.removeCallbacks(vadCheckRunnable)
                    if (disposed.get()) return
                    val clean = text.trim()
                    _state.update {
                        it.copy(
                            rmsLevel = 0f,
                            partialTranscript = "",
                        )
                    }
                    if (clean.isEmpty()) {
                        _state.update {
                            it.copy(
                                voicePhase = MeshVoiceListeningPhase.Idle,
                                statusText = "未听到有效指令",
                            )
                        }
                    } else {
                        sendCommand(clean)
                    }
                }

                override fun onUnavailable(reason: String) {
                    voiceSession = null
                    mainHandler.removeCallbacks(vadCheckRunnable)
                    if (disposed.get()) return
                    _state.update {
                        it.copy(
                            voicePhase = MeshVoiceListeningPhase.Idle,
                            rmsLevel = 0f,
                            partialTranscript = "",
                            lastError = reason,
                            statusText = reason,
                        )
                    }
                }

                override fun onError(message: String) {
                    voiceSession = null
                    mainHandler.removeCallbacks(vadCheckRunnable)
                    if (disposed.get()) return
                    _state.update {
                        it.copy(
                            voicePhase = MeshVoiceListeningPhase.Idle,
                            rmsLevel = 0f,
                            partialTranscript = "",
                            lastError = message,
                            statusText = message,
                        )
                    }
                }
            },
        )
        voiceSession = session
    }

    fun setTtsEnabled(enabled: Boolean) {
        if (!enabled) interruptSpeech()
        _state.update { it.copy(ttsEnabled = enabled) }
    }

    fun interruptSpeech() {
        ttsGeneration.incrementAndGet()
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
        if (_state.value.voicePhase == MeshVoiceListeningPhase.Speaking) {
            _state.update { it.copy(voicePhase = MeshVoiceListeningPhase.Idle) }
        }
    }

    fun close() {
        if (!disposed.compareAndSet(false, true)) return
        mainHandler.removeCallbacksAndMessages(null)
        reconnectJob?.cancel()
        cancelVoiceSession()
        interruptSpeech()
        synchronized(trackLock) {
            audioTrack?.let { track ->
                runCatching { track.pause() }
                runCatching { track.flush() }
                runCatching { track.release() }
            }
            audioTrack = null
        }
        synchronized(wsLock) {
            activeWs?.close(1000, "closed")
            activeWs = null
        }
        ioPool.shutdownNow()
        scope.cancel()
    }

    private fun stopListeningAndSend(session: StreamingVoiceSession?) {
        mainHandler.removeCallbacks(vadCheckRunnable)
        val cur = session ?: voiceSession
        if (cur != null) {
            _state.update {
                it.copy(
                    voicePhase = MeshVoiceListeningPhase.Finalizing,
                    rmsLevel = 0f,
                    statusText = "正在识别…",
                )
            }
            cur.finish()
        } else {
            _state.update { it.copy(voicePhase = MeshVoiceListeningPhase.Idle, rmsLevel = 0f) }
        }
    }

    private fun cancelVoiceSession() {
        mainHandler.removeCallbacks(vadCheckRunnable)
        val cur = voiceSession
        voiceSession = null
        cur?.cancel()
    }

    private fun openWebSocketFromCurrentIdx() {
        if (disposed.get()) return
        if (orderedHubUrls.isEmpty()) {
            ServerEndpointStore.init(appContext)
            val activeUrl = ServerEndpointStore.activeBaseUrl(appContext)
            val candidateUrls = ServerEndpointStore.candidateEndpoints(appContext).map { it.baseUrl }
            orderedHubUrls = MeshLiveProtocol.resolveOrderedHubUrls(activeUrl, candidateUrls, overrideBaseUrlHint)
            hubIdx = 0
        }
        val urls = orderedHubUrls
        if (urls.isEmpty()) return
        if (hubIdx >= urls.size) hubIdx = 0
        val base = urls[hubIdx]
        val token = ServerEndpointStore.tokenForUrl(base)
        val devKey = _state.value.targetDeviceId
        val wsUrl = MeshLiveProtocol.buildLiveWsUrl(base, devKey, token)
        val myToken = SystemClock.elapsedRealtimeNanos()

        synchronized(wsLock) {
            activeWs?.close(1000, "reconnect")
            activeWs = null
            activeWsToken = myToken
        }

        val reqBuilder = Request.Builder().url(wsUrl)
        if (token.isNotBlank()) {
            reqBuilder.header("Authorization", "Bearer ${token.trim()}")
        }
        val req = reqBuilder.build()
        val sock = wsClient.newWebSocket(
            req,
            object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    if (disposed.get()) {
                        webSocket.close(1000, "disposed")
                        return
                    }
                    ServerEndpointStore.markSuccess(base)
                    _state.update {
                        it.copy(
                            wsConnected = true,
                            activeBaseUrl = base,
                            lastError = "",
                        )
                    }
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    if (disposed.get()) return
                    val events = MeshLiveProtocol.parseLiveWsFrame(text)
                    events.forEach(::handleServerEvent)
                }

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                    val currentOwner = synchronized(wsLock) {
                        if (activeWs === webSocket && activeWsToken == myToken) {
                            activeWs = null
                            true
                        } else {
                            false
                        }
                    }
                    if (currentOwner && !disposed.get()) {
                        _state.update { it.copy(wsConnected = false) }
                        scheduleReconnect(advanceCandidate = false)
                    }
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    val currentOwner = synchronized(wsLock) {
                        if (activeWs === webSocket && activeWsToken == myToken) {
                            activeWs = null
                            true
                        } else {
                            false
                        }
                    }
                    if (!currentOwner || disposed.get()) return
                    if (base.contains("127.0.0.1") || base.contains("localhost")) {
                        BridgeMeshTunnelHealer.healAsync(appContext) {
                            refreshEndpointsAndReconnect(force = true)
                        }
                    }
                    _state.update {
                        it.copy(
                            wsConnected = false,
                            lastError = t.message?.takeIf { m -> m.isNotBlank() } ?: "Live 通道重连中…",
                        )
                    }
                    scheduleReconnect(advanceCandidate = true)
                }
            },
        )
        synchronized(wsLock) {
            if (!disposed.get()) {
                activeWs = sock
            } else {
                sock.close(1000, "disposed")
            }
        }
    }

    private fun scheduleReconnect(advanceCandidate: Boolean) {
        if (disposed.get()) return
        reconnectJob?.cancel()
        reconnectJob = scope.launch {
            delay(if (advanceCandidate) 450L else 1500L)
            if (!isActive || disposed.get()) return@launch
            ServerEndpointStore.init(appContext)
            val activeUrl = ServerEndpointStore.activeBaseUrl(appContext)
            val candidateUrls = ServerEndpointStore.candidateEndpoints(appContext).map { it.baseUrl }
            val freshUrls = MeshLiveProtocol.resolveOrderedHubUrls(activeUrl, candidateUrls, overrideBaseUrlHint)
            if (freshUrls.isNotEmpty() && freshUrls != orderedHubUrls) {
                orderedHubUrls = freshUrls
                hubIdx = 0
            } else if (advanceCandidate && orderedHubUrls.isNotEmpty()) {
                hubIdx = (hubIdx + 1) % orderedHubUrls.size
            }
            openWebSocketFromCurrentIdx()
        }
    }

    private fun sendWsJson(obj: OrgJsonObject): Boolean = sendWsRaw(obj.toString())

    private fun sendWsRaw(rawJson: String): Boolean {
        val sock = synchronized(wsLock) { activeWs }
        if (sock == null || !_state.value.wsConnected) return false
        return runCatching { sock.send(rawJson) }.getOrDefault(false)
    }

    private fun handleServerEvent(ev: MeshLiveServerEvent) {
        when (ev) {
            is MeshLiveServerEvent.Init -> {
                val shouldAutoSyncVirtual = !initialVirtualModeSynced &&
                    !ev.humanTakeover &&
                    ev.mode != MeshLiveMode.Background
                initialVirtualModeSynced = true
                _state.update { st ->
                    st.copy(
                        targetDeviceId = ev.deviceId.ifBlank { st.targetDeviceId },
                        mode = if (shouldAutoSyncVirtual) MeshLiveMode.Background else ev.mode,
                        humanTakeover = ev.humanTakeover,
                        pendingConfirms = ev.pendingConfirms,
                    )
                }
                if (shouldAutoSyncVirtual) {
                    setMode(MeshLiveMode.Background)
                }
            }
            is MeshLiveServerEvent.StateChanged -> {
                _state.update { st ->
                    st.copy(
                        mode = ev.mode,
                        humanTakeover = ev.humanTakeover,
                    )
                }
            }
            is MeshLiveServerEvent.ConfirmRequested -> {
                _state.update { st ->
                    val merged = st.pendingConfirms.filterNot { it.confirmId == ev.confirm.confirmId } + ev.confirm
                    st.copy(
                        pendingConfirms = merged,
                        statusText = "⚠ 待确认: ${ev.confirm.summary}",
                    )
                }
                speakIfEnabled("需要确认，${ev.confirm.summary}")
            }
            is MeshLiveServerEvent.ConfirmResolved -> {
                _state.update { st ->
                    st.copy(pendingConfirms = st.pendingConfirms.filterNot { it.confirmId == ev.confirmId })
                }
            }
            is MeshLiveServerEvent.PlannerEvent -> {
                val stepText = when (ev.eventType) {
                    "status" -> ev.message
                    "line_planned" -> if (ev.line.isNotBlank()) "规划: ${ev.line}" else ""
                    "line_executed" -> if (ev.line.isNotBlank()) "执行 #${ev.index + 1}: ${ev.line}" else ""
                    else -> ev.message.ifBlank { ev.line }
                }
                if (stepText.isNotBlank()) {
                    appendFeed(role = "step", text = stepText, ok = ev.ok, elapsedMs = ev.elapsedMs)
                    _state.update { it.copy(statusText = stepText) }
                }
            }
            is MeshLiveServerEvent.CommandResult -> {
                val summary = MeshLiveProtocol.summarizeCommandResult(ev)
                val targetName = ev.targetDeviceName.ifBlank { _state.value.targetDeviceName }
                val targetId = if (ev.targetSwitched && ev.targetDeviceId.isNotBlank()) {
                    ev.targetDeviceId
                } else {
                    _state.value.targetDeviceId
                }
                _state.update { st ->
                    st.copy(
                        busy = false,
                        targetDeviceId = targetId,
                        targetDeviceName = if (ev.targetSwitched && ev.targetDeviceName.isNotBlank()) ev.targetDeviceName else targetName,
                        statusText = summary,
                        lastError = if (ev.ok) "" else summary,
                        voicePhase = if (st.voicePhase == MeshVoiceListeningPhase.Thinking) {
                            MeshVoiceListeningPhase.Idle
                        } else {
                            st.voicePhase
                        },
                    )
                }
                appendFeed(
                    role = if (ev.ok) "hub" else "err",
                    text = summary,
                    ok = ev.ok,
                    elapsedMs = ev.totalMs,
                )
                speakIfEnabled(summary)
            }
        }
    }

    private fun handleHttpCommandResponse(respBody: String?) {
        if (respBody.isNullOrBlank()) {
            _state.update {
                it.copy(
                    busy = false,
                    voicePhase = MeshVoiceListeningPhase.Idle,
                    lastError = "未连接到 Astmora 服务",
                    statusText = "未连接到 Astmora 服务",
                )
            }
            appendFeed(role = "err", text = "未连接到 Astmora 服务", ok = false)
            return
        }
        val parsed = runCatching {
            val wrapped = OrgJsonObject(respBody)
            wrapped.put("type", "command_result")
            MeshLiveProtocol.parseLiveWsFrame(wrapped.toString())
        }.getOrDefault(emptyList())
        if (parsed.isNotEmpty()) {
            parsed.forEach(::handleServerEvent)
        } else {
            _state.update { it.copy(busy = false, voicePhase = MeshVoiceListeningPhase.Idle) }
        }
    }

    private fun appendFeed(role: String, text: String, ok: Boolean = true, elapsedMs: Long? = null) {
        val clean = text.trim()
        if (clean.isEmpty()) return
        val item = MeshLiveFeedItem(
            id = feedSeq.getAndIncrement(),
            role = role,
            text = clean,
            ok = ok,
            elapsedMs = elapsedMs,
        )
        _state.update { st ->
            st.copy(feed = (st.feed + item).takeLast(60))
        }
    }

    private fun postJsonToHub(path: String, body: OrgJsonObject): String? =
        postRawJsonToHub(path, body.toString())

    private fun postRawJsonToHub(path: String, rawJson: String): String? {
        ServerEndpointStore.init(appContext)
        val urls = orderedHubUrls.ifEmpty {
            MeshLiveProtocol.resolveOrderedHubUrls(
                ServerEndpointStore.activeBaseUrl(appContext),
                ServerEndpointStore.candidateEndpoints(appContext).map { it.baseUrl },
                overrideBaseUrlHint,
            )
        }
        for (base in urls) {
            val token = ServerEndpointStore.tokenForUrl(base)
            val reqBuilder = Request.Builder()
                .url("${base.trimEnd('/')}$path")
                .post(rawJson.toRequestBody(jsonMedia))
            if (token.isNotBlank()) {
                reqBuilder.header("Authorization", "Bearer $token")
            }
            val result = runCatching {
                WorkbenchApi.httpClient.newCall(reqBuilder.build()).execute().use { resp ->
                    val raw = resp.body?.string().orEmpty()
                    if (resp.isSuccessful && raw.isNotBlank()) raw else null
                }
            }.getOrNull()
            if (!result.isNullOrBlank()) return result
        }
        return null
    }

    private fun speakIfEnabled(rawText: String) {
        if (disposed.get() || !_state.value.ttsEnabled) return
        val clean = MeshLiveProtocol.prepareTtsText(rawText)
        if (clean.isEmpty()) return
        val gen = ttsGeneration.incrementAndGet()

        ioPool.execute {
            if (disposed.get() || gen != ttsGeneration.get()) return@execute
            ServerEndpointStore.init(appContext)
            val candidates = MeshLiveProtocol.resolveOrderedHubUrls(
                ServerEndpointStore.activeBaseUrl(appContext),
                ServerEndpointStore.candidateEndpoints(appContext).map { it.baseUrl },
                overrideBaseUrlHint,
            )
            val payload = OrgJsonObject()
                .put("input", clean)
                .put("response_format", "pcm")
                .put("language", "zh")
                .put("stream", true)
                .toString()

            for (base in candidates) {
                if (disposed.get() || gen != ttsGeneration.get()) return@execute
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
                        if (gen != ttsGeneration.get() || disposed.get()) return@use true

                        _state.update { it.copy(voicePhase = MeshVoiceListeningPhase.Speaking) }
                        runCatching {
                            if (track.playState != AudioTrack.PLAYSTATE_PLAYING) {
                                track.play()
                            }
                        }

                        val buf = ByteArray(4096)
                        var pendingOddByte: Byte? = null
                        while (!disposed.get() && gen == ttsGeneration.get()) {
                            val read = stream.read(buf)
                            if (read <= 0) break
                            var totalLen = read + if (pendingOddByte != null) 1 else 0
                            val pcm = ByteArray(totalLen)
                            var offset = 0
                            pendingOddByte?.let { carry ->
                                pcm[0] = carry
                                offset = 1
                                pendingOddByte = null
                            }
                            System.arraycopy(buf, 0, pcm, offset, read)
                            if ((totalLen and 1) == 1) {
                                pendingOddByte = pcm[totalLen - 1]
                                totalLen -= 1
                            }
                            if (totalLen > 0 && !disposed.get() && gen == ttsGeneration.get()) {
                                val sliceSize = min(totalLen, 3840)
                                var pos = 0
                                while (pos < totalLen && !disposed.get() && gen == ttsGeneration.get()) {
                                    val chunkLen = min(sliceSize, totalLen - pos)
                                    val written = runCatching { track.write(pcm, pos, chunkLen) }.getOrDefault(-1)
                                    if (written <= 0) break
                                    pos += written
                                }
                            }
                        }
                        true
                    }
                }.getOrDefault(false)

                if (played) {
                    if (!disposed.get() && gen == ttsGeneration.get()) {
                        _state.update {
                            if (it.voicePhase == MeshVoiceListeningPhase.Speaking) {
                                it.copy(voicePhase = MeshVoiceListeningPhase.Idle)
                            } else {
                                it
                            }
                        }
                    }
                    return@execute
                }
            }
        }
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
            val bufferBytes = maxOf(minBuf * 2, sampleRate * 2 / 5)
            val attrs = AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_MEDIA)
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
}
