package ai.astmora.workbench

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Handler
import android.os.Looper
import android.util.Log
import androidx.compose.runtime.Immutable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import java.net.InetAddress
import java.net.Socket
import java.net.URLEncoder
import java.util.concurrent.TimeUnit
import javax.net.SocketFactory
import org.json.JSONArray as OrgJsonArray
import org.json.JSONObject as OrgJsonObject

private class TcpNoDelaySocketFactory : SocketFactory() {
    private val delegate = getDefault()

    private fun tuned(s: Socket): Socket {
        runCatching { s.tcpNoDelay = true }
        return s
    }

    override fun createSocket(): Socket = tuned(Socket())
    override fun createSocket(host: String, port: Int): Socket = tuned(delegate.createSocket(host, port))
    override fun createSocket(host: String, port: Int, localHost: InetAddress, localPort: Int): Socket =
        tuned(delegate.createSocket(host, port, localHost, localPort))
    override fun createSocket(host: InetAddress, port: Int): Socket = tuned(delegate.createSocket(host, port))
    override fun createSocket(address: InetAddress, port: Int, localAddress: InetAddress, localPort: Int): Socket =
        tuned(delegate.createSocket(address, port, localAddress, localPort))
}

@Immutable
data class ControlDeviceItem(
    val id: String,
    val name: String,
    val kind: String,
    val hostPlatform: String,
    val online: Boolean,
    val h264Supported: Boolean,
    val isLocal: Boolean,
    val transport: String = "",
    val relation: String = "self",
    val requiresApproval: Boolean = false,
) {
    val isPhone: Boolean
        get() = kind.equals("phone", ignoreCase = true) ||
            hostPlatform.equals("android", ignoreCase = true) ||
            hostPlatform.equals("harmonyos", ignoreCase = true)
}

@Immutable
data class ControlDisplayOption(
    val name: String,
    val label: String,
    val width: Int = 0,
    val height: Int = 0,
    val primary: Boolean = false,
)

@Immutable
data class RemoteVirtualSession(
    val displayId: Int,
    val pkg: String,
    val label: String,
    val width: Int = 0,
    val height: Int = 0,
)

@Immutable
data class RemoteStreamMeta(
    val screenWidth: Int = 0,
    val screenHeight: Int = 0,
    val imageWidth: Int = 0,
    val imageHeight: Int = 0,
    val codec: String = "",
    val display: String = "",
    val displayId: Int = 0,
    val source: String = "",
)

@Immutable
data class RemoteTakeoverState(
    val humanTakeover: Boolean = false,
    val owner: String = "",
    val reason: String = "",
)

/**
 * 原生 Astmora Control API 客户端：
 * - 拉取当前接入主机下所有可远控设备（`/api/control/devices`，含本机桌面、Mesh 电脑与在线手机）；
 * - 发起单次控制 RPC（`/api/control/devices/{id}/invoke`）；
 * - 建立 `/api/control/devices/{id}/screen/stream` 双向 WebSocket（接收 H.264 二进制帧 / JPEG 帧、发送键鼠触控）。
 */
internal object RemoteControlApi {
    private val jsonMedia = "application/json; charset=utf-8".toMediaType()
    private val httpClient = OkHttpClient.Builder()
        .connectTimeout(6, TimeUnit.SECONDS)
        .readTimeout(75, TimeUnit.SECONDS)
        .writeTimeout(12, TimeUnit.SECONDS)
        .build()

    fun resolveCandidateBaseUrls(context: Context): List<String> {
        ServerEndpointStore.init(context)
        val out = LinkedHashSet<String>()
        val active = ServerEndpointStore.activeBaseUrl(context).trim().trimEnd('/')
        if (active.startsWith("http://") || active.startsWith("https://")) {
            out.add(active)
        }
        for (ws in ServerEndpointStore.candidateWebSocketUrls(context)) {
            val base = httpBaseFromWebSocketUrl(ws)?.trim()?.trimEnd('/')
            if (!base.isNullOrBlank()) {
                out.add(base)
            }
        }
        return out.toList()
    }

    suspend fun fetchControlDevices(
        context: Context,
        refresh: Boolean = false,
    ): Result<List<ControlDeviceItem>> = withContext(Dispatchers.IO) {
        val candidates = resolveCandidateBaseUrls(context)
        if (candidates.isEmpty()) {
            return@withContext Result.failure(IllegalStateException("尚未配置 Astmora 主机地址"))
        }
        var lastErr: Throwable? = null
        val qs = if (refresh) "?refresh=true" else ""
        for (base in candidates) {
            try {
                val url = "$base/api/control/devices$qs"
                val builder = Request.Builder()
                    .url(url)
                    .header("Accept", "application/json")
                    .get()
                val token = ServerEndpointStore.tokenForUrl(base)
                if (token.isNotBlank()) {
                    builder.header("Authorization", "Bearer $token")
                }
                httpClient.newCall(builder.build()).execute().use { resp ->
                    if (!resp.isSuccessful) {
                        lastErr = IllegalStateException("HTTP ${resp.code}")
                        continue
                    }
                    val body = resp.body?.string().orEmpty()
                    val root = OrgJsonObject(body)
                    val arr = root.optJSONArray("devices") ?: OrgJsonArray()
                    val list = ArrayList<ControlDeviceItem>(arr.length())
                    for (i in 0 until arr.length()) {
                        val obj = arr.optJSONObject(i) ?: continue
                        val id = obj.optString("id", "").trim()
                        if (id.isEmpty()) continue
                        list.add(
                            ControlDeviceItem(
                                id = id,
                                name = obj.optString("name", obj.optString("alias", id)).trim().ifBlank { id },
                                kind = obj.optString("kind", "desktop").trim(),
                                hostPlatform = obj.optString("host_platform", "").trim(),
                                online = obj.optBoolean("online", false),
                                h264Supported = obj.optBoolean("h264_supported", false),
                                isLocal = obj.optBoolean("is_local", false),
                                transport = obj.optString("transport", "").trim(),
                                relation = obj.optString("relation", "self").trim().ifBlank { "self" },
                                requiresApproval = obj.optBoolean("requires_approval", false),
                            ),
                        )
                    }
                    return@withContext Result.success(list)
                }
            } catch (err: Throwable) {
                lastErr = err
            }
        }
        Result.failure(lastErr ?: IllegalStateException("无法获取远控设备列表"))
    }

    suspend fun invokeAction(
        context: Context,
        deviceId: String,
        action: String,
        params: OrgJsonObject = OrgJsonObject(),
        overrideBaseUrl: String = "",
    ): Result<OrgJsonObject> = withContext(Dispatchers.IO) {
        val cleanOverride = overrideBaseUrl.trim().trimEnd('/')
        val candidates = if (cleanOverride.startsWith("http://") || cleanOverride.startsWith("https://")) {
            listOf(cleanOverride)
        } else {
            resolveCandidateBaseUrls(context)
        }
        if (candidates.isEmpty()) {
            return@withContext Result.failure(IllegalStateException("尚未配置 Astmora 主机地址"))
        }
        val isStandaloneSession = deviceId.startsWith("session:")
        val targetId = if (isStandaloneSession) deviceId.removePrefix("session:") else deviceId
        val encId = URLEncoder.encode(targetId, "UTF-8")
        val payload = OrgJsonObject()
            .put("action", action)
            .put("params", params)
            .toString()
        var lastErr: Throwable? = null
        for (base in candidates) {
            try {
                val url = if (isStandaloneSession) {
                    "$base/api/control/sessions/$encId/invoke"
                } else {
                    "$base/api/control/devices/$encId/invoke"
                }
                val builder = Request.Builder()
                    .url(url)
                    .header("Accept", "application/json")
                    .post(payload.toRequestBody(jsonMedia))
                val token = ServerEndpointStore.tokenForUrl(base)
                if (token.isNotBlank()) {
                    builder.header("Authorization", "Bearer $token")
                }
                httpClient.newCall(builder.build()).execute().use { resp ->
                    val text = resp.body?.string().orEmpty()
                    if (!resp.isSuccessful) {
                        val msg = runCatching { OrgJsonObject(text).optString("error", "") }.getOrDefault("")
                        lastErr = IllegalStateException(msg.ifBlank { "HTTP ${resp.code}" })
                        continue
                    }
                    val root = OrgJsonObject(text)
                    val res = root.optJSONObject("result") ?: root
                    return@withContext Result.success(res)
                }
            } catch (err: Throwable) {
                lastErr = err
            }
        }
        Result.failure(lastErr ?: IllegalStateException("调用 $action 失败"))
    }
}

internal enum class RemoteStreamStatus {
    Connecting,
    WaitingApproval,
    Live,
    Error,
    Closed,
}

internal class RemoteScreenStreamClient(
    private val context: Context,
    private val deviceId: String,
    private val isPhoneTarget: Boolean,
    private var preferH264: Boolean,
    private val overrideBaseUrl: String = "",
    initialFps: Int = if (isPhoneTarget) 10 else 60,
    initialBitrateKbps: Int = 12_000,
    private val onStatus: (RemoteStreamStatus, String) -> Unit,
    private val onMeta: (RemoteStreamMeta) -> Unit,
    private val onDisplaysAndControl: (List<ControlDisplayOption>, RemoteTakeoverState) -> Unit,
    private val onVirtualSessions: (List<RemoteVirtualSession>) -> Unit,
    private val onH264Packet: (keyframe: Boolean, width: Int, height: Int, ptsUs: Long, annexB: ByteArray) -> Unit,
    private val onJpegBitmap: (Bitmap) -> Unit,
    private val onInputError: (String) -> Unit,
) {
    companion object {
        private const val TAG = "AstmoraRemoteWS"
        private const val WS_BIN_H264_MAGIC: Byte = 0x02
        private const val VIDEO_FLAG_KEYFRAME = 0x01
        private const val H264_HEADER_BYTES = 14
    }

    private val wsClient = OkHttpClient.Builder()
        .socketFactory(TcpNoDelaySocketFactory())
        .pingInterval(15, TimeUnit.SECONDS)
        .connectTimeout(8, TimeUnit.SECONDS)
        .readTimeout(0, TimeUnit.MILLISECONDS)
        .build()

    private val mainHandler = Handler(Looper.getMainLooper())
    @Volatile
    private var closed = false
    @Volatile
    private var fatalClosed = false
    @Volatile
    private var socket: WebSocket? = null
    private var retryCount = 0
    private var activeDisplay = "auto"
    private var activeDisplayId = 0
    private var targetFps = initialFps.coerceIn(1, 120)
    private var bitrateKbps = initialBitrateKbps.coerceIn(500, 50_000)
    private var maxEdge = if (isPhoneTarget) 1920 else 2560
    private var quality = if (isPhoneTarget) 74 else 82

    private val reconnectRunnable = Runnable {
        if (!closed) {
            openSocket()
        }
    }

    fun start() {
        closed = false
        fatalClosed = false
        retryCount = 0
        openSocket()
    }

    fun reconnectNow() {
        if (closed) return
        fatalClosed = false
        mainHandler.removeCallbacks(reconnectRunnable)
        socket?.cancel()
        socket = null
        retryCount = 0
        openSocket()
    }

    fun switchToJpegFallback() {
        if (closed || !preferH264) return
        preferH264 = false
        targetFps = 12
        sendConfig()
    }

    fun selectDesktopDisplay(display: String) {
        activeDisplay = display.ifBlank { "auto" }
        sendConfig()
        requestKeyframe()
    }

    fun selectPhoneDisplay(displayId: Int) {
        val nextId = displayId.coerceAtLeast(0)
        val prevId = activeDisplayId
        activeDisplayId = nextId
        if (nextId == 0 && prevId != 0 && preferH264) {
            // Re-open stream so server upgrades back from virtual-display JPEG to 60fps main-display H.264.
            reconnectNow()
        } else {
            sendConfig()
        }
    }

    fun setStreamParams(fps: Int? = null, bitrateKbps: Int? = null) {
        if (fps != null && fps > 0) {
            targetFps = fps.coerceIn(1, 120)
        }
        if (bitrateKbps != null && bitrateKbps > 0) {
            this.bitrateKbps = bitrateKbps.coerceIn(500, 50_000)
        }
        sendConfig()
    }

    fun requestKeyframe() {
        sendJson(OrgJsonObject().put("type", "keyframe"))
    }

    fun requestRefresh() {
        sendJson(OrgJsonObject().put("type", "refresh"))
        if (preferH264 && (!isPhoneTarget || activeDisplayId == 0)) {
            requestKeyframe()
        }
    }

    fun sendInput(payload: OrgJsonObject) {
        sendJson(
            OrgJsonObject()
                .put("type", "input")
                .put("payload", payload),
        )
    }

    fun sendControl(mode: String, display: String? = null, reason: String? = null) {
        val obj = OrgJsonObject()
            .put("type", "control")
            .put("mode", mode)
        if (!display.isNullOrBlank()) obj.put("display", display)
        if (!reason.isNullOrBlank()) obj.put("reason", reason)
        sendJson(obj)
    }

    fun close() {
        closed = true
        mainHandler.removeCallbacks(reconnectRunnable)
        val cur = socket
        socket = null
        cur?.close(1000, "viewer-closed")
        wsClient.dispatcher.executorService.shutdown()
    }

    private fun sendConfig() {
        val obj = OrgJsonObject().put("type", "config")
        if (isPhoneTarget) {
            obj.put("display_id", activeDisplayId)
        } else {
            obj.put("display", activeDisplay)
            obj.put("codec", if (preferH264) "h264" else "jpeg")
        }
        obj.put("fps", targetFps)
        obj.put("bitrate_kbps", bitrateKbps)
        obj.put("max_edge", maxEdge)
        obj.put("quality", quality)
        sendJson(obj)
    }

    private fun sendJson(obj: OrgJsonObject) {
        val cur = socket ?: return
        runCatching { cur.send(obj.toString()) }
    }

    private fun openSocket() {
        if (closed) return
        val cleanOverride = overrideBaseUrl.trim().trimEnd('/')
        val base = if (cleanOverride.startsWith("http://") || cleanOverride.startsWith("https://")) {
            cleanOverride
        } else {
            RemoteControlApi.resolveCandidateBaseUrls(context).firstOrNull()
        }
        if (base.isNullOrBlank()) {
            onStatus(RemoteStreamStatus.Error, "未找到可用的 Astmora 服务器地址")
            return
        }
        onStatus(RemoteStreamStatus.Connecting, "正在连接远程画面…")

        val wsBase = when {
            base.startsWith("https://") -> "wss://" + base.removePrefix("https://")
            base.startsWith("http://") -> "ws://" + base.removePrefix("http://")
            else -> "ws://$base"
        }.trimEnd('/')
        val encId = URLEncoder.encode(deviceId, "UTF-8")
        val useH264 = preferH264 && (!isPhoneTarget || activeDisplayId == 0)
        val codec = if (useH264) "h264" else "jpeg"
        val queryParts = mutableListOf(
            "codec=$codec",
            "fps=$targetFps",
            "bitrate_kbps=$bitrateKbps",
            "max_edge=$maxEdge",
            "quality=$quality",
        )
        if (isPhoneTarget) {
            queryParts.add("display_id=$activeDisplayId")
        } else if (activeDisplay.isNotBlank() && activeDisplay != "auto") {
            queryParts.add("display=${URLEncoder.encode(activeDisplay, "UTF-8")}")
        }
        val token = ServerEndpointStore.tokenForUrl(base)
        if (token.isNotBlank()) {
            queryParts.add("token=${URLEncoder.encode(token, "UTF-8")}")
        }
        val isStandaloneSession = deviceId.startsWith("session:")
        val streamTargetId = if (isStandaloneSession) deviceId.removePrefix("session:") else deviceId
        val encStreamId = URLEncoder.encode(streamTargetId, "UTF-8")
        val wsUrl = if (isStandaloneSession) {
            "$wsBase/api/control/sessions/$encStreamId/screen/stream?${queryParts.joinToString("&")}"
        } else {
            "$wsBase/api/control/devices/$encId/screen/stream?${queryParts.joinToString("&")}"
        }
        val reqBuilder = Request.Builder().url(wsUrl)
        if (token.isNotBlank()) {
            reqBuilder.header("Authorization", "Bearer $token")
        }
        socket = wsClient.newWebSocket(reqBuilder.build(), listener)
    }

    private fun scheduleReconnect(reason: String) {
        if (closed || fatalClosed) return
        val step = retryCount.coerceIn(0, 5)
        val delayMs = (700L * (1L shl step)).coerceAtMost(8000L)
        retryCount += 1
        onStatus(RemoteStreamStatus.Error, "$reason（${delayMs / 1000.0}s 后自动重连）")
        mainHandler.removeCallbacks(reconnectRunnable)
        mainHandler.postDelayed(reconnectRunnable, delayMs)
    }

    private val listener = object : WebSocketListener() {
        override fun onOpen(webSocket: WebSocket, response: Response) {
            if (closed || socket !== webSocket) {
                webSocket.close(1000, "stale")
                return
            }
            retryCount = 0
            // Stream query already carries initial codec/fps/bitrate/display; avoid sending a
            // duplicate config frame on open so the hardware encoder does not needlessly reset IDR.
            if (preferH264 && (!isPhoneTarget || activeDisplayId == 0)) {
                requestKeyframe()
            }
        }

        override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
            if (closed || socket !== webSocket) return
            if (bytes.size > H264_HEADER_BYTES && bytes[0] == WS_BIN_H264_MAGIC) {
                val flags = bytes[1].toInt() and 0xFF
                val keyframe = (flags and VIDEO_FLAG_KEYFRAME) != 0
                val width = ((bytes[2].toInt() and 0xFF) shl 8) or (bytes[3].toInt() and 0xFF)
                val height = ((bytes[4].toInt() and 0xFF) shl 8) or (bytes[5].toInt() and 0xFF)
                var ptsUs = 0L
                for (i in 6 until 14) {
                    ptsUs = (ptsUs shl 8) or (bytes[i].toLong() and 0xFFL)
                }
                val payload = bytes.substring(H264_HEADER_BYTES).toByteArray()
                onStatus(RemoteStreamStatus.Live, "")
                onH264Packet(keyframe, width, height, ptsUs, payload)
                return
            }
            val raw = bytes.toByteArray()
            val bmp = BitmapFactory.decodeByteArray(raw, 0, raw.size)
            if (bmp != null) {
                onStatus(RemoteStreamStatus.Live, "")
                onJpegBitmap(bmp)
            }
        }

        override fun onMessage(webSocket: WebSocket, text: String) {
            if (closed || socket !== webSocket) return
            try {
                val obj = OrgJsonObject(text)
                when (obj.optString("type", "")) {
                    "projection_required" -> {
                        val msg = obj.optString("message", "请在被控手机上点击「立即开始」授权 60fps 流畅投屏…")
                        onStatus(RemoteStreamStatus.WaitingApproval, msg)
                    }
                    "projection_ready" -> {
                        val msg = obj.optString("message", "已获得手机投屏授权，正在建立 60fps H.264 画面…")
                        onStatus(RemoteStreamStatus.Connecting, msg)
                    }
                    "approval_pending" -> {
                        val msg = obj.optString("message", "已向对方发送跨组远程控制请求，等待对方点击确认授权…")
                        onStatus(RemoteStreamStatus.WaitingApproval, msg)
                    }
                    "approval_granted" -> {
                        val msg = obj.optString("message", "对方已确认远程控制授权，正在建立画面…")
                        onStatus(RemoteStreamStatus.Connecting, msg)
                    }
                    "meta" -> {
                        val dispVal = obj.opt("display")
                        val dispName = when (dispVal) {
                            is String -> dispVal
                            is OrgJsonObject -> dispVal.optString("name", "")
                            else -> ""
                        }
                        onMeta(
                            RemoteStreamMeta(
                                screenWidth = obj.optInt("screenWidth", 0),
                                screenHeight = obj.optInt("screenHeight", 0),
                                imageWidth = obj.optInt("imageWidth", 0),
                                imageHeight = obj.optInt("imageHeight", 0),
                                codec = obj.optString("codec", ""),
                                display = dispName,
                                displayId = obj.optInt("displayId", 0),
                                source = obj.optString("source", ""),
                            ),
                        )
                    }
                    "control" -> {
                        val displays = parseDisplays(obj.optJSONArray("displays"))
                        val cs = obj.optJSONObject("controlState")
                        val state = RemoteTakeoverState(
                            humanTakeover = cs?.optBoolean("human_takeover", false) == true ||
                                cs?.optString("owner", "") == "human",
                            owner = cs?.optString("owner", "").orEmpty(),
                            reason = cs?.optString("reason", "").orEmpty(),
                        )
                        onDisplaysAndControl(displays, state)
                    }
                    "virtual_sessions" -> {
                        val arr = obj.optJSONArray("sessions")
                        val sessions = ArrayList<RemoteVirtualSession>()
                        if (arr != null) {
                            for (i in 0 until arr.length()) {
                                val s = arr.optJSONObject(i) ?: continue
                                val did = s.optInt("displayId", s.optInt("display_id", 0))
                                if (did <= 0) continue
                                val pkg = s.optString("pkg", "")
                                val label = s.optString("label", pkg).ifBlank { "隔离屏 #$did" }
                                sessions.add(
                                    RemoteVirtualSession(
                                        displayId = did,
                                        pkg = pkg,
                                        label = label,
                                        width = s.optInt("width", 0),
                                        height = s.optInt("height", 0),
                                    ),
                                )
                            }
                        }
                        onVirtualSessions(sessions)
                    }
                    "input_error" -> {
                        val msg = obj.optString("message", "输入下发失败")
                        if (msg.isNotBlank()) onInputError(msg)
                    }
                    "error" -> {
                        val msg = obj.optString("message", "远程画面连接错误")
                        val code = obj.optString("code", "")
                        val fatal = obj.optBoolean("fatal", false) || code.startsWith("approval_")
                        if (fatal) {
                            fatalClosed = true
                            mainHandler.removeCallbacks(reconnectRunnable)
                        }
                        if (msg.isNotBlank()) onStatus(RemoteStreamStatus.Error, msg)
                    }
                }
            } catch (err: Throwable) {
                Log.w(TAG, "parse ws text failed: ${err.message}")
            }
        }

        override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
            if (closed || socket !== webSocket) return
            socket = null
            scheduleReconnect(t.message ?: "连接中断")
        }

        override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
            if (closed || socket !== webSocket) return
            socket = null
            scheduleReconnect(reason.ifBlank { "连接已断开 ($code)" })
        }
    }

    private fun parseDisplays(arr: OrgJsonArray?): List<ControlDisplayOption> {
        if (arr == null || arr.length() == 0) return emptyList()
        val out = ArrayList<ControlDisplayOption>(arr.length())
        for (i in 0 until arr.length()) {
            val d = arr.optJSONObject(i) ?: continue
            val name = d.optString("name", "").trim()
            if (name.isEmpty()) continue
            val primary = d.optBoolean("primary", false)
            val isVirtual = d.optBoolean("is_virtual", false) || name == "@virtual"
            val w = d.optInt("width", 0)
            val h = d.optInt("height", 0)
            val shortName = name.removePrefix("\\\\.\\")
            val label = when {
                isVirtual -> "隔离屏"
                primary -> "主屏幕 ($shortName)"
                else -> shortName
            }
            out.add(ControlDisplayOption(name = name, label = label, width = w, height = h, primary = primary))
        }
        return out
    }
}
