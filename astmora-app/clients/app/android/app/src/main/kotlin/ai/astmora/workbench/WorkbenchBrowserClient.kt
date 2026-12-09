package ai.astmora.workbench

import android.content.Context
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.Immutable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.json.put
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone
import java.util.concurrent.TimeUnit

@Immutable
data class BrowserOpenEvent(
    val url: String,
    val displayUrl: String = "",
    val title: String = "",
    val agentId: String = "",
    val sessionId: String = "",
)

@Immutable
data class BrowserTabItem(
    val id: String,
    val url: String,
    val title: String = "",
    val active: Boolean = false,
    val consoleErrors: Int = 0,
    val networkFailed: Int = 0,
)

@Immutable
data class BrowserViewportInfo(
    val width: Int = 390,
    val height: Int = 720,
    val dpr: Double = 2.0,
    val maxDpr: Double = 2.0,
    val target: String = "",
)

@Immutable
data class BrowserControlState(
    val mode: String = "agent",
    val owner: String = "",
    val reason: String = "",
    val activeAction: String = "",
    val updatedAtMs: Long = 0L,
)

@Immutable
data class BrowserBackendState(
    val mode: String = "managed",
    val cdpUrl: String = "",
    val connected: Boolean = false,
    val maxDpr: Double = 2.0,
)

@Immutable
data class BrowserTelemetrySummary(
    val consoleErrors: Int = 0,
    val consoleWarnings: Int = 0,
    val consoleTotal: Int = 0,
    val networkFailed: Int = 0,
    val networkTotal: Int = 0,
)

@Immutable
data class BrowserStateSnapshot(
    val tabs: List<BrowserTabItem> = emptyList(),
    val active: BrowserTabItem? = null,
    val control: BrowserControlState = BrowserControlState(),
    val backend: BrowserBackendState = BrowserBackendState(),
    val policyMode: String = "auto",
    val telemetry: BrowserTelemetrySummary = BrowserTelemetrySummary(),
)

@Immutable
data class BrowserConsoleLogEntry(
    val tsMs: Long = 0L,
    val level: String = "log",
    val text: String = "",
    val source: String = "",
    val url: String = "",
    val line: Int? = null,
)

@Immutable
data class BrowserNetworkLogEntry(
    val requestId: String = "",
    val tsMs: Long = 0L,
    val method: String = "GET",
    val url: String = "",
    val resourceType: String = "",
    val status: Int? = null,
    val statusText: String = "",
    val durationMs: Double? = null,
    val failed: Boolean = false,
    val errorText: String = "",
)

@Immutable
data class BrowserLogsSnapshot(
    val console: List<BrowserConsoleLogEntry> = emptyList(),
    val network: List<BrowserNetworkLogEntry> = emptyList(),
    val summary: BrowserTelemetrySummary = BrowserTelemetrySummary(),
)

@Immutable
data class BrowserElementRect(
    val x: Double = 0.0,
    val y: Double = 0.0,
    val width: Double = 0.0,
    val height: Double = 0.0,
)

@Immutable
data class BrowserInspectedElement(
    val tag: String = "",
    val id: String = "",
    val classes: List<String> = emptyList(),
    val role: String = "",
    val ariaLabel: String = "",
    val selector: String = "",
    val text: String = "",
    val outerHtml: String = "",
    val rect: BrowserElementRect = BrowserElementRect(),
    val styles: Map<String, String> = emptyMap(),
    val url: String = "",
    val title: String = "",
)

internal fun normalizeBrowserAddress(raw: String): String {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return ""
    if (trimmed.startsWith("http://", ignoreCase = true) ||
        trimmed.startsWith("https://", ignoreCase = true) ||
        trimmed.startsWith("file://", ignoreCase = true) ||
        trimmed.startsWith("/")
    ) {
        return trimmed
    }
    if (Regex("^:\\d{2,5}(?:[/?#].*)?$").matches(trimmed)) {
        return "http://127.0.0.1$trimmed"
    }
    if (Regex("^[a-zA-Z][a-zA-Z0-9+.-]*:(?!\\d{1,5}(?:[/?#]|$))").containsMatchIn(trimmed)) {
        return ""
    }
    val hostPort = trimmed.substringBefore('/').substringBefore('?').substringBefore('#').lowercase(Locale.ROOT)
    val host = if (hostPort.startsWith("[")) {
        hostPort.substring(0, (hostPort.indexOf(']').takeIf { it >= 0 } ?: (hostPort.length - 1)) + 1)
    } else {
        hostPort.substringBefore(':')
    }
    val isLocal = host == "localhost" ||
        host == "127.0.0.1" ||
        host == "0.0.0.0" ||
        host == "[::1]" ||
        host.endsWith(".local") ||
        host.startsWith("10.") ||
        host.startsWith("192.168.") ||
        Regex("^172\\.(1[6-9]|2\\d|3[01])\\.").containsMatchIn(host)
    return "${if (isLocal) "http" else "https"}://$trimmed"
}

internal fun browserStreamUrlsForCandidates(wsUrls: List<String>): List<String> =
    wsUrls.mapNotNull { raw ->
        val clean = raw.trim().trimEnd('/')
        if (clean.isEmpty()) return@mapNotNull null
        when {
            clean.endsWith("/api/browser/stream") -> clean
            clean.endsWith("/ws") -> clean.removeSuffix("/ws") + "/api/browser/stream"
            else -> "$clean/api/browser/stream"
        }
    }.distinct()

private fun JsonObject.bStr(key: String, default: String = ""): String =
    (this[key] as? JsonPrimitive)?.takeUnless { it is JsonNull }?.contentOrNull ?: default

private fun JsonObject.bInt(key: String, default: Int = 0): Int =
    (this[key] as? JsonPrimitive)?.intOrNull ?: default

private fun JsonObject.bIntOrNull(key: String): Int? =
    (this[key] as? JsonPrimitive)?.intOrNull

private fun JsonObject.bLong(key: String, default: Long = 0L): Long =
    (this[key] as? JsonPrimitive)?.longOrNull ?: default

private fun JsonObject.bDouble(key: String, default: Double = 0.0): Double =
    (this[key] as? JsonPrimitive)?.doubleOrNull ?: default

private fun JsonObject.bDoubleOrNull(key: String): Double? =
    (this[key] as? JsonPrimitive)?.doubleOrNull

private fun JsonObject.bBool(key: String, default: Boolean = false): Boolean =
    (this[key] as? JsonPrimitive)?.booleanOrNull ?: default

private fun JsonObject.bObj(key: String): JsonObject? = this[key] as? JsonObject
private fun JsonObject.bArr(key: String): JsonArray? = this[key] as? JsonArray

private fun parseBrowserTabObject(obj: JsonObject?): BrowserTabItem? {
    if (obj == null) return null
    val url = obj.bStr("url").trim()
    val id = obj.bStr("id").trim()
    if (url.isEmpty() || url == "about:blank") return null
    return BrowserTabItem(
        id = id,
        url = url,
        title = obj.bStr("title").trim(),
        active = obj.bBool("active", false),
        consoleErrors = obj.bInt("consoleErrors", 0),
        networkFailed = obj.bInt("networkFailed", 0),
    )
}

internal fun parseBrowserControlObject(obj: JsonObject?): BrowserControlState {
    if (obj == null) return BrowserControlState()
    return BrowserControlState(
        mode = obj.bStr("mode", "agent").ifBlank { "agent" },
        owner = obj.bStr("owner"),
        reason = obj.bStr("reason"),
        activeAction = obj.bStr("active_action"),
        updatedAtMs = obj.bLong("updated_at_ms", 0L),
    )
}

internal fun parseBrowserTelemetryObject(obj: JsonObject?): BrowserTelemetrySummary {
    if (obj == null) return BrowserTelemetrySummary()
    return BrowserTelemetrySummary(
        consoleErrors = obj.bInt("consoleErrors", 0),
        consoleWarnings = obj.bInt("consoleWarnings", 0),
        consoleTotal = obj.bInt("consoleTotal", 0),
        networkFailed = obj.bInt("networkFailed", 0),
        networkTotal = obj.bInt("networkTotal", 0),
    )
}

internal fun parseBrowserStateJson(raw: String): BrowserStateSnapshot? {
    val root = parseApiJsonObject(raw) ?: return null
    val tabs = root.bArr("tabs").orEmpty().mapNotNull { el ->
        parseBrowserTabObject(el as? JsonObject)
    }
    val active = tabs.firstOrNull { it.active }
        ?: parseBrowserTabObject(root.bObj("active"))?.copy(active = true)
    val backendObj = root.bObj("backend")
    val backend = BrowserBackendState(
        mode = backendObj?.bStr("mode", "managed").orEmpty().ifBlank { "managed" },
        cdpUrl = backendObj?.bStr("cdp_url").orEmpty(),
        connected = backendObj?.bBool("connected", false) ?: false,
        maxDpr = backendObj?.bDouble("max_dpr", 2.0)?.coerceIn(1.0, 4.0) ?: 2.0,
    )
    return BrowserStateSnapshot(
        tabs = tabs,
        active = active,
        control = parseBrowserControlObject(root.bObj("control")),
        backend = backend,
        policyMode = root.bObj("policy")?.bStr("mode", "auto").orEmpty().ifBlank { "auto" },
        telemetry = parseBrowserTelemetryObject(root.bObj("telemetry")),
    )
}

internal fun parseBrowserLogsJson(raw: String): BrowserLogsSnapshot {
    val root = parseApiJsonObject(raw) ?: return BrowserLogsSnapshot()
    val console = root.bArr("console").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        BrowserConsoleLogEntry(
            tsMs = row.bLong("ts_ms", 0L),
            level = row.bStr("level", "log").ifBlank { "log" },
            text = row.bStr("text"),
            source = row.bStr("source"),
            url = row.bStr("url"),
            line = row.bIntOrNull("line"),
        )
    }
    val network = root.bArr("network").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        BrowserNetworkLogEntry(
            requestId = row.bStr("request_id"),
            tsMs = row.bLong("ts_ms", 0L),
            method = row.bStr("method", "GET").ifBlank { "GET" },
            url = row.bStr("url"),
            resourceType = row.bStr("resource_type"),
            status = row.bIntOrNull("status"),
            statusText = row.bStr("status_text"),
            durationMs = row.bDoubleOrNull("duration_ms"),
            failed = row.bBool("failed", false),
            errorText = row.bStr("error_text"),
        )
    }
    val summary = parseBrowserTelemetryObject(root.bObj("summary"))
    return BrowserLogsSnapshot(console = console, network = network, summary = summary)
}

internal fun parseBrowserInspectJson(raw: String): BrowserInspectedElement? {
    val root = parseApiJsonObject(raw) ?: return null
    val el = root.bObj("element") ?: root
    val tag = el.bStr("tag").trim()
    val selector = el.bStr("selector").trim()
    if (tag.isEmpty() && selector.isEmpty()) return null
    val rectObj = el.bObj("rect")
    val stylesMap = linkedMapOf<String, String>()
    el.bObj("styles")?.forEach { (k, v) ->
        val txt = (v as? JsonPrimitive)?.takeUnless { it is JsonNull }?.contentOrNull?.trim().orEmpty()
        if (txt.isNotEmpty()) stylesMap[k] = txt
    }
    val classes = el.bArr("classes").orEmpty().mapNotNull { item ->
        (item as? JsonPrimitive)?.takeUnless { it is JsonNull }?.contentOrNull?.trim()?.ifBlank { null }
    }
    return BrowserInspectedElement(
        tag = tag,
        id = el.bStr("id"),
        classes = classes,
        role = el.bStr("role"),
        ariaLabel = el.bStr("ariaLabel"),
        selector = selector,
        text = el.bStr("text"),
        outerHtml = el.bStr("outerHtml"),
        rect = BrowserElementRect(
            x = rectObj?.bDouble("x", 0.0) ?: 0.0,
            y = rectObj?.bDouble("y", 0.0) ?: 0.0,
            width = rectObj?.bDouble("width", 0.0) ?: 0.0,
            height = rectObj?.bDouble("height", 0.0) ?: 0.0,
        ),
        styles = stylesMap,
        url = el.bStr("url"),
        title = el.bStr("title"),
    )
}

internal fun formatInspectedElementContext(el: BrowserInspectedElement): String = buildString {
    appendLine("[工作台浏览器选中元素]")
    if (el.url.isNotBlank()) appendLine("页面：${el.url}")
    val tagLine = buildString {
        append('<').append(el.tag.ifBlank { "element" }).append('>')
        if (el.id.isNotBlank()) append('#').append(el.id)
        if (el.classes.isNotEmpty()) append('.').append(el.classes.take(4).joinToString("."))
    }
    appendLine("元素：$tagLine")
    if (el.selector.isNotBlank()) appendLine("Selector：`${el.selector}`")
    if (el.text.isNotBlank()) appendLine("文本：${el.text.take(200)}")
    if (el.rect.width > 0 || el.rect.height > 0) {
        appendLine(
            "区域：${el.rect.width.toInt()}×${el.rect.height.toInt()} @ (${el.rect.x.toInt()}, ${el.rect.y.toInt()})",
        )
    }
    if (el.styles.isNotEmpty()) {
        val styleLine = el.styles.entries.take(6).joinToString("; ") { "${it.key}: ${it.value}" }
        appendLine("样式：$styleLine")
    }
}.trim()

internal fun formatBrowserLogsForAgent(logs: BrowserLogsSnapshot, pageUrl: String): String = buildString {
    appendLine("[工作台浏览器 Console / Network 异常排查]")
    if (pageUrl.isNotBlank()) appendLine("页面：$pageUrl")
    val errs = logs.console.filter {
        it.level.equals("error", ignoreCase = true) ||
            it.level.equals("exception", ignoreCase = true) ||
            it.level.equals("warning", ignoreCase = true) ||
            it.level.equals("warn", ignoreCase = true)
    }.takeLast(12)
    if (errs.isNotEmpty()) {
        appendLine("\nConsole 异常 (${errs.size})：")
        errs.forEach { row ->
            append("- [${row.level}] ${row.text.take(240)}")
            if (row.url.isNotBlank()) {
                append(" (${row.url.substringAfterLast('/')}")
                if (row.line != null) append(":${row.line}")
                append(')')
            }
            appendLine()
        }
    }
    val failedNet = logs.network.filter { it.failed || (it.status != null && it.status >= 400) }.takeLast(12)
    if (failedNet.isNotEmpty()) {
        appendLine("\nNetwork 失败 (${failedNet.size})：")
        failedNet.forEach { row ->
            val code = row.status?.toString() ?: "ERR"
            appendLine("- ${row.method} $code ${row.url.take(180)} ${row.errorText}".trim())
        }
    }
    if (errs.isEmpty() && failedNet.isEmpty()) {
        appendLine("当前页面暂无 Console 错误或失败请求（Console ${logs.console.size} 条，Network ${logs.network.size} 条）。")
    }
    append("\n请帮我定位原因并给出修复方案。")
}.trim()

internal class BrowserStreamWatch(
    private val client: OkHttpClient,
    private val urlsProvider: () -> List<String>,
    private val onStatus: (String) -> Unit,
    private val onFrame: (ByteArray) -> Unit,
    private val onViewport: (BrowserViewportInfo) -> Unit,
    private val onControl: (BrowserControlState) -> Unit,
    private val onTelemetry: (BrowserTelemetrySummary) -> Unit,
    private val onResync: () -> Unit,
    private val onError: (String) -> Unit,
) {
    private val handler = Handler(Looper.getMainLooper())
    private var active = false
    private var socket: WebSocket? = null
    private var candidateIndex = 0

    fun start() {
        if (active) return
        active = true
        candidateIndex = 0
        handler.post { connect() }
    }

    fun cancel() {
        active = false
        handler.removeCallbacksAndMessages(null)
        socket?.close(1000, "browser-closed")
        socket = null
    }

    fun sendInput(payload: JsonObject): Boolean {
        val ws = socket ?: return false
        return ws.send(payload.toString())
    }

    private fun connect() {
        if (!active) return
        val urls = browserStreamUrlsForCandidates(urlsProvider())
        if (urls.isEmpty()) {
            onStatus("error")
            onError("没有可用的服务端地址")
            return
        }
        candidateIndex %= urls.size
        val target = urls[candidateIndex]
        onStatus("connecting")
        val attemptClient = client.newBuilder()
            .connectTimeout(5, TimeUnit.SECONDS)
            .readTimeout(0, TimeUnit.MILLISECONDS)
            .build()
        socket = attemptClient.newWebSocket(
            Request.Builder().url(target).build(),
            object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    handler.post {
                        if (!active || socket !== webSocket) return@post
                        candidateIndex = 0
                        onStatus("live")
                    }
                }

                override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                    if (!active || socket !== webSocket) return
                    val payload = bytes.toByteArray()
                    onFrame(payload)
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    if (!active || socket !== webSocket) return
                    val msg = parseApiJsonObject(text) ?: return
                    when (msg.bStr("type")) {
                        "viewport" -> {
                            val w = msg.bInt("width", 0)
                            val h = msg.bInt("height", 0)
                            if (w > 0 && h > 0) {
                                val vp = BrowserViewportInfo(
                                    width = w,
                                    height = h,
                                    dpr = msg.bDouble("dpr", 1.0).coerceAtLeast(1.0),
                                    maxDpr = msg.bDouble("max_dpr", 2.0).coerceIn(1.0, 4.0),
                                    target = msg.bStr("target"),
                                )
                                handler.post { if (active) onViewport(vp) }
                            }
                        }
                        "control" -> {
                            val ctl = parseBrowserControlObject(msg.bObj("control"))
                            handler.post { if (active) onControl(ctl) }
                        }
                        "telemetry" -> {
                            val tel = parseBrowserTelemetryObject(msg.bObj("telemetry"))
                            handler.post { if (active) onTelemetry(tel) }
                        }
                        "resync" -> handler.post { if (active) onResync() }
                        "error", "input_error" -> {
                            val errMsg = msg.bStr("message").ifBlank { "浏览器流中断" }
                            handler.post {
                                if (!active) return@post
                                if (msg.bStr("type") == "error") onStatus("error")
                                onError(errMsg)
                            }
                        }
                    }
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    handler.post {
                        if (!active || socket !== webSocket) return@post
                        socket = null
                        onStatus("error")
                        val latest = browserStreamUrlsForCandidates(urlsProvider()).ifEmpty { urls }
                        candidateIndex = (candidateIndex + 1) % latest.size
                        handler.postDelayed({ connect() }, 1_800L)
                    }
                }

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                    handler.post {
                        if (!active || socket !== webSocket) return@post
                        socket = null
                        onStatus("idle")
                        handler.postDelayed({ connect() }, 1_800L)
                    }
                }
            },
        )
    }
}

internal object WorkbenchBrowserApi {
    suspend fun getState(): Result<BrowserStateSnapshot> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = WorkbenchApi.rawJsonRequest("/api/browser/state")
            if (code !in 200..299) error(WorkbenchApi.parseErrorMessage(body, "浏览器状态没有读到"))
            parseBrowserStateJson(body) ?: BrowserStateSnapshot()
        }
    }

    suspend fun openUrl(
        rawUrlOrPath: String,
        newTab: Boolean = false,
    ): Result<String> = withContext(Dispatchers.IO) {
        runCatching {
            val normalized = normalizeBrowserAddress(rawUrlOrPath)
            if (normalized.isEmpty()) error("请输入有效的网址或本地路径")
            val payload = buildJsonObject {
                put("url", normalized)
                put("new_tab", newTab)
            }
            val (code, body) = WorkbenchApi.rawJsonRequest(
                "/api/browser/open",
                method = "POST",
                body = payload,
                readTimeoutMs = 30_000L,
            )
            if (code !in 200..299) error(WorkbenchApi.parseErrorMessage(body, "打开网页失败"))
            parseApiJsonObject(body)?.bStr("url").orEmpty().ifBlank { normalized }
        }
    }

    suspend fun activateTab(tabId: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = WorkbenchApi.rawJsonRequest(
                "/api/browser/tabs/${android.net.Uri.encode(tabId)}/activate",
                method = "POST",
            )
            if (code !in 200..299) error(WorkbenchApi.parseErrorMessage(body, "切换标签页失败"))
        }
    }

    suspend fun closeTab(tabId: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = WorkbenchApi.rawJsonRequest(
                "/api/browser/tabs/${android.net.Uri.encode(tabId)}",
                method = "DELETE",
            )
            if (code !in 200..299) error(WorkbenchApi.parseErrorMessage(body, "关闭标签页失败"))
        }
    }

    suspend fun navigate(action: String, tabId: String? = null): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("action", action)
                if (!tabId.isNullOrBlank()) put("tab_id", tabId)
            }
            val (code, body) = WorkbenchApi.rawJsonRequest("/api/browser/navigate", "POST", payload)
            if (code !in 200..299) error(WorkbenchApi.parseErrorMessage(body, "页面导航失败"))
        }
    }

    suspend fun resize(
        width: Int,
        height: Int,
        dpr: Double = 2.0,
        mobile: Boolean = true,
        tabId: String? = null,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("width", width)
                put("height", height)
                put("dpr", dpr)
                put("mobile", mobile)
                if (!tabId.isNullOrBlank()) put("tab_id", tabId)
            }
            val (code, body) = WorkbenchApi.rawJsonRequest("/api/browser/resize", "POST", payload)
            if (code !in 200..299) error(WorkbenchApi.parseErrorMessage(body, "调整视口失败"))
        }
    }

    suspend fun inspectElement(
        x: Double,
        y: Double,
        tabId: String? = null,
    ): Result<BrowserInspectedElement> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("x", x)
                put("y", y)
                if (!tabId.isNullOrBlank()) put("tab_id", tabId)
            }
            val (code, body) = WorkbenchApi.rawJsonRequest("/api/browser/inspect", "POST", payload)
            if (code !in 200..299) error(WorkbenchApi.parseErrorMessage(body, "拾取元素失败"))
            parseBrowserInspectJson(body) ?: error("当前位置没有可拾取的页面元素")
        }
    }

    suspend fun getLogs(
        tabId: String? = null,
        clear: Boolean = false,
    ): Result<BrowserLogsSnapshot> = withContext(Dispatchers.IO) {
        runCatching {
            val qs = buildList {
                if (!tabId.isNullOrBlank()) add("tab_id=${android.net.Uri.encode(tabId)}")
                if (clear) add("clear=true")
            }.joinToString("&")
            val path = if (qs.isEmpty()) "/api/browser/logs" else "/api/browser/logs?$qs"
            val (code, body) = WorkbenchApi.rawJsonRequest(path)
            if (code !in 200..299) error(WorkbenchApi.parseErrorMessage(body, "日志读取失败"))
            parseBrowserLogsJson(body)
        }
    }

    suspend fun setControlMode(
        mode: String,
        reason: String = "",
    ): Result<BrowserControlState> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("mode", mode)
                if (reason.isNotBlank()) put("reason", reason)
            }
            val (code, body) = WorkbenchApi.rawJsonRequest("/api/browser/control", "POST", payload)
            if (code !in 200..299) error(WorkbenchApi.parseErrorMessage(body, "切换控制权失败"))
            parseBrowserControlObject(parseApiJsonObject(body)?.bObj("control"))
        }
    }

    suspend fun setPolicyMode(mode: String): Result<String> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject { put("mode", mode) }
            val (code, body) = WorkbenchApi.rawJsonRequest("/api/browser/policy", "POST", payload)
            if (code !in 200..299) error(WorkbenchApi.parseErrorMessage(body, "更新权限策略失败"))
            parseApiJsonObject(body)?.bObj("policy")?.bStr("mode", mode).orEmpty().ifBlank { mode }
        }
    }

    fun watchStream(
        context: Context,
        onStatus: (String) -> Unit,
        onFrame: (ByteArray) -> Unit,
        onViewport: (BrowserViewportInfo) -> Unit,
        onControl: (BrowserControlState) -> Unit,
        onTelemetry: (BrowserTelemetrySummary) -> Unit,
        onResync: () -> Unit,
        onError: (String) -> Unit,
    ): BrowserStreamWatch {
        ServerEndpointStore.init(context)
        return BrowserStreamWatch(
            client = WorkbenchApi.httpClient,
            urlsProvider = { ServerEndpointStore.candidateWebSocketUrls(context) },
            onStatus = onStatus,
            onFrame = onFrame,
            onViewport = onViewport,
            onControl = onControl,
            onTelemetry = onTelemetry,
            onResync = onResync,
            onError = onError,
        )
    }
}

/**
 * Parse RFC3339 / ISO-8601 timestamps (with optional fractional seconds and `Z` or `±HH:MM` offset)
 * to epoch milliseconds in a JVM/Android API 24+ safe way without relying on desugared java.time.
 */
internal fun parseIsoTimestampMillis(raw: String): Long? {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return null
    val match = Regex(
        "^(\\d{4})-(\\d{2})-(\\d{2})[T ](\\d{2}):(\\d{2}):(\\d{2})(?:\\.(\\d+))?(Z|[+-]\\d{2}:?\\d{2})?$",
    ).matchEntire(trimmed) ?: return null
    val year = match.groupValues[1].toIntOrNull() ?: return null
    val month = match.groupValues[2].toIntOrNull() ?: return null
    val day = match.groupValues[3].toIntOrNull() ?: return null
    val hour = match.groupValues[4].toIntOrNull() ?: return null
    val minute = match.groupValues[5].toIntOrNull() ?: return null
    val second = match.groupValues[6].toIntOrNull() ?: return null
    val frac = match.groupValues[7]
    val ms = when {
        frac.isEmpty() -> 0
        frac.length >= 3 -> frac.substring(0, 3).toIntOrNull() ?: 0
        else -> frac.padEnd(3, '0').toIntOrNull() ?: 0
    }
    val tzRaw = match.groupValues[8]
    val tz = when {
        tzRaw.isEmpty() -> TimeZone.getDefault()
        tzRaw.equals("Z", ignoreCase = true) -> TimeZone.getTimeZone("UTC")
        else -> {
            val clean = if (tzRaw.length == 5) "${tzRaw.substring(0, 3)}:${tzRaw.substring(3)}" else tzRaw
            TimeZone.getTimeZone("GMT$clean")
        }
    }
    val cal = java.util.Calendar.getInstance(tz, Locale.US).apply {
        isLenient = false
        clear()
        set(year, month - 1, day, hour, minute, second)
        set(java.util.Calendar.MILLISECOND, ms)
    }
    return runCatching { cal.timeInMillis }.getOrNull()
}

internal fun formatLocalShortClock(iso: String, timeZone: TimeZone = TimeZone.getDefault()): String {
    val ms = parseIsoTimestampMillis(iso) ?: return ""
    val fmt = SimpleDateFormat("HH:mm", Locale.getDefault()).apply { this.timeZone = timeZone }
    return fmt.format(Date(ms))
}

internal fun formatLocalShortDateTime(iso: String, timeZone: TimeZone = TimeZone.getDefault()): String {
    val ms = parseIsoTimestampMillis(iso) ?: return ""
    val fmt = SimpleDateFormat("MM-dd HH:mm", Locale.getDefault()).apply { this.timeZone = timeZone }
    return fmt.format(Date(ms))
}

internal fun formatScheduleCountdown(iso: String, nowMs: Long = System.currentTimeMillis()): String {
    val targetMs = parseIsoTimestampMillis(iso) ?: return ""
    val diffSec = (targetMs - nowMs) / 1000L
    return when {
        diffSec <= 0L -> "即将触发"
        diffSec < 60L -> "${diffSec}s 后"
        diffSec < 3600L -> "${diffSec / 60L}m 后"
        diffSec < 86400L -> {
            val h = diffSec / 3600L
            val m = (diffSec % 3600L) / 60L
            if (m > 0L) "${h}h ${m}m 后" else "${h}h 后"
        }
        else -> "${diffSec / 86400L} 天后"
    }
}

internal fun formatDurationSpan(startIso: String, endIso: String): String {
    val s = parseIsoTimestampMillis(startIso) ?: return ""
    val e = parseIsoTimestampMillis(endIso) ?: return ""
    val diffSec = ((e - s) / 1000L).coerceAtLeast(0L)
    return when {
        diffSec < 60L -> "${diffSec}s"
        diffSec < 3600L -> "${diffSec / 60L}m ${diffSec % 60L}s"
        else -> "${diffSec / 3600L}h ${(diffSec % 3600L) / 60L}m"
    }
}
