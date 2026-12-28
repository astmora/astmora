package ai.astmora.workbench

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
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
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.withContext
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import java.net.URLEncoder
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

data class GroupVoiceParticipant(
    val participantId: String,
    val nodeId: String,
    val accountId: String = "",
    val displayName: String,
    val kind: String = "human",
    val status: String = "joined", // "joined" | "ringing" | "declined"
    val muted: Boolean = false,
    val speaking: Boolean = false,
    val level: Float = 0f,
    val transport: String = "local", // "local" | "p2p_direct" | "p2p_relay" | "connecting"
    val rttMs: Int? = null,
    val isSelf: Boolean = false,
)

const val SCREEN_CODEC_H264 = 1
const val SCREEN_CODEC_JPEG = 2
private const val SCREEN_HEADER_LEN = 16
private const val SCREEN_FLAG_KEYFRAME = 0x01

data class ScreenVideoFrame(
    val codec: Int,
    val isKeyframe: Boolean,
    val width: Int,
    val height: Int,
    val seq: Int,
    val payload: ByteArray,
)

fun encodeScreenVideoFrame(
    codec: Int,
    isKeyframe: Boolean,
    width: Int,
    height: Int,
    seq: Int,
    payload: ByteArray,
): ByteArray {
    val out = ByteArray(SCREEN_HEADER_LEN + payload.size)
    out[0] = 'A'.code.toByte()
    out[1] = 'V'.code.toByte()
    out[2] = 'S'.code.toByte()
    out[3] = 'C'.code.toByte()
    out[4] = 1
    out[5] = codec.toByte()
    out[6] = if (isKeyframe) SCREEN_FLAG_KEYFRAME.toByte() else 0
    out[7] = 0
    val bb = ByteBuffer.wrap(out, 8, 8).order(ByteOrder.BIG_ENDIAN)
    bb.putShort(width.coerceIn(1, 65535).toShort())
    bb.putShort(height.coerceIn(1, 65535).toShort())
    bb.putInt(seq)
    System.arraycopy(payload, 0, out, SCREEN_HEADER_LEN, payload.size)
    return out
}

fun parseScreenVideoFrame(raw: ByteArray): ScreenVideoFrame? {
    if (raw.size <= SCREEN_HEADER_LEN) return null
    if (raw[0] != 'A'.code.toByte() ||
        raw[1] != 'V'.code.toByte() ||
        raw[2] != 'S'.code.toByte() ||
        raw[3] != 'C'.code.toByte() ||
        raw[4] != 1.toByte()
    ) {
        return null
    }
    val codec = raw[5].toInt() and 0xFF
    if (codec != SCREEN_CODEC_H264 && codec != SCREEN_CODEC_JPEG) return null
    val flags = raw[6].toInt() and 0xFF
    val bb = ByteBuffer.wrap(raw, 8, 8).order(ByteOrder.BIG_ENDIAN)
    val width = bb.short.toInt() and 0xFFFF
    val height = bb.short.toInt() and 0xFFFF
    if (width == 0 || height == 0) return null
    val seq = bb.int
    val payload = raw.copyOfRange(SCREEN_HEADER_LEN, raw.size)
    return ScreenVideoFrame(
        codec = codec,
        isKeyframe = (flags and SCREEN_FLAG_KEYFRAME) != 0 || codec == SCREEN_CODEC_JPEG,
        width = width,
        height = height,
        seq = seq,
        payload = payload,
    )
}

data class GroupScreenShareState(
    val sharerNodeId: String = "",
    val sharerAccountId: String = "",
    val sharerName: String = "",
    val sharerClientId: String = "",
    val width: Int = 0,
    val height: Int = 0,
    val codec: Int = SCREEN_CODEC_H264,
    val startedAt: String = "",
)

data class GroupVoiceRoomState(
    val groupId: String,
    val groupName: String,
    val roomId: String,
    val initiatorNodeId: String = "",
    val initiatorAccountId: String = "",
    val initiatorName: String = "",
    val startedAt: String = "",
    val maxParticipants: Int = 9,
    val e2eeEnabled: Boolean = false,
    val joinedCount: Int = 0,
    val selfJoined: Boolean = false,
    val selfRinging: Boolean = false,
    val participants: List<GroupVoiceParticipant> = emptyList(),
    val screenShare: GroupScreenShareState? = null,
)

data class GroupVoiceUiSnapshot(
    val connected: Boolean = false,
    val connecting: Boolean = true,
    val ended: Boolean = false,
    val muted: Boolean = false,
    val speakerOn: Boolean = true,
    val localScreenSharing: Boolean = false,
    val screenNotice: String = "",
    val room: GroupVoiceRoomState? = null,
    val error: String = "",
)

internal object GroupVoiceApi {
    private val json = Json { ignoreUnknownKeys = true; isLenient = true }

    private fun JsonObject.str(key: String): String =
        (this[key] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty()

    private fun JsonObject.bool(key: String, default: Boolean = false): Boolean =
        (this[key] as? JsonPrimitive)?.booleanOrNull ?: default

    private fun JsonObject.int(key: String, default: Int = 0): Int =
        (this[key] as? JsonPrimitive)?.intOrNull ?: default

    private fun JsonObject.intOrNull(key: String): Int? =
        (this[key] as? JsonPrimitive)?.intOrNull

    private fun JsonObject.float(key: String, default: Float = 0f): Float =
        (this[key] as? JsonPrimitive)?.doubleOrNull?.toFloat() ?: default

    internal fun parseRoom(obj: JsonObject?): GroupVoiceRoomState? {
        if (obj == null) return null
        val gid = obj.str("group_id")
        val rid = obj.str("room_id")
        if (gid.isEmpty() || rid.isEmpty()) return null
        val participants = (obj["participants"] as? JsonArray).orEmpty().mapNotNull { el ->
            val p = el as? JsonObject ?: return@mapNotNull null
            val pid = p.str("participant_id").ifBlank { p.str("node_id") }
            if (pid.isEmpty()) return@mapNotNull null
            GroupVoiceParticipant(
                participantId = pid,
                nodeId = p.str("node_id"),
                accountId = p.str("account_id"),
                displayName = p.str("display_name").ifBlank { pid.take(10) },
                kind = p.str("kind").ifBlank { "human" },
                status = p.str("status").ifBlank { "joined" },
                muted = p.bool("muted"),
                speaking = p.bool("speaking"),
                level = p.float("level"),
                transport = p.str("transport").ifBlank { "local" },
                rttMs = p.intOrNull("rtt_ms"),
                isSelf = p.bool("is_self"),
            )
        }
        val screenObj = obj["screen_share"] as? JsonObject
        val screenShare = screenObj?.let { s ->
            val snid = s.str("sharer_node_id")
            if (snid.isEmpty()) null else GroupScreenShareState(
                sharerNodeId = snid,
                sharerAccountId = s.str("sharer_account_id"),
                sharerName = s.str("sharer_name").ifBlank { snid.take(10) },
                sharerClientId = s.str("sharer_client_id"),
                width = s.int("width", 0),
                height = s.int("height", 0),
                codec = s.int("codec", SCREEN_CODEC_H264),
                startedAt = s.str("started_at"),
            )
        }
        return GroupVoiceRoomState(
            groupId = gid,
            groupName = obj.str("group_name").ifBlank { gid },
            roomId = rid,
            initiatorNodeId = obj.str("initiator_node_id"),
            initiatorAccountId = obj.str("initiator_account_id"),
            initiatorName = obj.str("initiator_name"),
            startedAt = obj.str("started_at"),
            maxParticipants = obj.int("max_participants", 9),
            e2eeEnabled = obj.bool("e2ee_enabled"),
            joinedCount = obj.int("joined_count", participants.count { it.status == "joined" }),
            selfJoined = obj.bool("self_joined"),
            selfRinging = obj.bool("self_ringing"),
            participants = participants,
            screenShare = screenShare,
        )
    }

    suspend fun fetchRoom(groupId: String): GroupVoiceRoomState? = withContext(Dispatchers.IO) {
        val clean = groupId.trim()
        if (clean.isEmpty()) return@withContext null
        val (status, body) = WorkbenchApi.request(
            "/api/groups/${URLEncoder.encode(clean, "UTF-8")}/voice/room",
        )
        if (status !in 200..299) return@withContext null
        val root = runCatching { json.parseToJsonElement(body).jsonObject }.getOrNull() ?: return@withContext null
        parseRoom(root["room"] as? JsonObject)
    }

    suspend fun startCall(
        groupId: String,
        invitedAccountIds: List<String> = emptyList(),
        invitedNodeIds: List<String> = emptyList(),
    ): Result<GroupVoiceRoomState> =
        withContext(Dispatchers.IO) {
            val payload = buildJsonObject {
                put(
                    "invited_account_ids",
                    buildJsonArray {
                        invitedAccountIds.forEach { add(JsonPrimitive(it)) }
                    },
                )
                put(
                    "invited_node_ids",
                    buildJsonArray {
                        invitedNodeIds.forEach { add(JsonPrimitive(it)) }
                    },
                )
            }
            val (status, body) = WorkbenchApi.request(
                path = "/api/groups/${URLEncoder.encode(groupId.trim(), "UTF-8")}/voice/start",
                method = "POST",
                body = payload,
            )
            if (status !in 200..299) {
                return@withContext Result.failure(IllegalStateException("发起群语音通话失败 ($status)"))
            }
            val root = runCatching { json.parseToJsonElement(body).jsonObject }.getOrNull()
            val room = parseRoom(root?.get("room") as? JsonObject)
                ?: return@withContext Result.failure(IllegalStateException("服务端未返回有效房间信息"))
            Result.success(room)
        }

    suspend fun inviteMembers(
        groupId: String,
        invitedAccountIds: List<String>,
        invitedNodeIds: List<String> = emptyList(),
    ): Result<GroupVoiceRoomState> =
        withContext(Dispatchers.IO) {
            val payload = buildJsonObject {
                put(
                    "invited_account_ids",
                    buildJsonArray {
                        invitedAccountIds.forEach { add(JsonPrimitive(it)) }
                    },
                )
                put(
                    "invited_node_ids",
                    buildJsonArray {
                        invitedNodeIds.forEach { add(JsonPrimitive(it)) }
                    },
                )
            }
            val (status, body) = WorkbenchApi.request(
                path = "/api/groups/${URLEncoder.encode(groupId.trim(), "UTF-8")}/voice/invite",
                method = "POST",
                body = payload,
            )
            if (status !in 200..299) {
                return@withContext Result.failure(IllegalStateException("邀请成员失败 ($status)"))
            }
            val root = runCatching { json.parseToJsonElement(body).jsonObject }.getOrNull()
            val room = parseRoom(root?.get("room") as? JsonObject)
                ?: return@withContext Result.failure(IllegalStateException("服务端未返回有效房间信息"))
            Result.success(room)
        }

    suspend fun declineCall(groupId: String) = withContext(Dispatchers.IO) {
        WorkbenchApi.request(
            path = "/api/groups/${URLEncoder.encode(groupId.trim(), "UTF-8")}/voice/decline",
            method = "POST",
        )
    }
}

/**
 * Native Android full-duplex group voice client:
 * - Uplink: AudioRecord 16kHz Mono PCM16 (VOICE_COMMUNICATION) + HW AEC/NS/AGC -> 20ms binary WS frames
 * - Downlink: N-1 mixed 16kHz Mono PCM16 -> low-latency AudioTrack with Speaker/Earpiece toggle
 */
class GroupVoiceCallClient(
    context: Context,
    private val groupId: String,
    private val clientLabel: String = Build.MODEL.orEmpty().ifBlank { "Android" },
) {
    companion object {
        private const val SAMPLE_RATE = 16_000
        private const val FRAME_SAMPLES = 320 // 20ms
        private const val FRAME_BYTES = FRAME_SAMPLES * 2
        private const val MAX_PLAYBACK_QUEUE = 12
    }

    private val appContext = context.applicationContext
    private val json = Json { ignoreUnknownKeys = true; isLenient = true }

    private val _state = MutableStateFlow(GroupVoiceUiSnapshot())
    val state: StateFlow<GroupVoiceUiSnapshot> = _state.asStateFlow()

    private val _screenFrames = MutableSharedFlow<ScreenVideoFrame>(
        replay = 1,
        extraBufferCapacity = 24,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )
    val screenFrames: SharedFlow<ScreenVideoFrame> = _screenFrames.asSharedFlow()

    @Volatile
    private var directScreenFrameListener: ((ScreenVideoFrame) -> Unit)? = null

    @Volatile
    private var lastScreenKeyframe: ScreenVideoFrame? = null

    fun setScreenFrameListener(listener: ((ScreenVideoFrame) -> Unit)?) {
        directScreenFrameListener = listener
        if (listener != null) {
            lastScreenKeyframe?.let { kf -> listener(kf) }
        }
    }

    private val disposed = AtomicBoolean(false)
    private val mutedFlag = AtomicBoolean(false)
    private val speakerFlag = AtomicBoolean(true)
    private val screenSharingFlag = AtomicBoolean(false)
    private val screenSeq = AtomicInteger(0)

    private val wsLock = Any()
    private var activeSocket: WebSocket? = null
    private var candidateList: List<ServerEndpoint> = emptyList()
    private var candidateIdx = 0

    private val playbackQueue = LinkedBlockingQueue<ByteArray>(MAX_PLAYBACK_QUEUE)
    private val screenAudioQueue = LinkedBlockingQueue<ByteArray>(16)
    private val captureExecutor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "astmora-gv-cap").apply { isDaemon = true }
    }
    private val playbackExecutor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "astmora-gv-play").apply { isDaemon = true }
    }

    private var audioRecord: AudioRecord? = null
    private var aec: AcousticEchoCanceler? = null
    private var ns: NoiseSuppressor? = null
    private var agc: AutomaticGainControl? = null
    private val audioLock = Any()
    private var audioTrack: AudioTrack? = null
    private var audioFocusRequest: AudioFocusRequest? = null
    private var previousAudioMode: Int = AudioManager.MODE_NORMAL
    private var previousSpeakerphoneOn: Boolean = false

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
        configureVoiceAudioMode(speakerOn = true)
        startPlaybackLoop()
        startCaptureLoop()
        connectNextCandidate()
    }

    fun setMuted(muted: Boolean) {
        mutedFlag.set(muted)
        _state.value = _state.value.copy(muted = muted)
        val payload = """{"type":"mute","muted":$muted}"""
        synchronized(wsLock) { activeSocket }?.send(payload)
    }

    fun setSpeakerOn(enabled: Boolean) {
        speakerFlag.set(enabled)
        _state.value = _state.value.copy(speakerOn = enabled)
        applySpeakerRoute(enabled)
    }

    fun invite(accountIds: List<String>, nodeIds: List<String> = emptyList()) {
        if (accountIds.isEmpty() && nodeIds.isEmpty()) return
        val arr = buildJsonObject {
            put("type", "invite")
            put("account_ids", buildJsonArray { accountIds.forEach { add(JsonPrimitive(it)) } })
            put("node_ids", buildJsonArray { nodeIds.forEach { add(JsonPrimitive(it)) } })
        }.toString()
        synchronized(wsLock) { activeSocket }?.send(arr)
    }

    fun startScreenShare(resultCode: Int, resultData: Intent) {
        if (disposed.get()) return
        screenSharingFlag.set(true)
        screenSeq.set(0)
        _state.value = _state.value.copy(localScreenSharing = true, screenNotice = "")
        var announcedDims = Pair(0, 0)
        GroupScreenShareService.start(
            context = appContext,
            resultCode = resultCode,
            resultData = resultData,
            onFrame = { w, h, isKey, annexB ->
                if (!screenSharingFlag.get() || disposed.get()) return@start
                val ws = synchronized(wsLock) { activeSocket } ?: return@start
                if (announcedDims.first != w || announcedDims.second != h) {
                    announcedDims = Pair(w, h)
                    ws.send(
                        """{"type":"screen_share","sharing":true,"width":$w,"height":$h,"codec":$SCREEN_CODEC_H264}""",
                    )
                }
                if (ws.queueSize() > 2_500_000L) {
                    if (!isKey) {
                        // Avoid corrupting downstream GOP when skipping a congested P-frame
                        GroupScreenShareService.requestKeyframe()
                        return@start
                    }
                }
                val seq = screenSeq.incrementAndGet()
                val pkt = encodeScreenVideoFrame(SCREEN_CODEC_H264, isKey, w, h, seq, annexB)
                ws.send(pkt.toByteString(0, pkt.size))
            },
            onAudioFrame = { pcm ->
                if (screenSharingFlag.get() && !disposed.get()) {
                    if (mutedFlag.get()) {
                        // When mic is muted, send AudioPlaybackCapture directly on its own steady hardware clock
                        // (avoids dual-clock drift gaps/crackling between mic AudioRecord and playback capture).
                        screenAudioQueue.clear()
                        synchronized(wsLock) { activeSocket }?.send(pcm.toByteString(0, pcm.size))
                    } else {
                        while (screenAudioQueue.remainingCapacity() == 0) {
                            screenAudioQueue.poll()
                        }
                        screenAudioQueue.offer(pcm)
                    }
                }
            },
            onStopped = { reason ->
                stopScreenShare(notifyServer = true, notice = reason)
            },
        )
    }

    fun stopScreenShare(notifyServer: Boolean = true, notice: String = "") {
        val wasSharing = screenSharingFlag.getAndSet(false)
        screenAudioQueue.clear()
        if (wasSharing) {
            GroupScreenShareService.stop(appContext)
            if (notifyServer) {
                synchronized(wsLock) { activeSocket }?.send(
                    """{"type":"screen_share","sharing":false}""",
                )
            }
        }
        _state.value = _state.value.copy(
            localScreenSharing = false,
            screenNotice = notice.ifBlank { _state.value.screenNotice },
        )
    }

    fun clearScreenNotice() {
        _state.value = _state.value.copy(screenNotice = "")
    }

    fun requestScreenKeyframe() {
        synchronized(wsLock) { activeSocket }?.send("""{"type":"request_keyframe"}""")
    }

    fun close() {
        if (!disposed.compareAndSet(false, true)) return
        stopScreenShare(notifyServer = false)
        val ws = synchronized(wsLock) {
            val s = activeSocket
            activeSocket = null
            s
        }
        runCatching { ws?.send("""{"type":"leave"}""") }
        runCatching { ws?.close(1000, "hangup") }
        playbackQueue.clear()
        // Signal capture/playback loops to exit and release native AudioRecord/AudioTrack safely
        // on their own threads (avoiding concurrent UI-thread release races), with fallback wait.
        captureExecutor.shutdownNow()
        playbackExecutor.shutdownNow()
        runCatching { captureExecutor.awaitTermination(250, TimeUnit.MILLISECONDS) }
        runCatching { playbackExecutor.awaitTermination(250, TimeUnit.MILLISECONDS) }
        releaseAudioRecord()
        releaseAudioTrack()
        restoreAudioMode()
        _state.value = _state.value.copy(connected = false, connecting = false, ended = true)
    }

    private fun buildWsUrl(ep: ServerEndpoint): String {
        val base = ep.baseUrl.trim().trimEnd('/')
        val wsBase = when {
            base.startsWith("https://", ignoreCase = true) -> "wss://" + base.removePrefix("https://")
            base.startsWith("http://", ignoreCase = true) -> "ws://" + base.removePrefix("http://")
            else -> "ws://$base"
        }
        val params = mutableListOf<String>()
        if (clientLabel.isNotBlank()) {
            params += "label=${URLEncoder.encode(clientLabel, "UTF-8")}"
        }
        if (ep.deviceToken.isNotBlank()) {
            params += "token=${URLEncoder.encode(ep.deviceToken, "UTF-8")}"
        }
        val qs = if (params.isNotEmpty()) "?${params.joinToString("&")}" else ""
        return "$wsBase/api/groups/${URLEncoder.encode(groupId, "UTF-8")}/voice/ws$qs"
    }

    private fun connectNextCandidate() {
        if (disposed.get()) return
        val ep = synchronized(wsLock) {
            if (candidateIdx >= candidateList.size) {
                _state.value = _state.value.copy(
                    connected = false,
                    connecting = false,
                    error = "无法连接到服务器群语音通道",
                )
                return
            }
            candidateList[candidateIdx++]
        }
        val reqBuilder = Request.Builder().url(buildWsUrl(ep))
        if (ep.deviceToken.isNotBlank()) {
            reqBuilder.header("Authorization", "Bearer ${ep.deviceToken}")
        }
        wsClient.newWebSocket(
            reqBuilder.build(),
            object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    if (disposed.get()) {
                        webSocket.close(1000, "disposed")
                        return
                    }
                    ServerEndpointStore.markSuccess(ep.baseUrl)
                    synchronized(wsLock) { activeSocket = webSocket }
                    _state.value = _state.value.copy(connected = true, connecting = false, error = "")
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    if (disposed.get()) return
                    handleTextMessage(text)
                }

                override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                    if (disposed.get()) return
                    val raw = bytes.toByteArray()
                    if (raw.isEmpty()) return
                    val video = parseScreenVideoFrame(raw)
                    if (video != null) {
                        if (video.isKeyframe) {
                            lastScreenKeyframe = video
                        }
                        val direct = directScreenFrameListener
                        if (direct != null) {
                            direct(video)
                        } else {
                            _screenFrames.tryEmit(video)
                        }
                        return
                    }
                    while (playbackQueue.remainingCapacity() == 0) {
                        playbackQueue.poll()
                    }
                    playbackQueue.offer(raw)
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    if (disposed.get()) return
                    val wasConnected = _state.value.connected
                    synchronized(wsLock) {
                        if (activeSocket === webSocket) activeSocket = null
                    }
                    if (!wasConnected) {
                        connectNextCandidate()
                    } else {
                        _state.value = _state.value.copy(
                            connected = false,
                            connecting = false,
                            error = "群语音连接中断：${t.message ?: "网络异常"}",
                        )
                    }
                }

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                    synchronized(wsLock) {
                        if (activeSocket === webSocket) activeSocket = null
                    }
                    if (!disposed.get()) {
                        _state.value = _state.value.copy(connected = false, connecting = false, ended = true)
                    }
                }
            },
        )
    }

    private fun handleTextMessage(text: String) {
        val obj = runCatching { json.parseToJsonElement(text).jsonObject }.getOrNull() ?: return
        val type = (obj["type"] as? JsonPrimitive)?.contentOrNull.orEmpty()
        when (type) {
            "ready", "room_state" -> {
                val room = GroupVoiceApi.parseRoom(obj["room"] as? JsonObject) ?: return
                _state.value = _state.value.copy(room = room, connected = true, connecting = false)
            }
            "speaking_levels" -> {
                val levelsArr = obj["levels"] as? JsonArray ?: return
                val curRoom = _state.value.room ?: return
                val levelMap = HashMap<String, JsonObject>()
                for (el in levelsArr) {
                    val item = el as? JsonObject ?: continue
                    val pid = (item["participant_id"] as? JsonPrimitive)?.contentOrNull.orEmpty()
                    if (pid.isNotEmpty()) levelMap[pid] = item
                }
                val updated = curRoom.participants.map { p ->
                    val lv = levelMap[p.participantId] ?: return@map p
                    p.copy(
                        speaking = (lv["speaking"] as? JsonPrimitive)?.booleanOrNull ?: p.speaking,
                        level = (lv["level"] as? JsonPrimitive)?.doubleOrNull?.toFloat() ?: p.level,
                        transport = (lv["transport"] as? JsonPrimitive)?.contentOrNull ?: p.transport,
                        rttMs = (lv["rtt_ms"] as? JsonPrimitive)?.intOrNull ?: p.rttMs,
                    )
                }
                _state.value = _state.value.copy(room = curRoom.copy(participants = updated))
            }
            "request_keyframe" -> {
                if (screenSharingFlag.get()) {
                    GroupScreenShareService.requestKeyframe()
                }
            }
            "screen_share_stopped" -> {
                val reason = (obj["reason"] as? JsonPrimitive)?.contentOrNull.orEmpty()
                stopScreenShare(notifyServer = false, notice = reason.ifBlank { "其他成员开始了屏幕共享" })
            }
            "room_ended" -> {
                close()
            }
            "error" -> {
                val err = (obj["error"] as? JsonPrimitive)?.contentOrNull ?: "语音房间异常"
                _state.value = _state.value.copy(error = err, connecting = false)
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun startCaptureLoop() {
        captureExecutor.execute {
            val minBuf = AudioRecord.getMinBufferSize(
                SAMPLE_RATE,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
            )
            if (minBuf <= 0) {
                _state.value = _state.value.copy(error = "设备不支持 16kHz 麦克风录音")
                return@execute
            }
            val rec = runCatching {
                AudioRecord(
                    MediaRecorder.AudioSource.VOICE_COMMUNICATION,
                    SAMPLE_RATE,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT,
                    maxOf(minBuf * 2, FRAME_BYTES * 8),
                )
            }.getOrNull()
            if (rec == null || rec.state != AudioRecord.STATE_INITIALIZED) {
                _state.value = _state.value.copy(error = "无法打开麦克风，请检查录音权限")
                runCatching { rec?.release() }
                return@execute
            }
            audioRecord = rec
            val sessionId = rec.audioSessionId
            if (AcousticEchoCanceler.isAvailable()) {
                aec = runCatching { AcousticEchoCanceler.create(sessionId)?.apply { enabled = true } }.getOrNull()
            }
            if (NoiseSuppressor.isAvailable()) {
                ns = runCatching { NoiseSuppressor.create(sessionId)?.apply { enabled = true } }.getOrNull()
            }
            if (AutomaticGainControl.isAvailable()) {
                agc = runCatching { AutomaticGainControl.create(sessionId)?.apply { enabled = true } }.getOrNull()
            }

            runCatching { rec.startRecording() }.onFailure {
                _state.value = _state.value.copy(error = "启动麦克风失败：${it.message}")
                releaseAudioRecord()
                return@execute
            }

            val buf = ByteArray(FRAME_BYTES)
            val mixBuf = ByteArray(FRAME_BYTES)
            var sysAudioPrimed = false
            while (!disposed.get()) {
                val read = rec.read(buf, 0, buf.size)
                if (read <= 0) {
                    if (read < 0) break
                    continue
                }
                if (mutedFlag.get()) {
                    sysAudioPrimed = false
                    continue
                }
                val sysAudio = if (screenSharingFlag.get()) {
                    if (!sysAudioPrimed && screenAudioQueue.size >= 2) {
                        sysAudioPrimed = true
                    }
                    if (sysAudioPrimed) {
                        val f = screenAudioQueue.poll()
                        if (f == null) sysAudioPrimed = false
                        f
                    } else {
                        null
                    }
                } else {
                    sysAudioPrimed = false
                    null
                }
                val ws = synchronized(wsLock) { activeSocket } ?: continue
                if (sysAudio != null && sysAudio.size >= read) {
                    var i = 0
                    while (i + 1 < read) {
                        val m = (buf[i].toInt() and 0xFF) or (buf[i + 1].toInt() shl 8)
                        val s = (sysAudio[i].toInt() and 0xFF) or (sysAudio[i + 1].toInt() shl 8)
                        val sum = (m + s).coerceIn(-32768, 32767)
                        mixBuf[i] = (sum and 0xFF).toByte()
                        mixBuf[i + 1] = ((sum ushr 8) and 0xFF).toByte()
                        i += 2
                    }
                    ws.send(mixBuf.toByteString(0, read))
                } else {
                    ws.send(buf.toByteString(0, read))
                }
            }
            releaseAudioRecord()
        }
    }

    private fun startPlaybackLoop() {
        playbackExecutor.execute {
            val minBuf = AudioTrack.getMinBufferSize(
                SAMPLE_RATE,
                AudioFormat.CHANNEL_OUT_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
            ).coerceAtLeast(FRAME_BYTES * 8)

            val track = runCatching {
                AudioTrack.Builder()
                    .setAudioAttributes(
                        AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                            .build(),
                    )
                    .setAudioFormat(
                        AudioFormat.Builder()
                            .setSampleRate(SAMPLE_RATE)
                            .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .build(),
                    )
                    .setBufferSizeInBytes(maxOf(minBuf * 2, FRAME_BYTES * 8))
                    .setTransferMode(AudioTrack.MODE_STREAM)
                    .build()
            }.getOrNull()

            if (track == null || track.state != AudioTrack.STATE_INITIALIZED) {
                runCatching { track?.release() }
                return@execute
            }
            audioTrack = track
            runCatching { track.play() }

            var playPrimed = false
            while (!disposed.get()) {
                if (!playPrimed) {
                    val first = runCatching { playbackQueue.poll(120, TimeUnit.MILLISECONDS) }.getOrNull()
                        ?: continue
                    // Wait briefly for a 2nd frame (40ms jitter cushion) to avoid immediate AudioTrack underrun crackle
                    val second = runCatching { playbackQueue.poll(35, TimeUnit.MILLISECONDS) }.getOrNull()
                    playPrimed = true
                    if (disposed.get()) break
                    runCatching { track.write(first, 0, first.size, AudioTrack.WRITE_BLOCKING) }
                    if (second != null && !disposed.get()) {
                        runCatching { track.write(second, 0, second.size, AudioTrack.WRITE_BLOCKING) }
                    }
                    continue
                }
                val frame = runCatching { playbackQueue.poll(80, TimeUnit.MILLISECONDS) }.getOrNull()
                if (frame == null) {
                    playPrimed = false
                    continue
                }
                if (disposed.get()) break
                runCatching { track.write(frame, 0, frame.size, AudioTrack.WRITE_BLOCKING) }
            }
            releaseAudioTrack()
        }
    }

    private fun configureVoiceAudioMode(speakerOn: Boolean) {
        val am = appContext.getSystemService(AudioManager::class.java) ?: return
        previousAudioMode = am.mode
        @Suppress("DEPRECATION")
        previousSpeakerphoneOn = am.isSpeakerphoneOn
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                val req = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_EXCLUSIVE)
                    .setAudioAttributes(
                        AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                            .build(),
                    )
                    .setAcceptsDelayedFocusGain(false)
                    .build()
                audioFocusRequest = req
                am.requestAudioFocus(req)
            } else {
                @Suppress("DEPRECATION")
                am.requestAudioFocus(
                    null,
                    AudioManager.STREAM_VOICE_CALL,
                    AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_EXCLUSIVE,
                )
            }
            am.mode = AudioManager.MODE_IN_COMMUNICATION
            applySpeakerRoute(speakerOn)
        }
    }

    private fun applySpeakerRoute(speakerOn: Boolean) {
        val am = appContext.getSystemService(AudioManager::class.java) ?: return
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                val devices = am.availableCommunicationDevices
                val match = if (speakerOn) {
                    devices.firstOrNull { it.type == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER }
                } else {
                    // Prefer connected Bluetooth / wired / USB headsets before falling back to earpiece.
                    val preferredTypes = listOf(
                        AudioDeviceInfo.TYPE_BLE_HEADSET,
                        AudioDeviceInfo.TYPE_BLUETOOTH_SCO,
                        AudioDeviceInfo.TYPE_WIRED_HEADSET,
                        AudioDeviceInfo.TYPE_USB_HEADSET,
                        AudioDeviceInfo.TYPE_BUILTIN_EARPIECE,
                    )
                    preferredTypes.firstNotNullOfOrNull { target ->
                        devices.firstOrNull { it.type == target }
                    }
                }
                if (match != null) {
                    am.setCommunicationDevice(match)
                } else if (!speakerOn) {
                    am.clearCommunicationDevice()
                }
            } else {
                @Suppress("DEPRECATION")
                am.isSpeakerphoneOn = speakerOn
            }
        }
    }

    private fun restoreAudioMode() {
        val am = appContext.getSystemService(AudioManager::class.java) ?: return
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                am.clearCommunicationDevice()
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                audioFocusRequest?.let { am.abandonAudioFocusRequest(it) }
                audioFocusRequest = null
            }
            @Suppress("DEPRECATION")
            am.isSpeakerphoneOn = previousSpeakerphoneOn
            am.mode = previousAudioMode
        }
    }

    private fun releaseAudioRecord() {
        synchronized(audioLock) {
            runCatching { aec?.release() }; aec = null
            runCatching { ns?.release() }; ns = null
            runCatching { agc?.release() }; agc = null
            val rec = audioRecord
            audioRecord = null
            if (rec != null) {
                runCatching { rec.stop() }
                runCatching { rec.release() }
            }
        }
    }

    private fun releaseAudioTrack() {
        synchronized(audioLock) {
            val tr = audioTrack
            audioTrack = null
            if (tr != null) {
                runCatching { tr.pause() }
                runCatching { tr.flush() }
                runCatching { tr.stop() }
                runCatching { tr.release() }
            }
        }
    }
}
