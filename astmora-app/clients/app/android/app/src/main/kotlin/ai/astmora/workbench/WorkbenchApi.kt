package ai.astmora.workbench

import android.content.Context
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import androidx.compose.runtime.Immutable
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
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
import okhttp3.Call
import okhttp3.EventListener
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.MultipartBody
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import java.io.IOException
import java.net.Inet4Address
import java.net.NetworkInterface
import java.net.SocketTimeoutException
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.UUID
import java.util.concurrent.TimeUnit

@Immutable
@Serializable
data class SessionWindowMeta(
    val kind: String = "",
    val capability: String = "",
    val updatedAt: String = "",
    val entryCount: Int = 0,
    val status: String = "",
)

@Immutable
data class AgentSummary(
    val id: String,
    val name: String,
    val nickname: String = "",
    val role: String,
    val status: String,
    val model: String,
    val reasoningEffort: String,
    val coordinatorEnabled: Boolean,
    val updatedAt: String,
    val windows: List<String>,
    val deviceId: String = "",
    val windowClients: Map<String, String> = emptyMap(),
    val windowAcpDevices: Map<String, String> = emptyMap(),
    val windowAcpAgents: Map<String, String> = emptyMap(),
    val windowAcpModes: Map<String, String> = emptyMap(),
    val windowAcpModels: Map<String, String> = emptyMap(),
    val windowTitles: Map<String, String> = emptyMap(),
    val windowStatuses: Map<String, String> = emptyMap(),
    val windowMeta: Map<String, SessionWindowMeta> = emptyMap(),
    val trigger: String = "event_only",
    val plugins: List<String> = emptyList(),
)

@Immutable
data class ServiceNoticeItem(
    val id: String,
    val level: String,
    val attentionLevel: String,
    val category: String,
    val title: String,
    val detail: String,
    val agentId: String,
    val agentName: String,
    val sessionId: String,
    val count: Int,
    val createdAt: String,
    val updatedAt: String,
    val read: Boolean,
)

@Immutable
data class ServiceNoticeListData(
    val items: List<ServiceNoticeItem>,
    val unreadCount: Int,
    val total: Int,
)

@Immutable
data class CapabilityBlueprintItem(
    val id: String,
    val name: String,
    val description: String,
    val persona: String,
    val workflow: String,
    val trigger: String,
    val plugins: List<String>,
)

@Immutable
data class SessionContextTelemetry(
    val estimatedTokens: Long,
    val maxTokens: Long,
    val softThresholdTokens: Long,
    val messageCount: Int,
    val toolCount: Int,
    val hardThresholdTokens: Long = 0L,
    val hotMemoryTokens: Long = 0L,
    val prunedSavedTokens: Long = 0L,
    val entriesTokens: Long = 0L,
    val toolsTokens: Long = 0L,
    val systemStaticTokens: Long = 0L,
    val softExceeded: Boolean = false,
    val hardExceeded: Boolean = false,
    val usageRatio: Double = 0.0,
) {
    val watermarkPct: Int
        get() = when {
            usageRatio > 0.0 -> (usageRatio * 100.0).toInt().coerceIn(0, 100)
            maxTokens <= 0L -> 0
            else -> ((estimatedTokens * 100L) / maxTokens).toInt().coerceIn(0, 100)
        }
}

@Immutable
data class McpServerItem(
    val id: String,
    val name: String,
    val transport: String = "stdio",
    val command: String = "",
    val url: String = "",
    val enabled: Boolean = true,
)

@Immutable
data class McpProbeResult(
    val ok: Boolean,
    val toolsCount: Int = 0,
    val error: String = "",
)

@Immutable
data class ServerHistorySearchHit(
    val agentId: String,
    val sessionId: String,
    val role: String,
    val content: String,
    val createdAt: String,
    val seq: Long = 0L,
)

@Immutable
data class HotMemoryData(
    val scope: String,
    val path: String = "",
    val content: String = "",
)

@Immutable
data class AgentForkItem(
    val sessionId: String,
    val status: String,
    val task: String,
    val summary: String,
)

@Immutable
data class AcpOptionItem(
    val id: String,
    val name: String,
)

@Immutable
data class ApiProviderGroup(
    val id: String,
    val name: String,
    val models: List<String> = emptyList(),
)

@Immutable
data class LlmProviderItem(
    val id: String,
    val vendor: String,
    val baseUrl: String,
    val hasApiKey: Boolean,
    val defaultProtocol: String,
    val enabled: Boolean,
    val builtin: Boolean = false,
)

@Immutable
data class ConfigCategoryItem(
    val id: String,
    val label: String,
    val description: String,
)

@Immutable
data class ConfigCenterItem(
    val key: String,
    val category: String,
    val label: String,
    val description: String,
    val value: String,
    val hasValue: Boolean,
    val defaultValue: String,
    val isSecret: Boolean,
    val isBuiltin: Boolean,
    val injectEnv: Boolean,
    val enabled: Boolean,
    val effect: String,
    val source: String,
    val activeInEnv: Boolean,
    val restartPending: Boolean,
    val updatedAt: String,
)

@Immutable
data class ConfigSecurityPolicy(
    val mode: String,
    val allowInteractiveApprovals: Boolean,
    val enableOsSandbox: Boolean,
    val allowApprovalKeys: List<String> = emptyList(),
    val denyRules: List<String> = emptyList(),
)

@Immutable
data class SecuritySandboxStatus(
    val backend: String,
    val abiVersion: Int? = null,
    val enforced: Boolean = false,
    val note: String = "",
)

@Immutable
data class ProjectHookItem(
    val id: String,
    val event: String,
    val tools: List<String> = emptyList(),
    val pathGlobs: List<String> = emptyList(),
    val command: String = "",
    val timeoutSecs: Int = 10,
    val blocking: Boolean = false,
    val description: String = "",
)

@Immutable
data class SecurityPolicySnapshot(
    val policy: ConfigSecurityPolicy,
    val sandbox: SecuritySandboxStatus,
    val projectPolicyPath: String = "",
    val loadedFiles: List<String> = emptyList(),
    val hooks: List<ProjectHookItem> = emptyList(),
    val warnings: List<String> = emptyList(),
)

@Immutable
data class SecurityApprovalItem(
    val id: String,
    val agentId: String,
    val sessionId: String,
    val toolName: String,
    val risk: String,
    val reason: String,
    val summary: String,
    val approvalKey: String,
    val createdAt: String = "",
    val title: String = "",
    val source: String = "",
    val category: String = "",
    val stageIndex: Int = 0,
    val stageTotal: Int = 0,
    val stageLabel: String = "",
    val details: List<Pair<String, String>> = emptyList(),
    val allowedDecisions: List<String> = emptyList(),
    val downgradeLabel: String = "",
)

@Immutable
data class DecisionWsSignal(
    val kind: String,
    val id: String,
    val created: Boolean,
    val shouldPopup: Boolean,
)

@Immutable
data class AttentionItemData(
    val id: String,
    val title: String,
    val detail: String = "",
    val dagId: String = "",
    val dagNodeId: String = "",
    val startedAt: String = "",
    val switchedAt: String = "",
)

@Immutable
data class WindowAttentionItem(
    val agentId: String,
    val agentName: String,
    val sessionId: String,
    val sessionKind: String = "main",
    val running: Boolean = false,
    val goal: String = "",
    val currentFocus: AttentionItemData? = null,
    val deferredStack: List<AttentionItemData> = emptyList(),
    val updatedAt: String = "",
)

@Immutable
data class DagNodeItem(
    val dagId: String,
    val id: String,
    val title: String,
    val detail: String = "",
    val dependsOn: List<String> = emptyList(),
    val status: String = "pending",
    val windowAgentId: String = "",
    val windowSessionId: String = "",
    val startedAt: String = "",
    val finishedAt: String = "",
    val resultSummary: String = "",
)

@Immutable
data class BoardDagItem(
    val id: String,
    val title: String,
    val detail: String = "",
    val ownerAgentId: String = "",
    val sessionId: String = "main",
    val status: String = "active",
    val nodes: List<DagNodeItem> = emptyList(),
    val startedAt: String = "",
    val finishedAt: String = "",
    val archivedAt: String = "",
)

@Immutable
data class BoardScheduleItem(
    val id: String,
    val agentId: String = "",
    val content: String = "",
    val cron: String = "",
    val nextFireAt: String = "",
)

@Immutable
data class BoardCountsData(
    val busyWindows: Int = 0,
    val suspendedTotal: Int = 0,
    val activeDags: Int = 0,
    val archivedDags: Int = 0,
    val runningNodes: Int = 0,
    val upcomingSchedules: Int = 0,
)

@Immutable
data class BoardSnapshotData(
    val windows: List<WindowAttentionItem> = emptyList(),
    val activeDags: List<BoardDagItem> = emptyList(),
    val archivedDags: List<BoardDagItem> = emptyList(),
    val schedules: List<BoardScheduleItem> = emptyList(),
    val counts: BoardCountsData = BoardCountsData(),
)

@Immutable
data class ConfigCenterData(
    val items: List<ConfigCenterItem>,
    val categories: List<ConfigCategoryItem>,
    val configuredCount: Int,
    val injectedCount: Int,
    val restartPendingCount: Int,
    val providersCount: Int,
    val modelsCount: Int,
    val defaultModel: String,
    val securityPolicy: ConfigSecurityPolicy,
)

@Immutable
data class AcpAgentOption(
    val id: String,
    val name: String,
    val available: Boolean,
    val modes: List<AcpOptionItem> = emptyList(),
    val models: List<AcpOptionItem> = emptyList(),
    val currentMode: String = "",
    val currentModel: String = "",
)

@Immutable
data class WorkClient(
    val id: String,
    val role: String,
    val name: String,
    val online: Boolean,
    val os: String = "",
    val isLocal: Boolean = false,
    val acpAgents: List<AcpAgentOption> = emptyList(),
    /** Peer address reported by the host (LAN IP), used to match auto-discovered hosts. */
    val address: String = "",
    val meshNodeId: String = "",
)

@Immutable
data class ChatMessage(
    val id: String,
    val mine: Boolean,
    val text: String,
    val at: String,
    val kind: String,
    val detail: String = "",
    val stop: String = "",
    val ok: Boolean? = null,
    val deviceName: String = "",
    val deviceKind: String = "",
)

@Immutable
data class JournalPage(
    val messages: List<ChatMessage>,
    val hasMore: Boolean,
)

@Immutable
data class RegisteredDevice(
    val id: String,
    val name: String,
    val kind: String,
    val online: Boolean,
    val connections: Int,
    val lastSeen: String,
)

@Immutable
data class AppUpdate(
    val version: String,
    val versionCode: Long,
    val size: Long,
    val sha256: String,
    val url: String,
    val notes: String = "",
    val source: String = "center",
    val forceUpdate: Boolean = false,
)

@Immutable
data class WorkspaceFileEntry(
    val name: String,
    val path: String,
    val kind: String,
    val size: Long,
    val modifiedAt: String,
    val revision: String,
)

@Immutable
data class WorkspaceFileListing(
    val path: String,
    val rootPath: String,
    val items: List<WorkspaceFileEntry>,
    val total: Int,
)

internal sealed interface WorkspaceFilePreview {
    data class Text(val content: String, val revision: String, val writable: Boolean) : WorkspaceFilePreview
    data class Image(val bytes: ByteArray) : WorkspaceFilePreview
    data class Unsupported(val message: String) : WorkspaceFilePreview
}

@Immutable
data class ChatStreamEvent(
    val event: String = "",
    val content: String = "",
    val text: String = "",
    val message: String = "",
    val detail: String = "",
    val name: String = "",
    val output: String = "",
    val callId: String = "",
    val ok: Boolean = true,
    val calls: List<ChatStreamToolCall> = emptyList(),
    val usage: TurnTokenUsage? = null,
)

/** SSE `type: "usage"`（RuntimeEvent::Usage）负载，字段与系统端 TokenUsage 一致。 */
@Immutable
data class TurnTokenUsage(
    val promptTokens: Long = 0L,
    val completionTokens: Long = 0L,
    val totalTokens: Long = 0L,
    val cachedTokens: Long = 0L,
    val reasoningTokens: Long = 0L,
)

/** 对齐系统端 formatUsageSummary：`上下文 1.2k · 输出 340 · 缓存 63% · 思考 5.1k`。 */
internal fun formatTurnUsageSummary(usage: TurnTokenUsage?): String {
    val u = usage ?: return ""
    if (u.promptTokens <= 0 && u.completionTokens <= 0 && u.totalTokens <= 0) return ""
    val parts = mutableListOf<String>()
    if (u.promptTokens > 0 && u.completionTokens > 0) {
        parts += "上下文 ${formatTurnTokenCount(u.promptTokens)} · 输出 ${formatTurnTokenCount(u.completionTokens)}"
    } else {
        parts += "${formatTurnTokenCount(u.totalTokens.takeIf { it > 0 } ?: u.promptTokens.takeIf { it > 0 } ?: u.completionTokens)} tokens"
    }
    if (u.cachedTokens > 0 && u.promptTokens > 0) {
        val pct = Math.round((u.cachedTokens.toDouble() / u.promptTokens) * 100.0).coerceAtMost(100L)
        parts += "缓存 $pct%"
    }
    if (u.reasoningTokens > 0) {
        parts += "思考 ${formatTurnTokenCount(u.reasoningTokens)}"
    }
    return parts.joinToString(" · ")
}

/** 对齐系统端 formatTokenCount：123 / 1.2k / 100k / 1.2M。 */
internal fun formatTurnTokenCount(tokens: Long): String {
    if (tokens <= 0) return "0"
    if (tokens < 1_000) return tokens.toString()
    if (tokens < 1_000_000) {
        val k = if (tokens >= 100_000) {
            (tokens / 1_000).toString()
        } else {
            val v = tokens / 1_000.0
            if (v >= 9.95) (v + 0.5).toLong().toString() else String.format(java.util.Locale.ROOT, "%.1f", v)
        }
        return "${k.removeSuffix(".0")}k"
    }
    val m = String.format(java.util.Locale.ROOT, "%.1f", tokens / 1_000_000.0)
    return "${m.removeSuffix(".0")}M"
}

@Immutable
data class ChatStreamToolCall(
    val callId: String,
    val name: String,
    val detail: String,
    val arguments: String,
)

internal data class WorkbenchRunFrame(
    val agentId: String,
    val session: String,
    val seq: Long,
    val part: Int,
    val replay: Boolean,
    val event: ChatStreamEvent,
)

internal data class RemoteChatRun(
    val sending: Boolean = true,
    val seen: List<Long> = emptyList(),
    val steps: List<TraceStep> = emptyList(),
    val liveAnswer: String = "",
    val assistantEntryId: String = "",
    val usage: TurnTokenUsage? = null,
)

@Immutable
data class ModelCatalogData(
    val defaultModel: String = "",
    val models: List<String> = emptyList(),
    val apiProviders: List<ApiProviderGroup> = emptyList(),
    val acpAgents: List<AcpAgentOption> = emptyList(),
)

@Immutable
data class UploadedChatFile(
    val name: String,
    val path: String,
    val url: String,
    val mime: String,
)

@Immutable
data class AudioTranscriptionResult(
    val text: String,
    val language: String = "",
    val durationSeconds: Double = 0.0,
    val model: String = "",
)

@Immutable
data class AudioVoiceOption(
    val id: String,
    val name: String,
    val language: String = "",
    val description: String = "",
)

@Immutable
data class AudioStatusSnapshot(
    val asrConfigured: Boolean = false,
    val asrAvailable: Boolean = false,
    val asrModel: String = "",
    val asrVad: String = "",
    val ttsConfigured: Boolean = false,
    val ttsAvailable: Boolean = false,
    val ttsModel: String = "",
    val ttsStreaming: Boolean = false,
    val defaultVoice: String = "vivian",
    val voiceReady: Boolean = false,
    val voiceprintAvailable: Boolean = false,
    val voiceprintEnrolled: Boolean = false,
    val voiceprintEnabled: Boolean = true,
    val voiceprintThreshold: Double = 0.58,
)

@Immutable
data class VoiceprintProfileItem(
    val id: String,
    val name: String,
    val role: String = "owner",
    val samplesCount: Int = 0,
    val totalSpeechSecs: Double = 0.0,
)

@Immutable
data class VoiceprintStatusSnapshot(
    val available: Boolean = false,
    val model: String = "",
    val enrolled: Boolean = false,
    val enabled: Boolean = true,
    val threshold: Double = 0.58,
    val profiles: List<VoiceprintProfileItem> = emptyList(),
)

@Immutable
data class VoiceprintVerifyResult(
    val enrolled: Boolean = false,
    val matched: Boolean = false,
    val score: Double = 0.0,
    val threshold: Double = 0.58,
    val speakerName: String = "",
    val speechSecs: Double = 0.0,
)

class AsrUnavailableException(message: String) : IllegalStateException(message)

@Immutable
data class PluginSummaryStats(
    val total: Int = 0,
    val enabled: Int = 0,
    val online: Int = 0,
    val attentionTotal: Int = 0,
)

@Immutable
data class InstalledPluginItem(
    val id: String,
    val name: String,
    val version: String,
    val category: String,
    val description: String,
    val origin: String,
    val removable: Boolean,
    val capabilities: List<String>,
    val tools: List<String>,
    val enabled: Boolean,
    val configured: Boolean,
    val connected: Boolean,
    val tone: String,
    val summary: String,
    val subtitle: String,
    val error: String,
)

@Immutable
data class PluginsCatalogData(
    val summary: PluginSummaryStats = PluginSummaryStats(),
    val plugins: List<InstalledPluginItem> = emptyList(),
)

@Immutable
data class MarketSourceItem(
    val id: String,
    val name: String,
    val location: String,
    val branch: String,
    val builtin: Boolean,
    val lastSyncedAt: String,
    val lastError: String,
)

@Immutable
data class MarketPluginItem(
    val id: String,
    val sourceId: String,
    val sourceName: String,
    val name: String,
    val version: String,
    val category: String,
    val tags: List<String>,
    val description: String,
    val capabilities: List<String>,
    val requiredTools: List<String>,
    val installed: Boolean,
    val installedVersion: String,
)

@Immutable
data class MarketBlueprintItem(
    val id: String,
    val sourceId: String,
    val sourceName: String,
    val name: String,
    val version: String,
    val category: String,
    val description: String,
    val requiresPlugins: List<String>,
    val installed: Boolean,
)

@Immutable
data class PluginMarketData(
    val sources: List<MarketSourceItem> = emptyList(),
    val plugins: List<MarketPluginItem> = emptyList(),
    val blueprints: List<MarketBlueprintItem> = emptyList(),
)

private class EndpointUnreachableException(cause: Throwable) : IOException(cause.message, cause)

private val apiJson = Json {
    ignoreUnknownKeys = true
    isLenient = true
}

private val prettyJson = Json {
    prettyPrint = true
    ignoreUnknownKeys = true
    isLenient = true
}

internal fun parseApiJsonObject(text: String): JsonObject? = parseJsonObject(text)

private fun parseJsonObject(text: String): JsonObject? =
    runCatching { apiJson.parseToJsonElement(text) as? JsonObject }.getOrNull()

private fun parseJsonArray(text: String): JsonArray? =
    runCatching { apiJson.parseToJsonElement(text) as? JsonArray }.getOrNull()

private fun JsonObject.str(key: String, default: String = ""): String =
    (this[key] as? JsonPrimitive)?.takeUnless { it is JsonNull }?.contentOrNull ?: default

private fun JsonObject.bool(key: String, default: Boolean = false): Boolean =
    (this[key] as? JsonPrimitive)?.booleanOrNull ?: default

private fun JsonObject.boolOrNull(key: String): Boolean? =
    (this[key] as? JsonPrimitive)?.booleanOrNull

private fun JsonObject.int(key: String, default: Int = 0): Int =
    (this[key] as? JsonPrimitive)?.intOrNull ?: default

private fun JsonObject.long(key: String, default: Long = 0L): Long =
    (this[key] as? JsonPrimitive)?.longOrNull ?: default

private fun JsonObject.double(key: String, default: Double = 0.0): Double =
    (this[key] as? JsonPrimitive)?.doubleOrNull ?: default

internal fun normalizeSessionId(agentId: String, sessionId: String): String =
    if (sessionId.isBlank() || sessionId == "user:$agentId") "main" else sessionId

private fun JsonObject.obj(key: String): JsonObject? = this[key] as? JsonObject

private fun JsonObject.arr(key: String): JsonArray? = this[key] as? JsonArray

private fun JsonObject.isMissingOrNull(key: String): Boolean =
    this[key].let { it == null || it is JsonNull }

private fun JsonElement?.asStringOrEmpty(): String = when (this) {
    null, is JsonNull -> ""
    is JsonPrimitive -> contentOrNull ?: ""
    else -> toString()
}

internal fun extractAcpAgentFromEngine(element: JsonElement?): String = when (element) {
    is JsonObject -> {
        val kind = element.str("type").trim()
        if (kind.equals("acp", ignoreCase = true)) {
            element.str("agent_id").trim().ifBlank { element.str("agent").trim() }
        } else {
            ""
        }
    }
    is JsonPrimitive -> {
        val raw = element.takeUnless { it is JsonNull }?.contentOrNull?.trim().orEmpty()
        if (raw.startsWith("acp:", ignoreCase = true)) raw.substring(4).trim() else ""
    }
    else -> ""
}

internal fun resolveUpdateUrl(baseUrl: String, pathOrUrl: String): String {
    val trimmed = pathOrUrl.trim()
    if (trimmed.isEmpty()) return ""
    return if (trimmed.startsWith("http://", ignoreCase = true) ||
        trimmed.startsWith("https://", ignoreCase = true)
    ) {
        trimmed
    } else {
        val normalizedPath = if (trimmed.startsWith('/')) trimmed else "/$trimmed"
        baseUrl.trimEnd('/') + normalizedPath
    }
}

internal fun parseReleaseCenterUpdateJson(
    body: String,
    baseUrl: String,
    currentCode: Long,
): AppUpdate? {
    val row = parseJsonObject(body) ?: error("发布中心没有返回有效更新信息")
    val code = row.long("version_code")
    if (code <= 0L) error("发布中心版本号无效")
    if (code <= currentCode) return null
    val url = resolveUpdateUrl(baseUrl, row.str("download_url"))
    if (url.isBlank()) error("发布中心缺少安装包下载地址")
    return AppUpdate(
        version = row.str("version_name", "build $code"),
        versionCode = code,
        size = row.long("size_bytes"),
        sha256 = row.str("sha256"),
        url = url,
        notes = row.str("notes"),
        source = "releases",
        forceUpdate = row.bool("force_update", false),
    )
}

internal fun parseCenterUpdateManifestJson(
    body: String,
    baseUrl: String,
    currentCode: Long,
): AppUpdate? {
    val row = parseJsonObject(body) ?: error("服务器没有更新信息")
    val code = row.long("version_code")
    if (code <= currentCode) return null
    return AppUpdate(
        version = row.str("version_name", "build $code"),
        versionCode = code,
        size = row.long("size"),
        sha256 = row.str("sha256"),
        url = resolveUpdateUrl(baseUrl, row.str("url", "/install/astmora.apk")),
        source = "center",
    )
}

internal inline fun resolveAppUpdateWithFallback(
    fetchReleaseCenter: () -> Result<AppUpdate?>,
    fetchCenterHost: () -> Result<AppUpdate?>,
): Result<AppUpdate?> {
    val primary = fetchReleaseCenter()
    if (primary.isSuccess) return primary
    val fallback = fetchCenterHost()
    if (fallback.isSuccess) return fallback
    return Result.failure(
        fallback.exceptionOrNull()
            ?: primary.exceptionOrNull()
            ?: IllegalStateException("服务器没有更新信息"),
    )
}

object WorkbenchApi {
    private val jsonType = "application/json; charset=utf-8".toMediaType()
    internal val externalHttpClient = OkHttpClient.Builder()
        .connectTimeout(5, TimeUnit.SECONDS)
        .readTimeout(8, TimeUnit.SECONDS)
        .build()
    internal val httpClient = OkHttpClient.Builder()
        .connectTimeout(10, TimeUnit.SECONDS)
        .readTimeout(0, TimeUnit.MILLISECONDS)
        .addInterceptor { chain ->
            val req = chain.request()
            val path = req.url.encodedPath
            val exempt = path == "/health" ||
                path == "/api/daemon/info" ||
                path == "/api/pair/exchange" ||
                path.startsWith("/install/")
            val token = if (!exempt && req.header("Authorization") == null) {
                ServerEndpointStore.tokenForUrl(req.url.toString())
            } else {
                ""
            }
            val nextReq = if (token.isNotBlank()) {
                req.newBuilder().header("Authorization", "Bearer $token").build()
            } else {
                req
            }
            chain.proceed(nextReq)
        }
        .build()

    private inline fun <T> executeWithFailover(
        idempotent: Boolean,
        readTimeoutMs: Long = 15_000L,
        writeTimeoutMs: Long = 15_000L,
        block: (client: OkHttpClient, baseUrl: String) -> T,
    ): T {
        val candidates = ServerEndpointStore.candidateEndpoints()
        var lastError: IOException? = null
        candidates.forEachIndexed { index, candidate ->
            val hasFallback = index < candidates.lastIndex
            val connectTimeoutMs = when {
                !hasFallback -> 8_000L
                candidate.kind == ServerNetworkKind.Lan -> 2_500L
                else -> 4_500L
            }
            var requestHeadersSent = false
            val listener = object : EventListener() {
                override fun requestHeadersEnd(call: Call, request: Request) {
                    requestHeadersSent = true
                }
            }
            val attemptClient = httpClient.newBuilder()
                .connectTimeout(connectTimeoutMs, TimeUnit.MILLISECONDS)
                .readTimeout(readTimeoutMs, TimeUnit.MILLISECONDS)
                .writeTimeout(writeTimeoutMs, TimeUnit.MILLISECONDS)
                .eventListener(listener)
                .build()
            try {
                return block(attemptClient, candidate.baseUrl)
            } catch (error: EndpointUnreachableException) {
                ServerEndpointStore.markFailed(candidate.baseUrl)
                val cause = error.cause as? IOException ?: error
                lastError = cause
                if (!hasFallback) throw cause
            } catch (error: IOException) {
                if (idempotent || !requestHeadersSent) {
                    ServerEndpointStore.markFailed(candidate.baseUrl)
                    lastError = error
                    if (!hasFallback) throw error
                } else {
                    throw error
                }
            }
        }
        throw lastError ?: IOException("没有可用的服务端地址")
    }

    private fun isGatewayProxyFailure(response: Response, idempotent: Boolean): Boolean {
        val gatewayCodes = if (idempotent) setOf(502, 503, 504) else setOf(502, 504)
        if (response.code !in gatewayCodes) return false
        val contentType = response.header("content-type").orEmpty()
        return !contentType.contains("application/json", ignoreCase = true)
    }

    fun deviceId(context: Context): String {
        val bridgePrefs = context.getSharedPreferences("astmora_device_bridge", Context.MODE_PRIVATE)
        val prefs = context.getSharedPreferences("astmora_native", Context.MODE_PRIVATE)
        val androidId = Settings.Secure.getString(
            context.contentResolver,
            Settings.Secure.ANDROID_ID,
        )?.filter { character -> character.isLetterOrDigit() }.orEmpty().take(64)
        val id = "android-native-" + androidId.ifEmpty {
            UUID.randomUUID().toString().replace("-", "")
        }
        prefs.edit().putString("device_id", id).apply()
        bridgePrefs.edit().putString("client_id", id).apply()
        return id
    }

    internal fun watchRunEvents(
        context: Context,
        agentId: String,
        session: String,
        onChoice: () -> Unit = {},
        onApproval: () -> Unit = {},
        onBoard: () -> Unit = {},
        onBrowserOpen: (BrowserOpenEvent) -> Unit = {},
        onServiceNotices: (Int) -> Unit = {},
        onFrame: (WorkbenchRunFrame) -> Unit,
    ): RunEventWatch {
        ServerEndpointStore.init(context)
        // Use a dedicated read-only viewer identity so chat stream sockets never
        // hijack or unregister AstmoraBridgeService's active mobile device_bridge slot.
        val viewerId = "${deviceId(context)}-ui"
        val hello = buildJsonObject {
            put("type", "hello")
            put("clientId", viewerId)
            put("clientType", "browser")
            put("protocolVersion", 1)
            put("name", "${deviceName()} · 界面")
        }.toString()
        val replay = buildJsonObject {
            put("type", "session")
            put(
                "message",
                buildJsonObject {
                    put("type", "replay_run_request")
                    put("requestId", "android-watch-$agentId-$session-${System.currentTimeMillis()}")
                    put("agentId", agentId)
                    put("session", normalizeSessionId(agentId, session))
                },
            )
        }.toString()
        return RunEventWatch(
            client = httpClient,
            urlsProvider = { ServerEndpointStore.candidateWebSocketUrls(context) },
            hello = hello,
            replay = replay,
            onFrame = onFrame,
            onChoice = onChoice,
            onApproval = onApproval,
            onBoard = onBoard,
            onBrowserOpen = onBrowserOpen,
            onServiceNotices = onServiceNotices,
            onConnected = { wsUrl -> ServerEndpointStore.markWebSocketSuccess(context, wsUrl) },
            onFailed = { wsUrl -> ServerEndpointStore.markWebSocketFailed(context, wsUrl) },
        )
    }

    /**
     * Lightweight app-wide foreground WebSocket listener for real-time group chat signals,
     * decision routing signals, service notices, and multi-device sync even when no 1-on-1 Agent chat screen is open.
     */
    internal fun watchGlobalEvents(
        context: Context,
        onServiceNotices: (Int) -> Unit = {},
        onDecisionSignal: (DecisionWsSignal) -> Unit = {},
    ): RunEventWatch {
        ServerEndpointStore.init(context)
        val viewerId = deviceId(context)
        val hello = buildJsonObject {
            put("type", "hello")
            put("clientId", viewerId)
            put("clientType", "mobile")
            put("kind", "android")
            put("interactive", false)
            put("focused", false)
            put("visible", false)
            put("protocolVersion", 1)
            put("name", deviceName())
        }.toString()
        return RunEventWatch(
            client = httpClient,
            urlsProvider = { ServerEndpointStore.candidateWebSocketUrls(context) },
            hello = hello,
            replay = "",
            onFrame = {},
            onServiceNotices = onServiceNotices,
            onDecisionSignal = onDecisionSignal,
            onConnected = { wsUrl -> ServerEndpointStore.markWebSocketSuccess(context, wsUrl) },
            onFailed = { wsUrl -> ServerEndpointStore.markWebSocketFailed(context, wsUrl) },
        )
    }

    private fun deviceName(): String =
        android.os.Build.MANUFACTURER.replaceFirstChar { it.uppercase() } + " " + android.os.Build.MODEL

    private fun deviceAddress(context: Context): String = runCatching {
        val cm = context.applicationContext
            .getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
        val linkProperties = cm?.activeNetwork?.let { cm.getLinkProperties(it) }
        val activeIpv4 = linkProperties?.linkAddresses
            ?.asSequence()
            ?.map { it.address }
            ?.filterIsInstance<Inet4Address>()
            ?.firstOrNull { !it.isLoopbackAddress && it.isSiteLocalAddress }
            ?.hostAddress
        if (!activeIpv4.isNullOrBlank()) return@runCatching activeIpv4

        val interfaces = NetworkInterface.getNetworkInterfaces() ?: return@runCatching ""
        var fallback = ""
        while (interfaces.hasMoreElements()) {
            val networkInterface = interfaces.nextElement()
            if (!networkInterface.isUp || networkInterface.isLoopback) continue
            val preferred = networkInterface.name.startsWith("wlan") || networkInterface.name.startsWith("eth")
            val addresses = networkInterface.inetAddresses
            while (addresses.hasMoreElements()) {
                val address = addresses.nextElement()
                if (address !is Inet4Address || address.isLoopbackAddress || !address.isSiteLocalAddress) continue
                if (preferred) return@runCatching address.hostAddress.orEmpty()
                if (fallback.isEmpty()) fallback = address.hostAddress.orEmpty()
            }
        }
        fallback
    }.getOrDefault("")

    fun startBridge(context: Context) {
        ServerEndpointStore.init(context)
        val id = deviceId(context)
        requestNotificationPermission(context)
        val websocketUrls = ServerEndpointStore.candidateWebSocketUrls(context)
        val websocketUrl = websocketUrls.firstOrNull()
            ?: websocketUrlForBase(BuildConfig.ASTMORA_API_BASE)
        val joinedUrls = websocketUrls.ifEmpty { listOf(websocketUrl) }.joinToString("\n")
        context.getSharedPreferences("astmora_device_bridge", Context.MODE_PRIVATE)
            .edit()
            .putString("url", websocketUrl)
            .putString("urls", joinedUrls)
            .putString("client_id", id)
            .putString("name", deviceName())
            .apply()

        val intent = android.content.Intent(context, AstmoraBridgeService::class.java)
            .putExtra("url", websocketUrl)
            .putExtra("urls", joinedUrls)
            .putExtra("client_id", id)
            .putExtra("name", deviceName())
        context.startForegroundService(intent)
    }

    private fun requestNotificationPermission(context: Context) {
        if (android.os.Build.VERSION.SDK_INT < 33) return
        val activity = context as? android.app.Activity ?: return
        val granted = ContextCompat.checkSelfPermission(
            activity,
            android.Manifest.permission.POST_NOTIFICATIONS,
        ) == PackageManager.PERMISSION_GRANTED
        if (!granted) {
            ActivityCompat.requestPermissions(
                activity,
                arrayOf(android.Manifest.permission.POST_NOTIFICATIONS),
                5010,
            )
        }
    }

    internal fun parseErrorMessage(body: String, fallback: String): String = readError(body, fallback)

    private fun readError(body: String, fallback: String): String {
        val parsed = parseJsonObject(body) ?: return if (body.isBlank()) fallback else body.take(180)
        val rawErr = parsed.str("error").trim().ifBlank { parsed.str("message").trim() }
        return when (rawErr) {
            "device_online" -> "这台还在线"
            "device_not_found" -> "没有这台设备"
            "device_name_invalid" -> "名字空了，或超过 40 个字"
            "file_revision_conflict" -> "文件已被其他改动更新，请刷新后再保存"
            "file_too_large" -> "文件超过 20 MB 上限"
            "" -> fallback
            else -> rawErr.take(180)
        }
    }

    suspend fun exchangePairingUri(
        context: Context,
        rawUri: String,
    ): Result<List<ServerEndpoint>> = withContext(Dispatchers.IO) {
        runCatching {
            val parsed = parseAstmoraPairingUri(rawUri)
                ?: throw IllegalArgumentException("配对链接格式不正确，请粘贴 astmora://pair?... 链接")
            exchangePairingCodeBlocking(context, parsed)
        }
    }

    /** Pair with an auto-discovered host using the short code shown by `astmora pair` on that host. */
    suspend fun exchangePairingCodeAt(
        context: Context,
        baseUrl: String,
        code: String,
        fallbackDaemonId: String,
        fallbackName: String,
    ): Result<List<ServerEndpoint>> = withContext(Dispatchers.IO) {
        runCatching {
            val normalized = normalizeServerBaseUrl(baseUrl)
                ?: throw IllegalArgumentException("主机地址无效")
            val cleanCode = code.trim()
            if (cleanCode.isEmpty()) throw IllegalArgumentException("请输入配对码")
            exchangePairingCodeBlocking(
                context,
                ParsedAstmoraPairingUri(
                    daemonId = fallbackDaemonId,
                    name = fallbackName,
                    code = cleanCode,
                    urls = listOf(normalized),
                ),
            )
        }
    }

    private fun exchangePairingCodeBlocking(
        context: Context,
        parsed: ParsedAstmoraPairingUri,
    ): List<ServerEndpoint> {
        run {
            val shortClient = httpClient.newBuilder()
                .connectTimeout(3, TimeUnit.SECONDS)
                .readTimeout(6, TimeUnit.SECONDS)
                .writeTimeout(6, TimeUnit.SECONDS)
                .build()
            val reqJson = buildJsonObject {
                put("code", parsed.code)
                put("device_name", deviceName())
                put("client_type", "android")
                put("os", "android")
            }.toString()

            var lastError: Exception? = null
            for (candidateUrl in parsed.urls) {
                val request = Request.Builder()
                    .url("$candidateUrl/api/pair/exchange")
                    .post(reqJson.toRequestBody(jsonType))
                    .header("content-type", "application/json")
                    .header("accept", "application/json")
                    .build()
                try {
                    shortClient.newCall(request).execute().use { response ->
                        val body = response.body.string()
                        if (!response.isSuccessful) {
                            val msg = parseErrorMessage(body, "兑换配对码失败 (HTTP ${response.code})")
                            if (response.code in listOf(400, 401, 404)) {
                                throw IllegalStateException(msg)
                            }
                            lastError = IOException(msg)
                            return@use
                        }
                        val obj = parseJsonObject(body)
                        val daemonId = obj?.str("daemon_id").orEmpty().ifBlank { parsed.daemonId }
                        val daemonName = obj?.str("daemon_name").orEmpty().ifBlank { parsed.name }
                        val deviceToken = obj?.str("device_token").orEmpty().trim()
                        val serverEndpoints = obj?.arr("endpoints")?.mapNotNull { elem ->
                            val epObj = elem as? JsonObject ?: return@mapNotNull null
                            val epUrl = epObj.str("url").trim()
                            if (epUrl.isEmpty()) return@mapNotNull null
                            PairedEndpointInput(
                                url = epUrl,
                                kind = epObj.str("kind").trim(),
                                label = epObj.str("label").trim(),
                            )
                        }.orEmpty()
                        val inputs = serverEndpoints.ifEmpty {
                            parsed.urls.map { PairedEndpointInput(url = it) }
                        }
                        return ServerEndpointStore.importPairedEndpoints(
                            context = context,
                            daemonId = daemonId,
                            daemonName = daemonName,
                            deviceToken = deviceToken,
                            endpoints = inputs,
                            preferredBaseUrl = candidateUrl,
                        ).getOrThrow()
                    }
                } catch (err: IllegalStateException) {
                    throw err
                } catch (err: Exception) {
                    lastError = err
                }
            }
            throw lastError ?: IOException("无法连接配对链接中的任何服务端地址")
        }
    }

    internal fun rawJsonRequest(
        path: String,
        method: String = "GET",
        body: JsonObject? = null,
        readTimeoutMs: Long = 15_000L,
    ): Pair<Int, String> = request(path, method, body, readTimeoutMs)

    internal fun rawBinaryUpload(
        path: String,
        bytes: ByteArray,
        contentType: String = "application/octet-stream",
        readTimeoutMs: Long = 120_000L,
    ): Pair<Int, String> {
        return executeWithFailover(idempotent = false, readTimeoutMs = readTimeoutMs) { attemptClient, baseUrl ->
            val mediaType = runCatching {
                contentType.ifBlank { "application/octet-stream" }.toMediaType()
            }.getOrElse { "application/octet-stream".toMediaType() }
            val req = Request.Builder()
                .url(baseUrl + path)
                .post(bytes.toRequestBody(mediaType))
                .header("content-type", contentType.ifBlank { "application/octet-stream" })
                .header("accept", "application/json")
                .build()
            attemptClient.newCall(req).execute().use { response ->
                if (isGatewayProxyFailure(response, idempotent = false)) {
                    throw EndpointUnreachableException(IOException("HTTP ${response.code}"))
                }
                ServerEndpointStore.markSuccess(baseUrl)
                response.code to response.body.string()
            }
        }
    }

    internal fun proxyHttpStream(
        method: String,
        pathAndQuery: String,
        contentType: String = "",
        bodyBytes: ByteArray? = null,
        accept: String = "*/*",
        readTimeoutMs: Long = 30_000L,
        onResponse: (status: Int, contentType: String, location: String, isHead: Boolean, bodyStream: java.io.InputStream) -> Unit,
    ) {
        val normMethod = method.uppercase()
        val idempotent = normMethod == "GET" || normMethod == "HEAD"
        val cleanPath = if (pathAndQuery.startsWith("/")) pathAndQuery else "/$pathAndQuery"
        executeWithFailover(idempotent = idempotent, readTimeoutMs = readTimeoutMs) { attemptClient, baseUrl ->
            val reqBody = when {
                normMethod == "GET" || normMethod == "HEAD" -> null
                bodyBytes != null -> {
                    val mediaType = runCatching {
                        contentType.ifBlank { "application/json" }.toMediaType()
                    }.getOrElse { "application/octet-stream".toMediaType() }
                    bodyBytes.toRequestBody(mediaType)
                }
                normMethod == "POST" || normMethod == "PUT" || normMethod == "PATCH" -> {
                    ByteArray(0).toRequestBody("application/octet-stream".toMediaType())
                }
                else -> null
            }
            val builder = Request.Builder()
                .url(baseUrl + cleanPath)
                .method(normMethod, reqBody)
                .header("accept", accept.ifBlank { "*/*" })
            if (contentType.isNotBlank() && reqBody != null) {
                builder.header("content-type", contentType)
            }
            val noRedirectClient = attemptClient.newBuilder()
                .followRedirects(false)
                .followSslRedirects(false)
                .build()
            noRedirectClient.newCall(builder.build()).execute().use { response ->
                if (isGatewayProxyFailure(response, idempotent)) {
                    throw EndpointUnreachableException(IOException("HTTP ${response.code}"))
                }
                ServerEndpointStore.markSuccess(baseUrl)
                val respContentType = response.header("content-type").orEmpty().ifBlank { "application/octet-stream" }
                val location = response.header("location").orEmpty()
                onResponse(response.code, respContentType, location, normMethod == "HEAD", response.body.byteStream())
            }
        }
    }

    internal fun rawBytesGet(
        path: String,
        readTimeoutMs: Long = 60_000L,
    ): Pair<Int, ByteArray> {
        return executeWithFailover(idempotent = true, readTimeoutMs = readTimeoutMs) { attemptClient, baseUrl ->
            val req = Request.Builder()
                .url(baseUrl + path)
                .get()
                .build()
            attemptClient.newCall(req).execute().use { response ->
                if (isGatewayProxyFailure(response, idempotent = true)) {
                    throw EndpointUnreachableException(IOException("HTTP ${response.code}"))
                }
                ServerEndpointStore.markSuccess(baseUrl)
                response.code to response.body.bytes()
            }
        }
    }

    internal fun request(
        path: String,
        method: String = "GET",
        body: JsonObject? = null,
        readTimeoutMs: Long = 15_000L,
    ): Pair<Int, String> {
        val (_, status, responseBody) = requestWithBase(path, method, body, readTimeoutMs = readTimeoutMs)
        return status to responseBody
    }

    private fun requestWithBase(
        path: String,
        method: String = "GET",
        body: JsonObject? = null,
        readTimeoutMs: Long = 15_000L,
    ): Triple<String, Int, String> {
        val idempotent = method.equals("GET", ignoreCase = true)
        return executeWithFailover(idempotent = idempotent, readTimeoutMs = readTimeoutMs) { attemptClient, baseUrl ->
            val payload = body?.toString()?.toRequestBody(jsonType)
            val builder = Request.Builder().url(baseUrl + path).method(method, payload)
            if (body != null) builder.header("content-type", "application/json")
            builder.header("accept", "application/json")
            attemptClient.newCall(builder.build()).execute().use { response ->
                if (isGatewayProxyFailure(response, idempotent)) {
                    throw EndpointUnreachableException(IOException("HTTP ${response.code}"))
                }
                ServerEndpointStore.markSuccess(baseUrl)
                Triple(baseUrl, response.code, response.body.string())
            }
        }
    }

    internal fun asAgent(row: JsonObject): AgentSummary {
        val agentObj = row.obj("agent") ?: row
        val defaultAcpAgent = extractAcpAgentFromEngine(agentObj["engine"])
        val windows = mutableListOf<String>()
        val windowClients = linkedMapOf<String, String>()
        val windowAcpDevices = linkedMapOf<String, String>()
        val windowAcpAgents = linkedMapOf<String, String>()
        val windowAcpModes = linkedMapOf<String, String>()
        val windowAcpModels = linkedMapOf<String, String>()
        val windowTitles = linkedMapOf<String, String>()
        val windowStatuses = linkedMapOf<String, String>()
        val windowMeta = linkedMapOf<String, SessionWindowMeta>()
        val rawWindows = row.arr("sessions")
            ?: agentObj.arr("sessions")
            ?: row.arr("windows")
            ?: agentObj.arr("windows")
        if (rawWindows != null) {
            for (element in rawWindows) {
                val item = element as? JsonObject ?: continue
                if (!item.isMissingOrNull("closed_at")) continue
                val windowStatus = item.str("status").trim()
                if (windowStatus.equals("closed", ignoreCase = true)) continue
                val kind = item.str("kind").trim()
                if (kind.equals("compact", ignoreCase = true)) continue
                val id = item.str("id")
                if (id.isBlank()) continue
                windows.add(id)
                val client = item.str("work_client").trim()
                    .ifBlank { item.str("target_device").trim() }
                if (client.isNotEmpty() && client != "server" && client != "local") {
                    windowClients[id] = client
                }
                val rawAcpDevice = item.str("acp_device").trim()
                val normalizedAcpDevice = when {
                    rawAcpDevice.equals("local", ignoreCase = true) || rawAcpDevice.equals("server", ignoreCase = true) -> "local"
                    rawAcpDevice.isNotEmpty() -> rawAcpDevice
                    else -> item.str("target_device").trim().takeIf { isRemoteAcpDeviceId(it) }.orEmpty()
                }
                if (normalizedAcpDevice.isNotEmpty()) {
                    windowAcpDevices[id] = normalizedAcpDevice
                }
                val acpAgent = item.str("acp_agent").trim()
                    .ifBlank { extractAcpAgentFromEngine(item["engine"]) }
                    .ifBlank { if (id == "main") defaultAcpAgent else "" }
                if (acpAgent.isNotEmpty()) {
                    windowAcpAgents[id] = acpAgent
                }
                val acpMode = item.str("acp_mode").trim()
                if (acpMode.isNotEmpty()) {
                    windowAcpModes[id] = acpMode
                }
                val acpModel = item.str("acp_model").trim()
                if (acpModel.isNotEmpty()) {
                    windowAcpModels[id] = acpModel
                }
                val rawGoal = item["goal"]
                val goalText = when (rawGoal) {
                    is JsonPrimitive -> rawGoal.takeUnless { it is JsonNull }?.contentOrNull?.trim().orEmpty()
                    is JsonObject -> rawGoal.str("text").trim()
                    else -> ""
                }
                val title = item.str("title").trim().ifBlank { goalText }
                if (title.isNotEmpty()) windowTitles[id] = title
                if (windowStatus.isNotEmpty()) windowStatuses[id] = windowStatus
                windowMeta[id] = SessionWindowMeta(
                    kind = kind,
                    capability = item.str("capability").trim(),
                    updatedAt = item.str("updated_at").trim(),
                    entryCount = item.int("entry_count"),
                    status = windowStatus,
                )
            }
        }
        if (windows.isEmpty() && defaultAcpAgent.isNotEmpty()) {
            windowAcpAgents["main"] = defaultAcpAgent
        }
        val agentId = agentObj.str("id")
        val fallbackName = agentId.substringBefore('@').ifBlank { "Agent" }
        val roleText = agentObj.str("role_name").ifBlank {
            agentObj.obj("role")?.str("name").orEmpty()
        }.ifBlank {
            agentObj.str("description")
        }
        val trigger = agentObj.str("trigger").ifBlank { "event_only" }
        val plugins = agentObj.arr("plugins").orEmpty().mapNotNull { el ->
            (el as? JsonPrimitive)?.takeUnless { it is JsonNull }?.contentOrNull?.trim()?.ifBlank { null }
        }
        return AgentSummary(
            id = agentId,
            name = agentObj.str("name").ifBlank { fallbackName },
            nickname = agentObj.str("nickname").trim(),
            role = roleText,
            status = agentObj.str("status").ifBlank { row.str("status") }.ifBlank { "stopped" },
            model = agentObj.str("model"),
            reasoningEffort = agentObj.str("reasoning_effort").ifBlank { "low" },
            coordinatorEnabled = agentObj.bool("coordinator_enabled") || trigger != "event_only",
            updatedAt = agentObj.str("updated_at"),
            windows = windows.ifEmpty { listOf("main") },
            deviceId = agentObj.str("device_id").trim(),
            windowClients = windowClients,
            windowAcpDevices = windowAcpDevices,
            windowAcpAgents = windowAcpAgents,
            windowAcpModes = windowAcpModes,
            windowAcpModels = windowAcpModels,
            windowTitles = windowTitles,
            windowStatuses = windowStatuses,
            windowMeta = windowMeta,
            trigger = trigger,
            plugins = plugins,
        )
    }

    suspend fun agents(): Result<List<AgentSummary>> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/agent")
            if (status !in 200..299) error("名单没有读到")
            val rows = parseJsonObject(body)?.arr("agents")
                ?: parseJsonArray(body)
                ?: error("名单没有读到")
            rows.mapNotNull { element -> (element as? JsonObject)?.let(::asAgent) }
        }
    }

    suspend fun agentDocument(agentId: String): Result<String> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/agent/${android.net.Uri.encode(agentId)}")
            if (status == 404) error("没有这个人")
            if (status !in 200..299) error("这个人没有读到")
            body
        }
    }

    suspend fun agentSummary(agentId: String): Result<AgentSummary> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/agent/${android.net.Uri.encode(agentId)}")
            if (status == 404) error("没有这个人")
            if (status !in 200..299) error("这个人没有读到")
            parseAgentSummaryJson(body) ?: error("这个人没有读到")
        }
    }

    suspend fun agentDefinition(agentId: String): Result<String> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/agent/${android.net.Uri.encode(agentId)}")
            if (status == 404) error("没有这个人")
            if (status !in 200..299) error("agent.json 没有读到")
            val root = parseJsonObject(body)
            val agentObj = root?.obj("agent") ?: root ?: return@runCatching body
            prettyJson.encodeToString(JsonObject.serializer(), agentObj)
        }
    }

    internal fun parseModelCatalogJson(body: String): ModelCatalogData {
        val root = parseJsonObject(body) ?: return ModelCatalogData()
        val defaultModel = root.str("default_model").trim()
        val flatModels = root.arr("models").orEmpty().mapNotNull { element ->
            (element as? JsonPrimitive)
                ?.takeUnless { it is JsonNull }
                ?.contentOrNull
                ?.trim()
                ?.ifBlank { null }
        }
        val parsedProviders = root.arr("api_providers").orEmpty().mapNotNull { element ->
            val obj = element as? JsonObject ?: return@mapNotNull null
            val id = obj.str("id").trim()
            if (id.isEmpty()) return@mapNotNull null
            val rawName = obj.str("name").trim().ifBlank { id }
            val name = if (id == "astmora-official") "官方渠道" else rawName
            val groupModels = obj.arr("models").orEmpty().mapNotNull { m ->
                (m as? JsonPrimitive)?.takeUnless { it is JsonNull }?.contentOrNull?.trim()?.ifBlank { null }
            }
            if (groupModels.isEmpty()) return@mapNotNull null
            ApiProviderGroup(id = id, name = name, models = groupModels)
        }
        val apiProviders = if (parsedProviders.isNotEmpty()) {
            parsedProviders
        } else if (flatModels.isNotEmpty()) {
            listOf(ApiProviderGroup("default", "默认", flatModels))
        } else {
            emptyList()
        }
        val acpAgents = root.arr("acp_agents").orEmpty().mapNotNull { element ->
            val obj = element as? JsonObject ?: return@mapNotNull null
            val id = obj.str("id").trim()
            if (id.isEmpty()) return@mapNotNull null
            AcpAgentOption(
                id = id,
                name = obj.str("name").trim().ifBlank { id },
                available = obj.bool("available"),
                modes = parseAcpOptions(obj.arr("modes")),
                models = parseAcpOptions(obj.arr("models")),
                currentMode = obj.str("current_mode").trim(),
                currentModel = obj.str("current_model").trim(),
            )
        }
        return ModelCatalogData(
            defaultModel = defaultModel,
            models = flatModels,
            apiProviders = apiProviders,
            acpAgents = acpAgents,
        )
    }

    suspend fun modelCatalog(
        probe: String = "",
        refresh: Boolean = false,
    ): Result<ModelCatalogData> = withContext(Dispatchers.IO) {
        runCatching {
            val trimmed = probe.trim()
            val queryParts = buildList {
                if (trimmed.isNotEmpty() && !trimmed.equals("api", ignoreCase = true)) {
                    add("probe=${android.net.Uri.encode(trimmed)}")
                }
                if (refresh) {
                    add("refresh=true")
                }
            }
            val path = if (queryParts.isEmpty()) {
                "/api/agent/models"
            } else {
                "/api/agent/models?${queryParts.joinToString("&")}"
            }
            val timeoutMs = if (queryParts.isNotEmpty()) 45_000L else 15_000L
            val (status, body) = request(path, readTimeoutMs = timeoutMs)
            if (status !in 200..299) error("模型目录没有读到")
            parseModelCatalogJson(body)
        }
    }

    suspend fun models(): Result<List<String>> = modelCatalog().map { it.models }

    suspend fun apiProviders(): Result<List<ApiProviderGroup>> = modelCatalog().map { it.apiProviders }

    suspend fun acpAgents(probe: String = "", refresh: Boolean = false): Result<List<AcpAgentOption>> =
        modelCatalog(probe = probe, refresh = refresh).map { it.acpAgents }

    suspend fun deviceAcpAgents(deviceId: String, refresh: Boolean = false): Result<List<AcpAgentOption>> =
        withContext(Dispatchers.IO) {
            runCatching {
                val trimmed = deviceId.trim()
                val queryParts = buildList {
                    if (trimmed.isNotEmpty() && trimmed != "server" && trimmed != "local") {
                        add("device_id=${android.net.Uri.encode(trimmed)}")
                    }
                    if (refresh) add("refresh=true")
                }
                val path = if (queryParts.isEmpty()) {
                    "/api/llm/acp/agents"
                } else {
                    "/api/llm/acp/agents?${queryParts.joinToString("&")}"
                }
                val (status, body) = request(path, readTimeoutMs = if (refresh) 20_000L else 12_000L)
                if (status !in 200..299) error("设备 ACP 列表没有读到")
                val root = parseJsonObject(body) ?: return@runCatching emptyList()
                parseAcpAgentsArray(root.arr("agents"))
            }
        }

    suspend fun probeDeviceAcpAgent(
        id: String,
        deviceId: String,
        refresh: Boolean = false,
    ): Result<AcpAgentOption?> = withContext(Dispatchers.IO) {
        runCatching {
            val trimmedDev = deviceId.trim()
            val queryParts = buildList {
                if (refresh) add("refresh=true")
                if (trimmedDev.isNotEmpty() && trimmedDev != "server" && trimmedDev != "local") {
                    add("device_id=${android.net.Uri.encode(trimmedDev)}")
                }
            }
            val qs = if (queryParts.isEmpty()) "" else "?${queryParts.joinToString("&")}"
            val path = "/api/llm/acp/agents/${android.net.Uri.encode(id.trim())}/probe$qs"
            val (status, body) = request(path, method = "POST", readTimeoutMs = 45_000L)
            if (status !in 200..299) error("探测设备 ACP 失败")
            val obj = parseJsonObject(body) ?: return@runCatching null
            parseAcpAgentObject(obj)
        }
    }

    private fun parseAcpAgentsArray(rows: JsonArray?): List<AcpAgentOption> {
        if (rows == null) return emptyList()
        return rows.mapNotNull { element ->
            val obj = element as? JsonObject ?: return@mapNotNull null
            parseAcpAgentObject(obj)
        }
    }

    private fun parseAcpAgentObject(obj: JsonObject): AcpAgentOption? {
        val id = obj.str("id").trim()
        if (id.isEmpty()) return null
        return AcpAgentOption(
            id = id,
            name = obj.str("name").trim().ifBlank { id },
            available = obj.bool("available"),
            modes = parseAcpOptions(obj.arr("modes")),
            models = parseAcpOptions(obj.arr("models")),
            currentMode = obj.str("current_mode").trim(),
            currentModel = obj.str("current_model").trim(),
        )
    }

    private fun parseAcpOptions(rows: JsonArray?): List<AcpOptionItem> {
        if (rows == null) return emptyList()
        return rows.mapNotNull { el ->
            val obj = el as? JsonObject ?: return@mapNotNull null
            val id = obj.str("id").trim()
            if (id.isEmpty()) return@mapNotNull null
            AcpOptionItem(id = id, name = obj.str("name").trim().ifBlank { id })
        }
    }

    suspend fun saveWindowAcp(
        agent: String,
        windowId: String,
        acpAgent: String,
        mode: String? = null,
        model: String? = null,
        acpDevice: String? = null,
    ): Result<AgentSummary> = withContext(Dispatchers.IO) {
        runCatching {
            val normalizedSid = if (windowId.isBlank() || windowId == "user:$agent") "main" else windowId
            val trimmedAcp = acpAgent.trim()
            val engineSpec = when {
                trimmedAcp.isEmpty() || trimmedAcp.equals("api", ignoreCase = true) -> "api"
                trimmedAcp.startsWith("acp:", ignoreCase = true) -> trimmedAcp
                else -> "acp:$trimmedAcp"
            }
            val (status, response) = request(
                "/api/agent/${android.net.Uri.encode(agent)}/sessions/${android.net.Uri.encode(normalizedSid)}/engine",
                "PUT",
                buildJsonObject {
                    put("engine", engineSpec)
                    put("acp_agent", trimmedAcp)
                    if (mode != null) put("mode", mode)
                    if (model != null) put("model", model)
                    if (acpDevice != null) put("acp_device", acpDevice.trim())
                },
            )
            if (status !in 200..299) {
                val parsed = parseJsonObject(response)
                val msg = parsed?.str("error").orEmpty().ifBlank { "对话引擎没有切换成功" }
                error(msg)
            }
            val parsed = parseJsonObject(response)
            if (parsed != null && (parsed.obj("agent") != null || parsed.str("id").isNotBlank())) {
                asAgent(parsed)
            } else {
                agentSummary(agent).getOrThrow()
            }
        }
    }

    suspend fun saveModel(agent: String, model: String): Result<AgentSummary> =
        saveSetting(agent, "model", buildJsonObject { put("model", model) })

    suspend fun saveReasoning(agent: String, effort: String): Result<AgentSummary> =
        saveSetting(agent, "reasoning-effort", buildJsonObject { put("reasoning_effort", effort) })

    suspend fun saveCoordinator(agent: String, enabled: Boolean): Result<AgentSummary> =
        saveTrigger(agent, if (enabled) "proactive_pulse" else "event_only")

    suspend fun saveTrigger(agent: String, trigger: String): Result<AgentSummary> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, response) = request(
                    "/api/agent/${android.net.Uri.encode(agent)}/trigger",
                    "PUT",
                    buildJsonObject { put("trigger", trigger) },
                )
                if (status !in 200..299) error(readError(response, "触发模式没有保存"))
                asAgent(parseJsonObject(response) ?: error("触发模式没有保存"))
            }
        }

    suspend fun listServiceNotices(limit: Int = 200): Result<ServiceNoticeListData> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = request("/api/service-notices?limit=$limit")
                if (status !in 200..299) error(readError(body, "服务通知没有读到"))
                parseServiceNoticesJson(body)
            }
        }

    suspend fun markServiceNoticesRead(ids: List<String> = emptyList(), all: Boolean = ids.isEmpty()): Result<Int> =
        withContext(Dispatchers.IO) {
            runCatching {
                val payload = buildJsonObject {
                    put("ids", JsonArray(ids.map { JsonPrimitive(it) }))
                    put("all", all)
                }
                val (status, body) = request("/api/service-notices/read", "POST", payload)
                if (status !in 200..299) error(readError(body, "标记已读失败"))
                parseJsonObject(body)?.int("unread_count") ?: 0
            }
        }

    suspend fun deleteServiceNotice(id: String): Result<Int> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = request(
                    "/api/service-notices/${android.net.Uri.encode(id)}",
                    "DELETE",
                )
                if (status !in 200..299) error(readError(body, "删除通知失败"))
                parseJsonObject(body)?.int("unread_count") ?: 0
            }
        }

    suspend fun clearServiceNotices(onlyRead: Boolean = false): Result<Int> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = request(
                    "/api/service-notices/clear",
                    "POST",
                    buildJsonObject { put("only_read", onlyRead) },
                )
                if (status !in 200..299) error(readError(body, "清理通知失败"))
                parseJsonObject(body)?.int("unread_count") ?: 0
            }
        }

    suspend fun listCapabilityBlueprints(): Result<List<CapabilityBlueprintItem>> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = request("/api/capabilities/blueprints")
                if (status !in 200..299) error(readError(body, "专家蓝图没有读到"))
                parseCapabilityBlueprintsJson(body)
            }
        }

    suspend fun createAgentFromBlueprint(
        blueprint: CapabilityBlueprintItem,
        customId: String = "",
        customName: String = "",
    ): Result<AgentSummary> = withContext(Dispatchers.IO) {
        runCatching {
            val id = customId.trim().ifBlank { blueprint.id }
            val name = customName.trim().ifBlank { blueprint.name }
            val payload = buildJsonObject {
                put("id", id)
                put("name", name)
                put("description", blueprint.description)
                put("persona", blueprint.persona)
                put("workflow", blueprint.workflow)
                put("trigger", blueprint.trigger)
                put("plugins", JsonArray(blueprint.plugins.map { JsonPrimitive(it) }))
            }
            val (status, body) = request("/api/agent", "POST", payload)
            if (status !in 200..299) error(readError(body, "按蓝图创建失败"))
            parseAgentSummaryJson(body) ?: agentSummary(id).getOrThrow()
        }
    }

    suspend fun sessionContext(agentId: String, sessionId: String): Result<SessionContextTelemetry?> =
        withContext(Dispatchers.IO) {
            runCatching {
                val normalizedSid = if (sessionId.isBlank() || sessionId == "user:$agentId") "main" else sessionId
                val (status, body) = request(
                    "/api/agent/${android.net.Uri.encode(agentId)}/sessions/${android.net.Uri.encode(normalizedSid)}/context",
                )
                if (status !in 200..299) return@runCatching null
                parseSessionContextJson(body)
            }
        }

    suspend fun agentForks(agentId: String): Result<List<AgentForkItem>> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = request("/api/agent/${android.net.Uri.encode(agentId)}/forks")
                if (status !in 200..299) return@runCatching emptyList()
                parseAgentForksJson(body)
            }
        }

    suspend fun clients(): Result<List<WorkClient>> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/clients")
            if (status !in 200..299) error("客户端没有读到")
            parseWorkClients(body)
        }
    }

    suspend fun saveWindowWorkClient(
        agent: String,
        windowId: String,
        client: String,
    ): Result<AgentSummary> = withContext(Dispatchers.IO) {
        runCatching {
            val normalizedSid = normalizeSessionId(agent, windowId)
            val targetDevice = client.trim().ifBlank { "server" }
            val (status, response) = request(
                "/api/agent/${android.net.Uri.encode(agent)}/sessions/${android.net.Uri.encode(normalizedSid)}/target",
                "PUT",
                buildJsonObject { put("target_device", targetDevice) },
            )
            if (status !in 200..299) error(workClientError(response))
            val parsed = parseJsonObject(response)
            if (parsed != null && parsed.str("id").isNotBlank()) {
                asAgent(parsed)
            } else {
                agentSummary(agent).getOrThrow()
            }
        }
    }

    private fun workClientError(body: String): String {
        val parsed = parseJsonObject(body) ?: return if (body.isBlank()) "工作设备没有换过去" else body.take(180)
        return when (parsed.str("error")) {
            "client_not_found" -> "没有这个客户端"
            "client_id_invalid" -> "客户端编号不对"
            else -> "工作设备没有换过去"
        }
    }

    private suspend fun saveSetting(
        agent: String,
        path: String,
        body: JsonObject,
    ): Result<AgentSummary> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, response) = request("/api/agent/${android.net.Uri.encode(agent)}/$path", "POST", body)
            if (status !in 200..299) error("设置没有保存")
            asAgent(parseJsonObject(response) ?: error("设置没有保存"))
        }
    }

    suspend fun journal(
        agent: String,
        session: String,
        limit: Int? = null,
        before: String? = null,
    ): Result<JournalPage> =
        withContext(Dispatchers.IO) {
            runCatching {
                val normalizedSid = if (session.isBlank() || session == "user:$agent") "main" else session
                val path = buildString {
                    append("/api/agent/${android.net.Uri.encode(agent)}/history?session_id=")
                    append(android.net.Uri.encode(normalizedSid))
                    if (limit != null && limit > 0) {
                        append("&limit=")
                        append(limit)
                    }
                    val beforeSeq = before?.trim()?.toLongOrNull()
                    if (beforeSeq != null && beforeSeq > 0) {
                        append("&before_seq=")
                        append(beforeSeq)
                    }
                }
                executeWithFailover(idempotent = true) { attemptClient, baseUrl ->
                    val call = Request.Builder()
                        .url(baseUrl + path)
                        .header("accept", "application/json")
                        .build()
                    attemptClient.newCall(call).execute().use { response ->
                        if (isGatewayProxyFailure(response, idempotent = true)) {
                            throw EndpointUnreachableException(IOException("HTTP ${response.code}"))
                        }
                        ServerEndpointStore.markSuccess(baseUrl)
                        val body = response.body.string()
                        if (response.code !in 200..299) error("对话没有读到")
                        val messages = parseHistoryMessagesJson(body)
                        val rawCount = countHistoryRowsJson(body)
                        val hasMore = response.header("x-journal-more") == "1" ||
                            (limit != null && limit > 0 && rawCount >= limit)
                        JournalPage(messages, hasMore)
                    }
                }
            }
        }

    suspend fun forkWindow(agent: String, windowId: String, through: String): Result<AgentSummary> =
        withContext(Dispatchers.IO) {
            runCatching {
                val sourceSid = if (windowId.isBlank() || windowId == "user:$agent") "main" else windowId
                val throughSeq = through.trim().toLongOrNull()
                val body = buildJsonObject {
                    put("from_session_id", sourceSid)
                    if (throughSeq != null && throughSeq > 0) {
                        put("through_seq", throughSeq)
                    }
                }
                val (status, response) = request(
                    "/api/agent/${android.net.Uri.encode(agent)}/sessions",
                    "POST",
                    body,
                )
                if (status !in 200..299) error("这条消息不能分叉")
                val createdId = parseJsonObject(response)?.obj("session")?.str("id").orEmpty()
                val refreshed = agentSummary(agent).getOrThrow()
                if (createdId.isNotBlank() && refreshed.windows.contains(createdId)) {
                    refreshed.copy(windows = refreshed.windows.filterNot { it == createdId } + createdId)
                } else {
                    refreshed
                }
            }
        }

    suspend fun openWindow(agent: String, title: String): Result<AgentSummary> =
        withContext(Dispatchers.IO) {
            runCatching {
                val cleanTitle = title.trim()
                val body = buildJsonObject {
                    if (cleanTitle.isNotEmpty()) put("title", cleanTitle)
                }
                val (status, response) = request(
                    "/api/agent/${android.net.Uri.encode(agent)}/sessions",
                    "POST",
                    body,
                )
                if (status !in 200..299) error(readError(response, "新建会话失败"))
                val createdId = parseJsonObject(response)?.obj("session")?.str("id").orEmpty()
                val refreshed = agentSummary(agent).getOrThrow()
                val withTitle = if (
                    createdId.isNotBlank() &&
                    cleanTitle.isNotBlank() &&
                    refreshed.windowTitles[createdId].isNullOrBlank()
                ) {
                    refreshed.copy(windowTitles = refreshed.windowTitles + (createdId to cleanTitle))
                } else {
                    refreshed
                }
                if (createdId.isNotBlank()) {
                    withTitle.copy(windows = withTitle.windows.filterNot { it == createdId } + createdId)
                } else {
                    withTitle
                }
            }
        }

    suspend fun closeWindow(agent: String, windowId: String): Result<AgentSummary> =
        withContext(Dispatchers.IO) {
            runCatching {
                val normalizedSid = if (windowId.isBlank() || windowId == "user:$agent") "main" else windowId
                val (status, response) = request(
                    "/api/agent/${android.net.Uri.encode(agent)}/sessions/${android.net.Uri.encode(normalizedSid)}",
                    "DELETE",
                    null,
                )
                if (status == 409 || response.contains("agent_busy")) error("这条会话还在跑，先停掉再关")
                if (status !in 200..299) error(readError(response, "关闭会话失败"))
                agentSummary(agent).getOrThrow()
            }
        }

    suspend fun devices(context: Context): Result<List<RegisteredDevice>> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/devices")
            if (status !in 200..299) error(readError(body, "设备没有读到"))
            val rows = parseJsonObject(body)?.arr("devices") ?: JsonArray(emptyList())
            val mine = deviceId(context)
            val devices = rows.mapNotNull { element ->
                val row = element as? JsonObject ?: return@mapNotNull null
                RegisteredDevice(
                    id = row.str("id"),
                    name = row.str("name").ifBlank { "设备" },
                    kind = when (row.str("kind")) {
                        "web" -> "网页"
                        "android" -> "手机"
                        "cli" -> "命令行"
                        else -> "设备"
                    },
                    online = row.bool("online"),
                    connections = row.int("connections"),
                    lastSeen = row.str("last_seen"),
                )
            }
            devices.sortedByDescending { it.id == mine }
        }
    }

    suspend fun renameDevice(id: String, name: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/devices/${android.net.Uri.encode(id)}",
                "POST",
                buildJsonObject { put("name", name) },
            )
            if (status !in 200..299) error(readError(body, "名字没有改成"))
        }
    }

    suspend fun forgetDevice(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/devices/${android.net.Uri.encode(id)}", "DELETE")
            if (status !in 200..299) error(readError(body, "没有忘掉"))
        }
    }

    suspend fun createEmpoweredAgent(
        id: String,
        name: String,
        description: String,
        persona: String = "",
        workflow: String = "",
        plugins: List<String> = emptyList(),
        trigger: String = "event_only",
        ownedProjects: List<String> = emptyList(),
        deviceId: String = "",
        acpDevice: String = "",
        engine: String = "",
    ): Result<AgentSummary> = withContext(Dispatchers.IO) {
        runCatching {
            val cleanId = id.trim()
            val cleanName = name.trim().ifBlank { cleanId }
            if (cleanId.isEmpty()) error("智能体 ID 不能为空")
            val payload = buildJsonObject {
                put("id", cleanId)
                put("name", cleanName)
                put("description", description.trim())
                if (persona.isNotBlank()) put("persona", persona.trim())
                if (workflow.isNotBlank()) put("workflow", workflow.trim())
                put("plugins", JsonArray(plugins.map { JsonPrimitive(it) }))
                if (ownedProjects.isNotEmpty()) {
                    put("owned_projects", JsonArray(ownedProjects.map { JsonPrimitive(it) }))
                }
                if (trigger.isNotBlank()) put("trigger", trigger.trim())
                if (deviceId.isNotBlank()) put("device_id", deviceId.trim())
                if (acpDevice.isNotBlank()) put("acp_device", acpDevice.trim())
                if (engine.isNotBlank()) put("engine", engine.trim())
            }
            val (status, body) = request("/api/agent", "POST", payload)
            if (status !in 200..299) error(readError(body, "创建智能体失败"))
            parseAgentSummaryJson(body) ?: agentSummary(cleanId).getOrThrow()
        }
    }

    suspend fun saveAgentEmpowerment(
        agentId: String,
        nickname: String? = null,
        persona: String? = null,
        workflow: String? = null,
        plugins: List<String>? = null,
        trigger: String? = null,
        description: String? = null,
        ownedProjects: List<String>? = null,
    ): Result<AgentSummary> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                if (nickname != null) put("nickname", nickname.trim())
                if (persona != null) put("persona", persona.trim())
                if (workflow != null) put("workflow", workflow.trim())
                if (plugins != null) {
                    put("plugins", JsonArray(plugins.map { JsonPrimitive(it) }))
                }
                if (trigger != null) put("trigger", trigger.trim())
                if (description != null) put("description", description.trim())
                if (ownedProjects != null) {
                    put("owned_projects", JsonArray(ownedProjects.map { JsonPrimitive(it) }))
                }
            }
            val (status, body) = request(
                "/api/agent/${android.net.Uri.encode(agentId)}/empowerment",
                "POST",
                payload,
            )
            if (status !in 200..299) error(readError(body, "保存赋能配置失败"))
            parseAgentSummaryJson(body) ?: agentSummary(agentId).getOrThrow()
        }
    }

    suspend fun retireAgent(agentId: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/agent/${android.net.Uri.encode(agentId)}",
                "DELETE",
            )
            if (status !in 200..299) error(readError(body, "移除智能体失败"))
        }
    }

    suspend fun getHotMemory(scope: String): Result<HotMemoryData> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/memories/hot?scope=${android.net.Uri.encode(scope)}")
            if (status !in 200..299) error(readError(body, "热记忆读取失败"))
            val root = parseJsonObject(body) ?: error("热记忆返回格式异常")
            HotMemoryData(
                scope = root.str("scope", scope),
                path = root.str("path"),
                content = root.str("content"),
            )
        }
    }

    suspend fun saveHotMemory(scope: String, content: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("scope", scope)
                put("content", content)
            }
            val (status, body) = request("/api/memories/hot", "PUT", payload)
            if (status !in 200..299) error(readError(body, "热记忆保存失败"))
        }
    }

    suspend fun listPlugins(): Result<PluginsCatalogData> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/plugins")
            if (status !in 200..299) error(readError(body, "插件列表没有读到"))
            parsePluginsCatalogJson(body)
        }
    }

    suspend fun setPluginEnabled(id: String, enabled: Boolean): Result<InstalledPluginItem> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = request(
                    "/api/plugins/${android.net.Uri.encode(id)}/config",
                    "PUT",
                    buildJsonObject { put("enabled", enabled) },
                )
                if (status !in 200..299) error(readError(body, "插件开关保存失败"))
                val pluginObj = parseJsonObject(body)?.obj("plugin")
                parseInstalledPluginItem(pluginObj) ?: error("插件返回格式异常")
            }
        }

    suspend fun removePlugin(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/plugins/${android.net.Uri.encode(id)}",
                "DELETE",
            )
            if (status !in 200..299) error(readError(body, "卸载插件失败"))
        }
    }

    suspend fun listPluginMarket(): Result<PluginMarketData> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/plugins/market")
            if (status !in 200..299) error(readError(body, "插件市场索引没有读到"))
            parsePluginMarketJson(body)
        }
    }

    suspend fun syncPluginMarket(): Result<PluginMarketData> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/plugins/market/sync",
                "POST",
                readTimeoutMs = 45_000L,
            )
            if (status !in 200..299) error(readError(body, "同步插件市场失败"))
            parsePluginMarketJson(body)
        }
    }

    suspend fun installMarketPlugin(id: String, sourceId: String = ""): Result<InstalledPluginItem> =
        withContext(Dispatchers.IO) {
            runCatching {
                val payload = buildJsonObject {
                    put("id", id)
                    if (sourceId.isNotBlank()) put("source_id", sourceId)
                }
                val (status, body) = request(
                    "/api/plugins/market/install/plugin",
                    "POST",
                    payload,
                    readTimeoutMs = 45_000L,
                )
                if (status !in 200..299) error(readError(body, "安装插件失败"))
                val pluginObj = parseJsonObject(body)?.obj("plugin")
                parseInstalledPluginItem(pluginObj) ?: error("安装返回格式异常")
            }
        }

    suspend fun installMarketBlueprint(
        id: String,
        sourceId: String = "",
    ): Result<List<String>> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("id", id)
                if (sourceId.isNotBlank()) put("source_id", sourceId)
            }
            val (status, body) = request(
                "/api/plugins/market/install/blueprint",
                "POST",
                payload,
                readTimeoutMs = 45_000L,
            )
            if (status !in 200..299) error(readError(body, "安装角色模板失败"))
            val root = parseJsonObject(body)
            root?.arr("installed_plugins").asStringList()
        }
    }

    suspend fun listMcpServers(): Result<List<McpServerItem>> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/capabilities/mcp")
            if (status !in 200..299) error(readError(body, "MCP 服务器列表没有读到"))
            parseMcpServersJson(body)
        }
    }

    suspend fun probeMcpServer(id: String): Result<McpProbeResult> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/capabilities/mcp/${android.net.Uri.encode(id)}/probe",
                "POST",
                readTimeoutMs = 30_000L,
            )
            if (status !in 200..299) {
                return@runCatching McpProbeResult(ok = false, error = readError(body, "探针请求失败"))
            }
            parseMcpProbeJson(body)
        }
    }

    suspend fun searchServerHistory(
        query: String,
        agentId: String = "",
        limit: Int = 20,
    ): Result<List<ServerHistorySearchHit>> = withContext(Dispatchers.IO) {
        runCatching {
            val trimmed = query.trim()
            if (trimmed.isEmpty()) return@runCatching emptyList()
            val qs = buildString {
                append("q=").append(android.net.Uri.encode(trimmed))
                if (agentId.isNotBlank()) append("&agent_id=").append(android.net.Uri.encode(agentId))
                append("&limit=").append(limit.coerceIn(1, 50))
            }
            val (status, body) = request("/api/history/search?$qs")
            if (status !in 200..299) error(readError(body, "历史搜索失败"))
            parseServerHistorySearchJson(body)
        }
    }

    suspend fun cancelSchedule(scheduleId: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/schedules/${android.net.Uri.encode(scheduleId)}",
                "DELETE",
            )
            if (status !in 200..299) error(readError(body, "取消定时任务失败"))
        }
    }

    suspend fun listWorkspaceFiles(
        path: String = "",
        query: String = "",
        client: String = "",
    ): Result<WorkspaceFileListing> = withContext(Dispatchers.IO) {
        runCatching {
            val qs = buildString {
                append("path=").append(android.net.Uri.encode(path))
                if (query.isNotBlank()) append("&q=").append(android.net.Uri.encode(query))
                append("&sort=name&descending=false&limit=300&offset=0")
            }
            val urlPath = if (client.isBlank()) {
                "/api/files?$qs"
            } else {
                "/api/clients/${android.net.Uri.encode(client)}/files?$qs"
            }
            val (status, body) = request(urlPath)
            if (status !in 200..299) error(readError(body, "目录没有读到"))
            val parsed = parseWorkspaceFileListingJson(body, path)
            val needle = query.trim().lowercase(Locale.ROOT)
            if (needle.isEmpty()) {
                parsed
            } else {
                val filtered = parsed.items.filter { item ->
                    item.name.lowercase(Locale.ROOT).contains(needle) ||
                        item.path.lowercase(Locale.ROOT).contains(needle)
                }
                parsed.copy(items = filtered, total = filtered.size)
            }
        }
    }

    internal suspend fun previewWorkspaceFile(
        path: String,
        client: String = "",
    ): Result<WorkspaceFilePreview> = withContext(Dispatchers.IO) {
        runCatching {
            val encoded = android.net.Uri.encode(path)
            if (isPreviewableImagePath(path)) {
                val downloadPath = if (client.isBlank()) {
                    "/api/files/download?path=$encoded"
                } else {
                    "/api/clients/${android.net.Uri.encode(client)}/files/download?path=$encoded"
                }
                val bytes = downloadBytes(downloadPath)
                return@runCatching WorkspaceFilePreview.Image(bytes)
            }
            val urlPath = if (client.isBlank()) {
                "/api/files/preview?path=$encoded"
            } else {
                "/api/clients/${android.net.Uri.encode(client)}/files/preview?path=$encoded"
            }
            executeWithFailover(idempotent = true, readTimeoutMs = 30_000L) { attemptClient, baseUrl ->
                val call = attemptClient.newCall(
                    Request.Builder()
                        .url(baseUrl + urlPath)
                        .header("accept", "*/*")
                        .get()
                        .build(),
                )
                call.execute().use { response ->
                    if (isGatewayProxyFailure(response, idempotent = true)) {
                        throw EndpointUnreachableException(IOException("HTTP ${response.code}"))
                    }
                    ServerEndpointStore.markSuccess(baseUrl)
                    val contentType = response.header("content-type").orEmpty().lowercase(Locale.ROOT)
                    if (!response.isSuccessful) {
                        val errBody = response.body.string()
                        if (errBody.contains("binary file", ignoreCase = true)) {
                            return@executeWithFailover WorkspaceFilePreview.Unsupported("二进制文件暂不支持文本预览")
                        }
                        error(readError(errBody, "预览没有读到"))
                    }
                    if (contentType.startsWith("image/")) {
                        val bytes = response.body.bytes()
                        if (bytes.size > SERVER_FILE_BYTES) error("文件太大，不能在手机端预览")
                        return@executeWithFailover WorkspaceFilePreview.Image(bytes)
                    }
                    parseWorkspaceFilePreviewJson(response.body.string())
                }
            }
        }
    }

    suspend fun saveWorkspaceTextFile(
        path: String,
        content: String,
        expectedRevision: String = "",
        client: String = "",
    ): Result<String> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("path", path)
                put("content", content)
                if (expectedRevision.isNotBlank()) put("expected_revision", expectedRevision)
            }
            val endpoint = if (client.isBlank()) {
                "/api/files/text"
            } else {
                "/api/clients/${android.net.Uri.encode(client)}/files/text"
            }
            val (code, body) = request(endpoint, "POST", payload)
            if (code !in 200..299) error(readError(body, "保存文件失败"))
            parseJsonObject(body)?.obj("entry")?.str("revision").orEmpty()
        }
    }

    suspend fun trashWorkspaceFile(
        path: String,
        expectedRevision: String = "",
        client: String = "",
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("path", path)
                if (expectedRevision.isNotBlank()) put("expected_revision", expectedRevision)
            }
            val endpoint = if (client.isBlank()) {
                "/api/files/trash"
            } else {
                "/api/clients/${android.net.Uri.encode(client)}/files/trash"
            }
            val (code, body) = request(endpoint, "POST", payload)
            if (code !in 200..299) error(readError(body, "移入回收站失败"))
        }
    }

    suspend fun uploadWorkspaceFile(
        dirPath: String,
        name: String,
        bytes: ByteArray,
        client: String = "",
    ): Result<String> = withContext(Dispatchers.IO) {
        runCatching {
            if (bytes.size > SERVER_FILE_BYTES) error("一次最多 20 MB")
            val cleanName = name.trim().replace(Regex("[/\\\\\\u0000]"), "_").ifBlank { "upload.bin" }
            val query = "path=${android.net.Uri.encode(dirPath)}&name=${android.net.Uri.encode(cleanName)}"
            val uploadEndpoint = if (client.isBlank()) {
                "/api/files/upload?$query"
            } else {
                "/api/clients/${android.net.Uri.encode(client)}/files/upload?$query"
            }
            executeWithFailover(
                idempotent = true,
                readTimeoutMs = 60_000L,
                writeTimeoutMs = 60_000L,
            ) { attemptClient, baseUrl ->
                val call = attemptClient.newCall(
                    Request.Builder()
                        .url("$baseUrl$uploadEndpoint")
                        .header("accept", "application/json")
                        .post(bytes.toRequestBody(octetType))
                        .build(),
                )
                call.execute().use { response ->
                    if (isGatewayProxyFailure(response, idempotent = true)) {
                        throw EndpointUnreachableException(IOException("HTTP ${response.code}"))
                    }
                    ServerEndpointStore.markSuccess(baseUrl)
                    val body = response.body.string()
                    if (!response.isSuccessful) error(readError(body, "文件上传失败"))
                    parseJsonObject(body)?.obj("entry")?.str("path").orEmpty().ifBlank { cleanName }
                }
            }
        }
    }

    suspend fun update(currentCode: Long): Result<AppUpdate?> = withContext(Dispatchers.IO) {
        resolveAppUpdateWithFallback(
            fetchReleaseCenter = {
                runCatching {
                    val baseUrl = BuildConfig.RELEASES_BASE_URL.trim().trimEnd('/')
                    val slug = BuildConfig.RELEASES_APP_SLUG.trim()
                    val platform = BuildConfig.RELEASES_PLATFORM.trim().ifEmpty { "android-arm64" }
                    val channel = BuildConfig.RELEASES_CHANNEL.trim().ifEmpty { "stable" }
                    if (baseUrl.isBlank() || slug.isBlank()) {
                        error("未配置发布中心地址")
                    }
                    val url =
                        "$baseUrl/api/v1/apps/$slug/latest?platform=$platform&channel=$channel&current_code=$currentCode"
                    val request = Request.Builder()
                        .url(url)
                        .header("Accept", "application/json")
                        .get()
                        .build()
                    externalHttpClient.newCall(request).execute().use { response ->
                        val body = response.body.string()
                        if (response.code != 200) error("发布中心返回 ${response.code}")
                        parseReleaseCenterUpdateJson(body, baseUrl, currentCode)
                    }
                }
            },
            fetchCenterHost = {
                runCatching {
                    val (baseUsed, status, body) = requestWithBase("/install/astmora.apk.json")
                    if (status != 200) error("服务器没有更新信息")
                    parseCenterUpdateManifestJson(body, baseUsed, currentCode)
                }
            },
        )
    }

    suspend fun probeEndpoint(rawOrBaseUrl: String): ServerEndpointProbe = withContext(Dispatchers.IO) {
        val normalized = normalizeServerBaseUrl(rawOrBaseUrl)
            ?: return@withContext ServerEndpointProbe(false, message = "地址格式不正确")
        val started = System.nanoTime()
        val probeClient = httpClient.newBuilder()
            .connectTimeout(3, TimeUnit.SECONDS)
            .readTimeout(4, TimeUnit.SECONDS)
            .build()
        try {
            val request = Request.Builder()
                .url("$normalized/api/devices")
                .header("accept", "application/json")
                .get()
                .build()
            probeClient.newCall(request).execute().use { response ->
                val body = response.body.string()
                if (response.code !in 200..299) {
                    return@withContext ServerEndpointProbe(false, message = "HTTP ${response.code}")
                }
                val valid = parseJsonObject(body)?.arr("devices") != null
                if (!valid) {
                    return@withContext ServerEndpointProbe(false, message = "不是 Astmora 服务")
                }
                val ms = ((System.nanoTime() - started) / 1_000_000L).coerceAtLeast(1L)
                val at = SimpleDateFormat("HH:mm:ss", Locale.getDefault()).format(Date())
                ServerEndpointProbe(
                    reachable = true,
                    latencyMs = ms,
                    message = "在线 · $ms ms",
                    checkedAt = at,
                )
            }
        } catch (_: SocketTimeoutException) {
            ServerEndpointProbe(false, message = "连接超时")
        } catch (_: IOException) {
            ServerEndpointProbe(false, message = "无法连接")
        } catch (_: Exception) {
            ServerEndpointProbe(false, message = "连接失败")
        }
    }

    suspend fun chat(
        agent: String,
        session: String,
        message: String,
        context: Context,
        onEvent: (ChatStreamEvent) -> Unit,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            ServerEndpointStore.init(context)
            val attachmentPaths = extractDownloadPathsFromMessage(message)
            val payload = buildJsonObject {
                put("message", message)
                put("session", session)
                if (attachmentPaths.isNotEmpty()) {
                    put("attachment_paths", JsonArray(attachmentPaths.map { JsonPrimitive(it) }))
                }
            }.toString()
            val device = deviceId(context)
            executeWithFailover(idempotent = false, readTimeoutMs = 0L) { attemptClient, baseUrl ->
                val call = attemptClient.newCall(
                    Request.Builder()
                        .url("$baseUrl/api/agent/${android.net.Uri.encode(agent)}/chat")
                        .header("accept", "text/event-stream")
                        .header("x-astmora-device", device)
                        .post(payload.toRequestBody(jsonType))
                        .build(),
                )
                call.execute().use { response ->
                    if (isGatewayProxyFailure(response, idempotent = false)) {
                        throw EndpointUnreachableException(IOException("HTTP ${response.code}"))
                    }
                    if (!response.isSuccessful) {
                        ServerEndpointStore.markSuccess(baseUrl, context)
                        error("没有发出去")
                    }
                    ServerEndpointStore.markSuccess(baseUrl, context)
                    val source = response.body.source()
                    while (true) {
                        val line = source.readUtf8Line() ?: break
                        if (!line.startsWith("data:")) continue
                        val row = parseJsonObject(line.removePrefix("data:").trim()) ?: continue
                        val event = parseChatSseEvent(row) ?: continue
                        withContext(Dispatchers.Main.immediate) { onEvent(event) }
                    }
                }
            }
        }
    }

    suspend fun stop(agent: String, session: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, _) = request(
                "/api/agent/${android.net.Uri.encode(agent)}/stop",
                "POST",
                buildJsonObject { put("session", session) },
            )
            if (status !in 200..299) error("没有停下来")
        }
    }

    suspend fun listChoices(
        agent: String = "",
        session: String = "",
        pendingOnly: Boolean = true,
    ): Result<List<ChoiceCardItem>> = withContext(Dispatchers.IO) {
        runCatching {
            val params = buildList {
                if (agent.isNotBlank()) add("agent=${android.net.Uri.encode(agent)}")
                if (session.isNotBlank()) add("session=${android.net.Uri.encode(session)}")
                if (pendingOnly) add("pending=true")
            }
            val query = if (params.isEmpty()) "" else "?" + params.joinToString("&")
            val (status, body) = request("/api/choices$query", "GET", null)
            if (status !in 200..299) error("选择卡片读取失败")
            parseChoiceCardsJson(body)
        }
    }

    suspend fun answerChoice(
        id: String,
        selectedIds: List<String>,
        customText: String = "",
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put(
                    "selected_ids",
                    kotlinx.serialization.json.JsonArray(selectedIds.map { kotlinx.serialization.json.JsonPrimitive(it) }),
                )
                put("custom_text", customText.trim())
            }
            val (status, body) = request(
                "/api/choices/${android.net.Uri.encode(id)}/answer",
                "POST",
                payload,
            )
            if (status !in 200..299) error(body.ifBlank { "提交选择失败" })
        }
    }

    suspend fun cancelChoice(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, _) = request(
                "/api/choices/${android.net.Uri.encode(id)}/cancel",
                "POST",
                null,
            )
            if (status !in 200..299) error("关闭失败")
        }
    }

    suspend fun listPendingApprovals(
        agent: String = "",
        session: String = "",
    ): Result<List<SecurityApprovalItem>> = withContext(Dispatchers.IO) {
        runCatching {
            val params = buildList {
                if (agent.isNotBlank()) add("agent=${android.net.Uri.encode(agent)}")
                if (session.isNotBlank()) add("session=${android.net.Uri.encode(session)}")
            }
            val query = if (params.isEmpty()) "" else "?" + params.joinToString("&")
            val (status, body) = request("/api/security/approvals$query", "GET", null)
            if (status !in 200..299) error("审批列表读取失败")
            parseSecurityApprovalsJson(body)
        }
    }

    suspend fun resolveSecurityApproval(
        id: String,
        decision: String,
        reason: String = "",
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("decision", decision)
                if (reason.isNotBlank()) {
                    put("reason", reason.trim())
                }
            }
            val (status, body) = request(
                "/api/security/approvals/${android.net.Uri.encode(id)}/resolve",
                "POST",
                payload,
            )
            if (status !in 200..299) error(readError(body, "审批提交失败"))
        }
    }

    suspend fun getBoardSnapshot(
        agent: String = "",
    ): Result<BoardSnapshotData> = withContext(Dispatchers.IO) {
        runCatching {
            val suffix = if (agent.isNotBlank()) "?agent=${android.net.Uri.encode(agent)}" else ""
            val (status, body) = request("/api/board$suffix", "GET", null)
            if (status !in 200..299) error(readError(body, "看板读取失败"))
            parseBoardSnapshotJson(body) ?: error("看板返回格式异常")
        }
    }

    suspend fun mutateWindowAttention(
        agentId: String,
        sessionId: String,
        action: String,
        title: String = "",
        summary: String = "",
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("agent_id", agentId)
                put("session_id", sessionId)
                put("action", action)
                if (title.isNotBlank()) put("title", title.trim())
                if (summary.isNotBlank()) put("summary", summary.trim())
            }
            val (status, body) = request("/api/board/attention", "POST", payload)
            if (status !in 200..299) error(readError(body, "更新窗口注意力失败"))
        }
    }

    suspend fun startDagNode(
        dagId: String,
        nodeId: String,
        windowAgentId: String,
        windowSessionId: String,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("window_agent_id", windowAgentId)
                put("window_session_id", windowSessionId)
            }
            val (code, body) = request(
                "/api/board/dags/${android.net.Uri.encode(dagId)}/nodes/${android.net.Uri.encode(nodeId)}/start",
                "POST",
                payload,
            )
            if (code !in 200..299) error(readError(body, "开始节点失败"))
        }
    }

    suspend fun completeDagNode(
        dagId: String,
        nodeId: String,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = request(
                "/api/board/dags/${android.net.Uri.encode(dagId)}/nodes/${android.net.Uri.encode(nodeId)}/complete",
                "POST",
                buildJsonObject {},
            )
            if (code !in 200..299) error(readError(body, "完成节点失败"))
        }
    }

    suspend fun archiveDag(dagId: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = request(
                "/api/board/dags/${android.net.Uri.encode(dagId)}/archive",
                "POST",
                null,
            )
            if (code !in 200..299) error(readError(body, "归档 DAG 失败"))
        }
    }

    suspend fun deleteDag(dagId: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = request(
                "/api/board/dags/${android.net.Uri.encode(dagId)}",
                "DELETE",
                null,
            )
            if (code !in 200..299) error(readError(body, "删除 DAG 失败"))
        }
    }

    fun attachmentLimitMessage(size: Long, mime: String): String {
        if (size < 0) return ""
        if (mime.startsWith("image/") && size > IMAGE_BYTES) return "图片超过 8 MB"
        if (size > SERVER_FILE_BYTES) return "一次最多 20 MB"
        return ""
    }

    fun composeAttachmentMessage(text: String, files: List<UploadedChatFile>): String {
        val lines = mutableListOf<String>()
        val body = text.trim()
        if (body.isNotEmpty()) lines += body
        for (file in files) {
            val label = file.name.trim().replace(Regex("[\r\n\"]"), "_").ifBlank { "附件" }
            val ref = file.url.ifBlank { file.path }
            lines += if (ref.isNotBlank()) "附件 $label $ref" else "附件 $label"
            if (file.mime.startsWith("image/") && file.url.isNotBlank()) {
                val alt = label.replace("[", "").replace("]", "").ifBlank { "图片" }
                lines += "![$alt](${file.url})"
            }
        }
        return lines.joinToString("\n").trim()
    }

    fun safeUploadFileName(value: String): String {
        val raw = value.trim().replace('\\', '/').substringAfterLast('/')
        val cleaned = raw
            .replace(Regex("[\\u0000-\\u001f/\\\\:\"]"), "")
            .replace(Regex("\\s+"), "_")
            .trim('_')
        val base = cleaned.ifBlank { "attachment-${System.currentTimeMillis()}.bin" }
        val dot = base.lastIndexOf('.')
        val stem = (if (dot <= 0) base else base.substring(0, dot)).take(120)
        val extension = if (dot <= 0 || dot == base.lastIndex) "" else base.substring(dot + 1).take(20)
        val suffix = if (extension.isEmpty()) "" else ".$extension"
        val id = UUID.randomUUID().toString().replace("-", "").take(8)
        return "${System.currentTimeMillis()}-$id-$stem$suffix"
    }

    suspend fun uploadChatFile(name: String, mime: String, bytes: ByteArray): UploadedChatFile =
        withContext(Dispatchers.IO) {
            val storedMime = mime.ifBlank { "application/octet-stream" }
            val limit = attachmentLimitMessage(bytes.size.toLong(), storedMime)
            if (limit.isNotEmpty()) error(limit)
            val stored = safeUploadFileName(name)
            val key = UUID.randomUUID().toString()
            val query = "path=${android.net.Uri.encode(CHAT_UPLOAD_DIR)}" +
                "&name=${android.net.Uri.encode(stored)}" +
                "&idempotency_key=${android.net.Uri.encode(key)}"
            executeWithFailover(
                idempotent = true,
                readTimeoutMs = 60_000L,
                writeTimeoutMs = 60_000L,
            ) { attemptClient, baseUrl ->
                val call = attemptClient.newCall(
                    Request.Builder()
                        .url("$baseUrl/api/files/upload?$query")
                        .header("accept", "application/json")
                        .post(bytes.toRequestBody(octetType))
                        .build(),
                )
                call.execute().use { response ->
                    if (isGatewayProxyFailure(response, idempotent = true)) {
                        throw EndpointUnreachableException(IOException("HTTP ${response.code}"))
                    }
                    ServerEndpointStore.markSuccess(baseUrl)
                    val body = response.body.string()
                    if (response.code == 413 || body.contains("file_too_large")) error("一次最多 20 MB")
                    if (!response.isSuccessful) error(readError(body, "附件没有传上去").ifBlank { "附件没有传上去" })
                    val storedPath = parseJsonObject(body)?.obj("entry")?.str("path").orEmpty()
                    if (storedPath.isBlank()) error("附件没有传上去")
                    UploadedChatFile(
                        name = name.trim().ifBlank { stored },
                        path = storedPath,
                        url = "/api/files/download?path=${android.net.Uri.encode(storedPath)}",
                        mime = storedMime,
                    )
                }
            }
        }

    suspend fun transcribeAudio(
        bytes: ByteArray,
        fileName: String = "voice.m4a",
        mimeType: String = "audio/mp4",
        language: String = "",
        prompt: String = "",
    ): AudioTranscriptionResult = withContext(Dispatchers.IO) {
        transcribeAudioSync(bytes, fileName, mimeType, language, prompt)
    }

    @JvmOverloads
    fun transcribeAudioSync(
        bytes: ByteArray,
        fileName: String = "voice.m4a",
        mimeType: String = "audio/mp4",
        language: String = "",
        prompt: String = "",
    ): AudioTranscriptionResult {
        if (bytes.isEmpty()) error("录音内容为空")
        if (bytes.size > 32 * 1024 * 1024) error("单段录音不能超过 32 MB")
        val safeName = fileName.trim().ifBlank { "voice.m4a" }
        val safeMime = mimeType.trim().ifBlank { "audio/mp4" }
        val query = buildList {
            add("filename=${android.net.Uri.encode(safeName)}")
            if (language.isNotBlank()) add("language=${android.net.Uri.encode(language.trim())}")
            if (prompt.isNotBlank()) add("prompt=${android.net.Uri.encode(prompt.trim())}")
        }.joinToString("&")
        val mediaType = runCatching { safeMime.toMediaType() }
            .getOrElse { "audio/mp4".toMediaType() }

        return executeWithFailover(
            idempotent = true,
            readTimeoutMs = 90_000L,
            writeTimeoutMs = 30_000L,
        ) { attemptClient, baseUrl ->
            val call = attemptClient.newCall(
                Request.Builder()
                    .url("$baseUrl/api/audio/transcriptions?$query")
                    .header("accept", "application/json")
                    .header("content-type", safeMime)
                    .post(bytes.toRequestBody(mediaType))
                    .build(),
            )
            call.execute().use { response ->
                if (isGatewayProxyFailure(response, idempotent = true)) {
                    throw EndpointUnreachableException(IOException("HTTP ${response.code}"))
                }
                ServerEndpointStore.markSuccess(baseUrl)
                val body = response.body.string()
                if (
                    response.code == 404 ||
                    (response.code == 503 && body.contains("asr_not_configured"))
                ) {
                    throw AsrUnavailableException("服务端尚未启用语音识别 (ASR)")
                }
                if (response.code == 413 || body.contains("audio_too_large")) {
                    error("单段录音不能超过 32 MB")
                }
                if (!response.isSuccessful) {
                    error(readError(body, "语音转写失败").ifBlank { "语音转写失败" })
                }
                val parsed = parseJsonObject(body)
                val text = parsed?.str("text").orEmpty().trim()
                val duration = (parsed?.get("duration") as? JsonPrimitive)?.doubleOrNull ?: 0.0
                AudioTranscriptionResult(
                    text = text,
                    language = parsed?.str("language").orEmpty(),
                    durationSeconds = duration,
                    model = parsed?.str("model").orEmpty(),
                )
            }
        }
    }

    suspend fun fetchAudioStatus(probe: Boolean = true): AudioStatusSnapshot = withContext(Dispatchers.IO) {
        val (status, body) = request("/api/audio/status?probe=${if (probe) "true" else "false"}")
        if (status !in 200..299) return@withContext AudioStatusSnapshot()
        val obj = parseJsonObject(body) ?: return@withContext AudioStatusSnapshot()
        val asrObj = obj["asr"] as? JsonObject
        val ttsObj = obj["tts"] as? JsonObject
        val asrConfigured = asrObj?.bool("configured") ?: obj.bool("configured")
        val asrAvailable = asrObj?.bool("available") ?: obj.bool("available")
        val asrModel = asrObj?.str("model").orEmpty().ifBlank { obj.str("model") }
        val asrVad = asrObj?.str("vad").orEmpty()
        val vpObj = asrObj?.get("voiceprint") as? JsonObject
        val vpAvailable = vpObj?.bool("available") ?: false
        val vpEnrolled = vpObj?.bool("enrolled") ?: false
        val vpEnabled = vpObj?.bool("enabled") ?: true
        val vpThreshold = (vpObj?.get("threshold") as? JsonPrimitive)?.doubleOrNull ?: 0.58
        val ttsConfigured = ttsObj?.bool("configured") ?: false
        val ttsAvailable = ttsObj?.bool("available") ?: false
        val ttsModel = ttsObj?.str("model").orEmpty()
        val ttsStreaming = ttsObj?.bool("streaming") ?: false
        val defaultVoice = ttsObj?.str("voice").orEmpty().ifBlank { "vivian" }
        AudioStatusSnapshot(
            asrConfigured = asrConfigured,
            asrAvailable = asrAvailable,
            asrModel = asrModel,
            asrVad = asrVad,
            ttsConfigured = ttsConfigured,
            ttsAvailable = ttsAvailable,
            ttsModel = ttsModel,
            ttsStreaming = ttsStreaming,
            defaultVoice = defaultVoice,
            voiceReady = obj.bool("voice_ready") || (asrAvailable && ttsAvailable),
            voiceprintAvailable = vpAvailable,
            voiceprintEnrolled = vpEnrolled,
            voiceprintEnabled = vpEnabled,
            voiceprintThreshold = vpThreshold,
        )
    }

    private fun parseVoiceprintStatus(obj: JsonObject?): VoiceprintStatusSnapshot {
        if (obj == null) return VoiceprintStatusSnapshot()
        val profiles = (obj["profiles"] as? JsonArray)?.mapNotNull { el ->
            val p = el as? JsonObject ?: return@mapNotNull null
            val id = p.str("id")
            if (id.isBlank()) return@mapNotNull null
            VoiceprintProfileItem(
                id = id,
                name = p.str("name").ifBlank { id },
                role = p.str("role").ifBlank { "owner" },
                samplesCount = p.int("samples_count"),
                totalSpeechSecs = (p["total_speech_secs"] as? JsonPrimitive)?.doubleOrNull ?: 0.0,
            )
        }.orEmpty()
        return VoiceprintStatusSnapshot(
            available = obj.bool("available"),
            model = obj.str("model"),
            enrolled = obj.bool("enrolled") || profiles.isNotEmpty(),
            enabled = (obj["enabled"] as? JsonPrimitive)?.booleanOrNull ?: true,
            threshold = (obj["threshold"] as? JsonPrimitive)?.doubleOrNull ?: 0.58,
            profiles = profiles,
        )
    }

    suspend fun fetchVoiceprintStatus(): VoiceprintStatusSnapshot = withContext(Dispatchers.IO) {
        val (status, body) = request("/api/audio/voiceprint")
        if (status !in 200..299) return@withContext VoiceprintStatusSnapshot()
        parseVoiceprintStatus(parseJsonObject(body))
    }

    suspend fun updateVoiceprintSettings(
        enabled: Boolean? = null,
        threshold: Double? = null,
    ): Result<Pair<Boolean, Double>> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                if (enabled != null) put("enabled", enabled)
                if (threshold != null) put("threshold", threshold)
            }
            val (status, body) = request("/api/audio/voiceprint/settings", "PUT", payload)
            if (status !in 200..299) error(readError(body, "声纹配置保存失败"))
            val obj = parseJsonObject(body)
            val en = (obj?.get("enabled") as? JsonPrimitive)?.booleanOrNull ?: (enabled ?: true)
            val thr = (obj?.get("threshold") as? JsonPrimitive)?.doubleOrNull ?: (threshold ?: 0.58)
            en to thr
        }
    }

    suspend fun enrollVoiceprintWav(
        wavBytes: ByteArray,
        profileId: String = "owner",
        name: String = "主人",
        append: Boolean = true,
    ): Result<VoiceprintStatusSnapshot> = withContext(Dispatchers.IO) {
        runCatching {
            if (wavBytes.isEmpty()) error("录音内容为空")
            val wavType = "audio/wav".toMediaType()
            executeWithFailover(
                idempotent = false,
                readTimeoutMs = 30_000L,
                writeTimeoutMs = 20_000L,
            ) { attemptClient, baseUrl ->
                val form = MultipartBody.Builder()
                    .setType(MultipartBody.FORM)
                    .addFormDataPart("file", "owner_enroll.wav", wavBytes.toRequestBody(wavType))
                    .addFormDataPart("profile_id", profileId)
                    .addFormDataPart("name", name)
                    .addFormDataPart("role", "owner")
                    .addFormDataPart("append", if (append) "true" else "false")
                    .build()
                val req = Request.Builder()
                    .url("$baseUrl/api/audio/voiceprint/enroll")
                    .header("accept", "application/json")
                    .post(form)
                    .build()
                attemptClient.newCall(req).execute().use { resp ->
                    val body = resp.body.string()
                    if (!resp.isSuccessful) {
                        error(readError(body, "声纹录入失败").ifBlank { "声纹录入失败" })
                    }
                    val obj = parseJsonObject(body)
                    val statusObj = (obj?.get("status") as? JsonObject) ?: obj
                    val parsed = parseVoiceprintStatus(statusObj)
                    val en = (obj?.get("enabled") as? JsonPrimitive)?.booleanOrNull ?: parsed.enabled
                    val thr = (obj?.get("threshold") as? JsonPrimitive)?.doubleOrNull ?: parsed.threshold
                    parsed.copy(enabled = en, threshold = thr)
                }
            }
        }
    }

    suspend fun verifyVoiceprintWav(
        wavBytes: ByteArray,
        threshold: Double = 0.58,
    ): Result<VoiceprintVerifyResult> = withContext(Dispatchers.IO) {
        runCatching {
            if (wavBytes.isEmpty()) error("录音内容为空")
            val wavType = "audio/wav".toMediaType()
            executeWithFailover(
                idempotent = true,
                readTimeoutMs = 20_000L,
                writeTimeoutMs = 15_000L,
            ) { attemptClient, baseUrl ->
                val form = MultipartBody.Builder()
                    .setType(MultipartBody.FORM)
                    .addFormDataPart("file", "owner_verify.wav", wavBytes.toRequestBody(wavType))
                    .addFormDataPart("threshold", "%.2f".format(threshold))
                    .build()
                val req = Request.Builder()
                    .url("$baseUrl/api/audio/voiceprint/verify")
                    .header("accept", "application/json")
                    .post(form)
                    .build()
                attemptClient.newCall(req).execute().use { resp ->
                    val body = resp.body.string()
                    if (!resp.isSuccessful) {
                        error(readError(body, "声纹校验失败").ifBlank { "声纹校验失败" })
                    }
                    val obj = parseJsonObject(body) ?: error("返回数据异常")
                    VoiceprintVerifyResult(
                        enrolled = obj.bool("enrolled"),
                        matched = obj.bool("matched"),
                        score = (obj["score"] as? JsonPrimitive)?.doubleOrNull ?: 0.0,
                        threshold = (obj["threshold"] as? JsonPrimitive)?.doubleOrNull ?: threshold,
                        speakerName = obj.str("speaker_name").ifBlank { obj.str("candidate_name") },
                        speechSecs = (obj["speech_secs"] as? JsonPrimitive)?.doubleOrNull ?: 0.0,
                    )
                }
            }
        }
    }

    suspend fun deleteVoiceprint(profileId: String = "owner"): Result<VoiceprintStatusSnapshot> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/audio/voiceprint/${java.net.URLEncoder.encode(profileId.trim().ifBlank { "owner" }, "UTF-8")}",
                "DELETE",
            )
            if (status !in 200..299) error(readError(body, "清除声纹失败"))
            val obj = parseJsonObject(body)
            parseVoiceprintStatus((obj?.get("status") as? JsonObject) ?: obj)
        }
    }

    suspend fun respondVoiceCall(
        callId: String,
        action: String,
        resolvedBy: String = "android",
    ): Boolean = withContext(Dispatchers.IO) {
        val cleanId = callId.trim()
        if (cleanId.isEmpty()) return@withContext false
        val payload = buildJsonObject {
            put("action", action.trim())
            if (resolvedBy.isNotBlank()) put("resolved_by", resolvedBy.trim())
        }
        val (status, _) = request(
            path = "/api/voice/calls/${java.net.URLEncoder.encode(cleanId, "UTF-8")}/respond",
            method = "POST",
            body = payload,
        )
        status in 200..299
    }

    suspend fun fetchAudioVoices(): Pair<String, List<AudioVoiceOption>> = withContext(Dispatchers.IO) {
        val (status, body) = request("/api/audio/voices")
        if (status !in 200..299) return@withContext ("vivian" to emptyList())
        val obj = parseJsonObject(body) ?: return@withContext ("vivian" to emptyList())
        val defaultVoice = obj.str("default_voice").ifBlank { "vivian" }
        val arr = obj["voices"] as? JsonArray ?: return@withContext (defaultVoice to emptyList())
        val items = arr.mapNotNull { elem ->
            when (elem) {
                is JsonPrimitive -> {
                    val id = elem.contentOrNull?.trim().orEmpty()
                    if (id.isNotEmpty()) AudioVoiceOption(id = id, name = id) else null
                }
                is JsonObject -> {
                    val id = elem.str("id").ifBlank { elem.str("name") }.trim()
                    if (id.isNotEmpty()) {
                        AudioVoiceOption(
                            id = id,
                            name = elem.str("name").ifBlank { id },
                            language = elem.str("language"),
                            description = elem.str("description"),
                        )
                    } else {
                        null
                    }
                }
                else -> null
            }
        }
        defaultVoice to items
    }

    suspend fun downloadBytes(url: String): ByteArray = withContext(Dispatchers.IO) {
        val trimmed = url.trim()
        when {
            trimmed.startsWith("/api/") -> {
                executeWithFailover(idempotent = true, readTimeoutMs = 60_000L) { attemptClient, baseUrl ->
                    fetchDownloadBytes(attemptClient, baseUrl + trimmed, allowGatewayRetry = true)
                        .also { ServerEndpointStore.markSuccess(baseUrl) }
                }
            }
            trimmed.startsWith("https://") || trimmed.startsWith("http://") -> {
                val matchedPrefix = ServerEndpointStore.endpoints()
                    .firstOrNull { trimmed.startsWith(it.baseUrl) }
                val apiSuffix = matchedPrefix?.let {
                    trimmed.removePrefix(it.baseUrl).takeIf { path -> path.startsWith("/api/") }
                }
                val directClient = httpClient.newBuilder()
                    .connectTimeout(4, TimeUnit.SECONDS)
                    .readTimeout(60, TimeUnit.SECONDS)
                    .build()
                try {
                    fetchDownloadBytes(directClient, trimmed, allowGatewayRetry = apiSuffix != null)
                } catch (error: IOException) {
                    if (apiSuffix == null) throw error
                    executeWithFailover(idempotent = true, readTimeoutMs = 60_000L) { attemptClient, baseUrl ->
                        fetchDownloadBytes(attemptClient, baseUrl + apiSuffix, allowGatewayRetry = true)
                            .also { ServerEndpointStore.markSuccess(baseUrl) }
                    }
                }
            }
            else -> error("图片没有读到")
        }
    }

    private fun fetchDownloadBytes(
        client: OkHttpClient,
        targetUrl: String,
        allowGatewayRetry: Boolean,
    ): ByteArray {
        val call = client.newCall(
            Request.Builder()
                .url(targetUrl)
                .header("accept", "*/*")
                .get()
                .build(),
        )
        call.execute().use { response ->
            if (allowGatewayRetry && isGatewayProxyFailure(response, idempotent = true)) {
                throw EndpointUnreachableException(IOException("HTTP ${response.code}"))
            }
            if (!response.isSuccessful) error("图片没有读到")
            val payload = response.body
            val length = payload.contentLength()
            if (length > SERVER_FILE_BYTES) error("一次最多 20 MB")
            val bytes = payload.bytes()
            if (bytes.size > SERVER_FILE_BYTES) error("一次最多 20 MB")
            return bytes
        }
    }

    suspend fun listLlmProviders(): Result<List<LlmProviderItem>> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/llm/providers")
            if (status !in 200..299) error(readError(body, "模型渠道没有读到"))
            val rows = parseJsonObject(body)?.arr("providers") ?: return@runCatching emptyList()
            rows.mapNotNull { el ->
                val obj = el as? JsonObject ?: return@mapNotNull null
                val id = obj.str("id").trim()
                if (id.isEmpty()) return@mapNotNull null
                LlmProviderItem(
                    id = id,
                    vendor = obj.str("vendor"),
                    baseUrl = obj.str("base_url"),
                    hasApiKey = obj.bool("has_api_key", false),
                    defaultProtocol = obj.str("default_protocol", "openai_responses"),
                    enabled = obj.bool("enabled", true),
                    builtin = obj.bool("builtin", id.equals("astmora-official", ignoreCase = true)),
                )
            }
        }
    }

    suspend fun upsertLlmProvider(
        id: String,
        vendor: String,
        baseUrl: String,
        apiKey: String,
        defaultProtocol: String,
        enabled: Boolean = true,
    ): Result<LlmProviderItem> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/llm/providers",
                "POST",
                buildJsonObject {
                    put("id", id.trim())
                    put("vendor", vendor.trim())
                    put("base_url", baseUrl.trim())
                    put("api_key", apiKey)
                    put("default_protocol", defaultProtocol.trim().ifBlank { "openai_responses" })
                    put("enabled", enabled)
                },
            )
            if (status !in 200..299) error(readError(body, "渠道没有保存成功"))
            val root = parseJsonObject(body)
            val obj = root?.obj("provider") ?: root
            LlmProviderItem(
                id = obj?.str("id").orEmpty().ifBlank { id.trim() },
                vendor = obj?.str("vendor").orEmpty().ifBlank { vendor.trim() },
                baseUrl = obj?.str("base_url").orEmpty().ifBlank { baseUrl.trim() },
                hasApiKey = obj?.bool("has_api_key", apiKey.isNotBlank()) ?: apiKey.isNotBlank(),
                defaultProtocol = obj?.str("default_protocol").orEmpty().ifBlank { defaultProtocol },
                enabled = obj?.bool("enabled", enabled) ?: enabled,
                builtin = obj?.bool("builtin", id.trim().equals("astmora-official", ignoreCase = true))
                    ?: id.trim().equals("astmora-official", ignoreCase = true),
            )
        }
    }

    suspend fun setLlmProviderEnabled(id: String, enabled: Boolean): Result<LlmProviderItem> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = request(
                    "/api/llm/providers/${android.net.Uri.encode(id)}/enabled",
                    "PATCH",
                    buildJsonObject {
                        put("enabled", enabled)
                    },
                )
                if (status !in 200..299) error(readError(body, "切换渠道状态失败"))
                val root = parseJsonObject(body)
                val obj = root?.obj("provider") ?: root
                LlmProviderItem(
                    id = obj?.str("id").orEmpty().ifBlank { id },
                    vendor = obj?.str("vendor").orEmpty(),
                    baseUrl = obj?.str("base_url").orEmpty(),
                    hasApiKey = obj?.bool("has_api_key", false) ?: false,
                    defaultProtocol = obj?.str("default_protocol").orEmpty().ifBlank { "openai_chat" },
                    enabled = obj?.bool("enabled", enabled) ?: enabled,
                    builtin = obj?.bool("builtin", id.equals("astmora-official", ignoreCase = true))
                        ?: id.equals("astmora-official", ignoreCase = true),
                )
            }
        }

    suspend fun deleteLlmProvider(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/llm/providers/${android.net.Uri.encode(id)}",
                "DELETE",
            )
            if (status !in 200..299 && status != 404) error(readError(body, "渠道没有删除成功"))
        }
    }

    suspend fun scanLlmProviders(): Result<Int> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/llm/providers/scan",
                "POST",
                readTimeoutMs = 45_000L,
            )
            if (status !in 200..299) error(readError(body, "扫描上游模型失败"))
            val obj = parseJsonObject(body)
            obj?.int("discovered_count", obj.arr("model_ids")?.size ?: 0) ?: 0
        }
    }

    suspend fun loadConfigCenter(category: String = ""): Result<ConfigCenterData> =
        withContext(Dispatchers.IO) {
            runCatching {
                val path = if (category.isBlank() || category == "all") {
                    "/api/config"
                } else {
                    "/api/config?category=${android.net.Uri.encode(category)}"
                }
                val (status, body) = request(path)
                if (status !in 200..299) error(readError(body, "配置中心没有读到"))
                val root = parseJsonObject(body) ?: error("配置中心返回为空")
                val items = root.arr("items").orEmpty().mapNotNull { el ->
                    parseConfigCenterItem(el as? JsonObject)
                }
                val categories = root.arr("categories").orEmpty().mapNotNull { el ->
                    val row = el as? JsonObject ?: return@mapNotNull null
                    val id = row.str("id").trim()
                    if (id.isEmpty()) return@mapNotNull null
                    ConfigCategoryItem(
                        id = id,
                        label = row.str("label").ifBlank { id },
                        description = row.str("description"),
                    )
                }
                val summary = root.obj("summary")
                val policyObj = root.obj("security_policy")
                ConfigCenterData(
                    items = items,
                    categories = categories,
                    configuredCount = summary?.int("configured_count", 0) ?: 0,
                    injectedCount = summary?.int("injected_count", 0) ?: 0,
                    restartPendingCount = summary?.int("restart_pending_count", 0) ?: 0,
                    providersCount = root.int("providers_count", 0),
                    modelsCount = root.int("models_count", 0),
                    defaultModel = root.str("default_model"),
                    securityPolicy = parseConfigSecurityPolicy(policyObj),
                )
            }
        }

    suspend fun upsertConfigItem(
        key: String,
        value: String,
        category: String,
        description: String,
        isSecret: Boolean,
        injectEnv: Boolean,
        enabled: Boolean,
        preserveSecretIfEmpty: Boolean = true,
    ): Result<ConfigCenterItem> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/config",
                "PUT",
                buildJsonObject {
                    put("key", key.trim())
                    put("value", value)
                    put("category", category)
                    put("description", description.trim())
                    put("is_secret", isSecret)
                    put("inject_env", injectEnv)
                    put("enabled", enabled)
                    put("preserve_secret_if_empty", preserveSecretIfEmpty)
                },
            )
            if (status !in 200..299) error(readError(body, "配置项没有保存成功"))
            val itemObj = parseJsonObject(body)?.obj("item")
            parseConfigCenterItem(itemObj) ?: error("配置项返回格式异常")
        }
    }

    suspend fun importConfigDotenv(
        dotenv: String,
        overwrite: Boolean = true,
    ): Result<Int> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/config/batch",
                "POST",
                buildJsonObject {
                    put("dotenv", dotenv)
                    put("overwrite", overwrite)
                },
            )
            if (status !in 200..299) error(readError(body, "导入环境变量失败"))
            val root = parseJsonObject(body)
            root?.obj("dotenv")?.int("imported", root.int("updated_count", 0)) ?: 0
        }
    }

    suspend fun deleteConfigItem(key: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/config/${android.net.Uri.encode(key)}",
                "DELETE",
            )
            if (status !in 200..299 && status != 404) error(readError(body, "配置项没有删除成功"))
        }
    }

    suspend fun exportConfigEnv(includeSecrets: Boolean = false): Result<String> =
        withContext(Dispatchers.IO) {
            runCatching {
                val path = if (includeSecrets) "/api/config/export?include_secrets=true" else "/api/config/export"
                val (status, body) = request(path)
                if (status !in 200..299) error(readError(body, "导出配置失败"))
                parseJsonObject(body)?.str("dotenv").orEmpty()
            }
        }

    suspend fun getSecurityPolicySnapshot(): Result<SecurityPolicySnapshot> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/security/policy", "GET", null)
            if (status !in 200..299) error(readError(body, "读取安全策略失败"))
            parseSecurityPolicySnapshotJson(body) ?: error("安全策略返回格式异常")
        }
    }

    suspend fun reloadSecurityPolicy(): Result<SecurityPolicySnapshot> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request("/api/security/policy/reload", "POST", null)
            if (status !in 200..299) error(readError(body, "重载项目策略失败"))
            parseSecurityPolicySnapshotJson(body) ?: error("安全策略返回格式异常")
        }
    }

    suspend fun updateSecurityPolicy(
        mode: String? = null,
        allowInteractiveApprovals: Boolean? = null,
        enableOsSandbox: Boolean? = null,
        allowApprovalKeys: List<String>? = null,
        denyRules: List<String>? = null,
    ): Result<ConfigSecurityPolicy> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = request(
                "/api/security/policy",
                "PUT",
                buildJsonObject {
                    if (mode != null) put("mode", mode)
                    if (allowInteractiveApprovals != null) {
                        put("allow_interactive_approvals", allowInteractiveApprovals)
                    }
                    if (enableOsSandbox != null) {
                        put("enable_os_sandbox", enableOsSandbox)
                    }
                    if (allowApprovalKeys != null) {
                        put(
                            "allow_approval_keys",
                            JsonArray(allowApprovalKeys.map { JsonPrimitive(it) }),
                        )
                    }
                    if (denyRules != null) {
                        put(
                            "deny_rules",
                            JsonArray(denyRules.map { JsonPrimitive(it) }),
                        )
                    }
                },
            )
            if (status !in 200..299) error(readError(body, "安全策略没有保存成功"))
            val policyObj = parseJsonObject(body)?.obj("policy")
            parseConfigSecurityPolicy(
                policyObj,
                fallbackMode = mode ?: "workspace_write",
                fallbackInteractive = allowInteractiveApprovals ?: true,
                fallbackSandbox = enableOsSandbox ?: true,
            )
        }
    }

    private fun parseConfigCenterItem(row: JsonObject?): ConfigCenterItem? {
        if (row == null) return null
        val key = row.str("key").trim()
        if (key.isEmpty()) return null
        return ConfigCenterItem(
            key = key,
            category = row.str("category", "custom"),
            label = row.str("label").ifBlank { key },
            description = row.str("description"),
            value = row.str("value"),
            hasValue = row.bool("has_value", false),
            defaultValue = row.str("default_value"),
            isSecret = row.bool("is_secret", false),
            isBuiltin = row.bool("is_builtin", false),
            injectEnv = row.bool("inject_env", true),
            enabled = row.bool("enabled", true),
            effect = row.str("effect", "immediate"),
            source = row.str("source", "unset"),
            activeInEnv = row.bool("active_in_env", false),
            restartPending = row.bool("restart_pending", false),
            updatedAt = row.str("updated_at"),
        )
    }

    private const val CHAT_UPLOAD_DIR = "projects/astmora"
    private const val IMAGE_BYTES = 8L * 1024 * 1024
    private const val SERVER_FILE_BYTES = 20L * 1024 * 1024
    private val octetType = "application/octet-stream".toMediaType()
}

internal fun parseAgentSummaryJson(body: String): AgentSummary? =
    parseJsonObject(body)?.let(WorkbenchApi::asAgent)

private fun displayToolName(raw: String): String {
    val trimmed = raw.trim().ifBlank { "tool" }
    return if (trimmed.startsWith("mcp__astmora-core__")) {
        trimmed.removePrefix("mcp__astmora-core__").ifBlank { trimmed }
    } else {
        trimmed
    }
}

private fun compactToolArgSummary(args: JsonElement?): String {
    if (args == null || args is JsonNull) return ""
    if (args is JsonObject) {
        val keys = listOf("command", "path", "file_path", "pattern", "action", "goal", "query", "url")
        for (key in keys) {
            val prim = args[key] as? JsonPrimitive ?: continue
            if (prim.isString) {
                val compact = prim.content.replace(Regex("\\s+"), " ").trim()
                if (compact.isNotEmpty()) return compact.take(120)
            }
        }
        if (args.isEmpty()) return ""
    }
    if (args is JsonArray && args.isEmpty()) return ""
    val raw = args.toString()
    if (raw.isBlank() || raw == "{}" || raw == "[]") return ""
    return raw.take(120)
}

private fun parseToolOkFromContent(content: String, explicitOk: Boolean?): Boolean? {
    if (explicitOk != null) return explicitOk
    val trimmed = content.trim()
    if (trimmed.startsWith("{")) {
        parseJsonObject(trimmed)?.boolOrNull("ok")?.let { return it }
    }
    return true
}

internal fun countHistoryRowsJson(body: String): Int {
    val rows = parseJsonObject(body)?.arr("history") ?: parseJsonArray(body)
    return rows?.size ?: 0
}

internal fun parseHistoryMessagesJson(body: String): List<ChatMessage> {
    val rows = parseJsonObject(body)?.arr("history")
        ?: parseJsonArray(body)
        ?: JsonArray(emptyList())
    val indexedRows = rows.mapIndexedNotNull { idx, element ->
        val row = element as? JsonObject ?: return@mapIndexedNotNull null
        Triple(row.long("seq", -1L), idx, row)
    }
    val hasSeq = indexedRows.any { it.first > 0L }
    val ordered = if (hasSeq) {
        indexedRows.sortedWith(compareBy<Triple<Long, Int, JsonObject>>({ it.first }, { it.second }))
    } else {
        indexedRows
    }
    val callArgsById = mutableMapOf<String, JsonElement>()
    for ((_, _, row) in ordered) {
        val toolCalls = row.arr("tool_calls") ?: continue
        for (tc in toolCalls) {
            val callObj = tc as? JsonObject ?: continue
            val cid = callObj.str("id").trim()
            val args = callObj["arguments"] ?: continue
            if (cid.isNotEmpty() && args !is JsonNull) {
                callArgsById[cid] = args
            }
        }
    }
    val out = ArrayList<ChatMessage>(ordered.size)
    for ((seq, idx, row) in ordered) {
        val rawKind = row.str("kind").ifBlank { row.str("role") }.ifBlank { "assistant" }
        val kind = when (rawKind) {
            "tool", "tool_result" -> "tool"
            else -> rawKind
        }
        if (kind == "system") continue
        val id = row.str("id").ifBlank { if (seq > 0L) seq.toString() else "msg-$idx" }
        val content = row.str("text").ifBlank { row.str("content") }
        val at = row.str("at").ifBlank { row.str("created_at") }
        val stop = row.str("stop")
        val deviceName = row.str("device_name")
        val deviceKind = row.str("device_kind")
        when (kind) {
            "assistant" -> {
                if (content.isBlank() && stop.isBlank()) continue
                out += ChatMessage(
                    id = id,
                    mine = false,
                    text = content,
                    at = at,
                    kind = "assistant",
                    detail = row.str("detail").ifBlank { row.str("thinking") },
                    stop = stop,
                    ok = row.boolOrNull("ok"),
                    deviceName = deviceName,
                    deviceKind = deviceKind,
                )
            }
            "tool" -> {
                val explicitDetail = row.str("detail").trim()
                val ok = parseToolOkFromContent(content, row.boolOrNull("ok"))
                if (explicitDetail.isNotEmpty()) {
                    out += ChatMessage(
                        id = id,
                        mine = false,
                        text = content,
                        at = at,
                        kind = "tool",
                        detail = explicitDetail,
                        stop = stop,
                        ok = ok,
                        deviceName = deviceName,
                        deviceKind = deviceKind,
                    )
                } else {
                    val toolLabel = displayToolName(row.str("tool_name"))
                    val toolPath = row.str("tool_path").trim()
                    val callId = row.str("tool_call_id").trim()
                    val args = if (callId.isNotEmpty()) callArgsById[callId] else null
                    val argSummary = compactToolArgSummary(args)
                    val summary = toolPath.ifBlank { argSummary }
                    val detail = if (summary.isNotEmpty()) "$toolLabel · $summary" else toolLabel
                    val hasArgs = args != null &&
                        args !is JsonNull &&
                        (args !is JsonObject || args.isNotEmpty()) &&
                        (args !is JsonArray || args.isNotEmpty())
                    val receiptText = if (hasArgs) {
                        val argsStr = args.toString()
                        if (content.isNotBlank()) "$toolLabel\n$argsStr\n$content" else "$toolLabel\n$argsStr"
                    } else {
                        content
                    }
                    out += ChatMessage(
                        id = id,
                        mine = false,
                        text = receiptText,
                        at = at,
                        kind = "tool",
                        detail = detail,
                        stop = stop,
                        ok = ok,
                        deviceName = deviceName,
                        deviceKind = deviceKind,
                    )
                }
            }
            else -> {
                out += ChatMessage(
                    id = id,
                    mine = kind == "user",
                    text = content,
                    at = at,
                    kind = kind,
                    detail = row.str("detail"),
                    stop = stop,
                    ok = row.boolOrNull("ok"),
                    deviceName = deviceName,
                    deviceKind = deviceKind,
                )
            }
        }
    }
    return out
}

internal fun parseChatSseEvent(row: JsonObject): ChatStreamEvent? {
    val legacyEvent = row.str("event").trim()
    if (legacyEvent.isNotEmpty()) {
        val calls = row.arr("calls") ?: JsonArray(emptyList())
        return ChatStreamEvent(
            event = legacyEvent,
            content = row.str("content"),
            text = row.str("text"),
            message = row.str("message"),
            detail = row.str("detail"),
            name = row.str("name"),
            output = row.str("output"),
            callId = row.str("call_id"),
            ok = row.bool("ok", true),
            usage = row.obj("usage")?.let { parseTurnTokenUsage(it) },
            calls = calls.mapNotNull { element ->
                val callObj = element as? JsonObject ?: return@mapNotNull null
                ChatStreamToolCall(
                    callId = callObj.str("call_id"),
                    name = callObj.str("name"),
                    detail = callObj.str("detail"),
                    arguments = callObj["arguments"].asStringOrEmpty(),
                )
            },
        )
    }
    return when (row.str("type").trim()) {
        "usage" -> ChatStreamEvent(
            event = "usage",
            usage = row.obj("usage")?.let { parseTurnTokenUsage(it) },
        )
        "turn_start" -> ChatStreamEvent(
            event = "started",
            content = row.str("session_id"),
        )
        "thinking_delta" -> ChatStreamEvent(
            event = "thinking",
            text = row.str("delta"),
        )
        "content_delta" -> ChatStreamEvent(
            event = "answer_delta",
            text = row.str("delta"),
        )
        "tool_start" -> {
            val callId = row.str("call_id")
            val name = row.str("name")
            val args = row["arguments"].asStringOrEmpty()
            ChatStreamEvent(
                event = "tools_started",
                calls = listOf(
                    ChatStreamToolCall(
                        callId = callId,
                        name = name,
                        detail = row.str("detail").ifBlank { name },
                        arguments = args,
                    ),
                ),
            )
        }
        "tool_result" -> ChatStreamEvent(
            event = "tool_finished",
            callId = row.str("call_id"),
            name = row.str("name"),
            detail = row.str("detail").ifBlank { row.str("name") },
            output = row.str("output"),
            ok = row.bool("ok", true),
        )
        "done", "turn_done" -> ChatStreamEvent(
            event = "finished",
            content = row.str("content").ifBlank { row.str("reply") },
            detail = row.long("assistant_seq").takeIf { it > 0L }?.toString() ?: "",
        )
        "browser_open" -> ChatStreamEvent(
            event = "browser_open",
            content = row.str("url").ifBlank { row.str("display_url") },
            detail = row.str("title"),
        )
        "error" -> ChatStreamEvent(
            event = "error",
            message = row.str("message").ifBlank { row.str("error") },
        )
        else -> null
    }
}

internal fun parseTurnTokenUsage(row: JsonObject): TurnTokenUsage? {
    val prompt = row.long("prompt_tokens")
    val completion = row.long("completion_tokens")
    val total = row.long("total_tokens")
    if (prompt <= 0L && completion <= 0L && total <= 0L) return null
    return TurnTokenUsage(
        promptTokens = prompt,
        completionTokens = completion,
        totalTokens = total,
        cachedTokens = row.long("cached_tokens"),
        reasoningTokens = row.long("reasoning_tokens"),
    )
}

fun findOpenWindowByTitle(body: String, title: String): String {
    val root = parseJsonObject(body) ?: return ""
    val singleSession = root.obj("session")
    if (singleSession != null &&
        singleSession.str("title").trim().ifBlank { singleSession.str("goal").trim() } == title &&
        !singleSession.str("status").equals("closed", ignoreCase = true)
    ) {
        val id = singleSession.str("id").trim()
        if (id.isNotEmpty()) return id
    }
    val summary = WorkbenchApi.asAgent(root)
    var matched = ""
    for (winId in summary.windows) {
        if (summary.windowTitles[winId] == title) {
            matched = winId
        }
    }
    return matched
}

internal fun parseWorkClients(body: String): List<WorkClient> {
    val rows = parseJsonObject(body)?.arr("clients") ?: return emptyList()
    return rows.mapNotNull { element ->
        val row = element as? JsonObject ?: return@mapNotNull null
        val id = row.str("id").trim()
        if (id.isEmpty()) return@mapNotNull null
        val acpList = row.arr("acp_agents").orEmpty().mapNotNull { el ->
            val obj = el as? JsonObject ?: return@mapNotNull null
            val aid = obj.str("id").trim()
            if (aid.isEmpty()) return@mapNotNull null
            AcpAgentOption(
                id = aid,
                name = obj.str("name").trim().ifBlank { aid },
                available = obj.bool("available"),
            )
        }
        WorkClient(
            id = id,
            role = row.str("role"),
            name = row.str("name"),
            online = row.bool("online"),
            os = row.str("os").trim(),
            isLocal = row.bool("is_local"),
            acpAgents = acpList,
            address = row.str("address").trim(),
            meshNodeId = row.str("mesh_node_id").trim(),
        )
    }
}

internal fun isSelectableWorkClient(item: WorkClient): Boolean =
    !item.isLocal && (
        item.role == "hands" ||
            item.role == "acp" ||
            item.acpAgents.any { it.available }
        )

internal fun isRemoteAcpDeviceId(id: String): Boolean {
    val trimmed = id.trim()
    return trimmed.isNotEmpty() && !trimmed.equals("local", ignoreCase = true) && !trimmed.equals("server", ignoreCase = true)
}

internal fun resolveEffectiveAcpDevice(rawWindowAcpDevice: String, agentDeviceId: String): String {
    val trimmedWindow = rawWindowAcpDevice.trim()
    return when {
        trimmedWindow.equals("local", ignoreCase = true) || trimmedWindow.equals("server", ignoreCase = true) -> "local"
        trimmedWindow.isNotEmpty() -> trimmedWindow
        else -> agentDeviceId.trim().takeIf { isRemoteAcpDeviceId(it) }.orEmpty()
    }
}

internal fun resolveEffectiveBrainHost(acpDevice: String): String =
    acpDevice.trim().takeIf { isRemoteAcpDeviceId(it) }.orEmpty()

internal fun resolveEffectiveHandsHost(agentDeviceId: String): String =
    agentDeviceId.trim().takeIf { isRemoteAcpDeviceId(it) }.orEmpty()

internal fun isBrainHandsSplit(acpDevice: String, agentDeviceId: String): Boolean =
    resolveEffectiveBrainHost(acpDevice) != resolveEffectiveHandsHost(agentDeviceId)

internal fun formatBrainHandsSplitTag(acpDevice: String, agentDeviceId: String, clients: List<WorkClient>): String {
    val brain = resolveEffectiveBrainHost(acpDevice)
    val hands = resolveEffectiveHandsHost(agentDeviceId)
    return when {
        brain != hands -> "${workDeviceLabel(brain, clients)} → ${workDeviceLabel(hands, clients)}"
        brain.isNotEmpty() -> workDeviceLabel(brain, clients)
        else -> ""
    }
}

internal fun isRemoteAcpPeer(item: WorkClient, localDeviceId: String = ""): Boolean {
    if (item.isLocal) return false
    if (localDeviceId.isNotBlank() && item.id == localDeviceId) return false
    return item.online && item.acpAgents.any { it.available }
}

private fun normalizePeerWorkDeviceName(raw: String): String {
    var s = sanitizeHostDisplayName(raw)
    while (s.endsWith("桌面端")) {
        s = s.removeSuffix("桌面端").trim()
    }
    return s.lowercase()
}

internal fun dedupePeerWorkClients(
    items: List<WorkClient>,
    pinnedIds: Set<String> = emptySet(),
): List<WorkClient> {
    class Bucket(
        var winner: WorkClient,
        val meshIds: MutableSet<String> = LinkedHashSet(),
        val normNames: MutableSet<String> = LinkedHashSet(),
        var os: String = "",
    )

    fun isBetter(candidate: WorkClient, current: WorkClient): Boolean {
        val cPinned = if (candidate.id in pinnedIds) 1 else 0
        val wPinned = if (current.id in pinnedIds) 1 else 0
        if (cPinned != wPinned) return cPinned > wPinned
        if (candidate.online != current.online) return candidate.online
        val cAcp = candidate.acpAgents.count { it.available }
        val wAcp = current.acpAgents.count { it.available }
        if (cAcp != wAcp) return cAcp > wAcp
        val cNative = if (!candidate.id.startsWith("mesh:")) 1 else 0
        val wNative = if (!current.id.startsWith("mesh:")) 1 else 0
        return cNative > wNative
    }

    val buckets = ArrayList<Bucket>()
    for (item in items) {
        val strippedId = if (item.id.startsWith("mesh:")) item.id.removePrefix("mesh:") else ""
        val meshId = item.meshNodeId.ifBlank {
            strippedId.ifBlank { if (!item.id.contains('-') && item.id.length >= 32) item.id else "" }
        }.trim()
        val normName = normalizePeerWorkDeviceName(item.name)
        val os = item.os.trim().lowercase()

        val existing = buckets.firstOrNull { b ->
            (meshId.isNotEmpty() && meshId in b.meshIds) ||
                (normName.isNotEmpty() && normName in b.normNames && (os.isEmpty() || b.os.isEmpty() || os == b.os))
        }
        if (existing != null) {
            if (meshId.isNotEmpty()) existing.meshIds.add(meshId)
            if (normName.isNotEmpty()) existing.normNames.add(normName)
            if (existing.os.isEmpty() && os.isNotEmpty()) existing.os = os
            if (isBetter(item, existing.winner)) {
                existing.winner = item
            }
        } else {
            val b = Bucket(winner = item, os = os)
            if (meshId.isNotEmpty()) b.meshIds.add(meshId)
            if (normName.isNotEmpty()) b.normNames.add(normName)
            buckets.add(b)
        }
    }
    return buckets.map { it.winner }
}

internal fun workDeviceLabel(id: String, clients: List<WorkClient>): String {
    if (id.isBlank() || id == "server" || id == "local") return "本机"
    val found = clients.firstOrNull { it.id == id }
    val name = found?.name?.takeIf { it.isNotBlank() } ?: id
    return if (found == null || found.online) name else "$name（离线）"
}

internal fun workDeviceOptions(id: String, clients: List<WorkClient>): List<Pair<String, String>> {
    val options = mutableListOf("local" to "本机")
    val filtered = dedupePeerWorkClients(
        clients.filter { item -> isSelectableWorkClient(item) && (item.online || item.id == id) },
        pinnedIds = setOfNotNull(id.takeIf { it.isNotBlank() }),
    )
    for (item in filtered) {
        options.add(item.id to workDeviceLabel(item.id, clients))
    }
    if (id.isNotBlank() && id != "server" && id != "local" && options.none { it.first == id }) {
        options.add(id to id)
    }
    return options
}

internal fun asWorkbenchRunFrame(text: String): WorkbenchRunFrame? {
    val payload = parseJsonObject(text)
        ?.obj("message")
        ?.takeIf { it.str("type") == "agent_stream" }
        ?.obj("payload")
        ?: return null

    val agentId = payload.str("agentId")
    val session = payload.str("session")
    val rawEvent = payload.obj("event") ?: return null
    if (agentId.isBlank() || session.isBlank()) return null
    val event = sharedRunEvent(rawEvent) ?: return null
    return WorkbenchRunFrame(
        agentId = agentId,
        session = session,
        seq = payload.long("seq"),
        part = payload.int("part"),
        replay = payload.bool("replay"),
        event = event,
    )
}

private fun sharedRunEvent(raw: JsonObject): ChatStreamEvent? = when (raw.str("type")) {
    "turn_started" -> ChatStreamEvent(
        event = "started",
        content = raw.str("session"),
    )
    "answer_delta" -> ChatStreamEvent(
        event = "answer_delta",
        text = raw.str("text"),
    )
    "turn_completed" -> ChatStreamEvent(
        event = "finished",
        content = raw.str("content"),
        detail = raw.str("assistantEntryId"),
    )
    "turn_canceled" -> ChatStreamEvent(event = "stopped")
    "turn_failed" -> ChatStreamEvent(
        event = "error",
        message = raw.str("error"),
    )
    "timeline" -> timelineRunEvent(raw.obj("item"))
    else -> null
}

private fun timelineRunEvent(item: JsonObject?): ChatStreamEvent? {
    if (item == null) return null
    return when (item.str("type")) {
        "reasoning" -> ChatStreamEvent(
            event = "thinking",
            text = item.str("text"),
        )
        "tool_call" -> if (item.str("status") == "running") {
            ChatStreamEvent(
                event = "tools_started",
                calls = listOf(
                    ChatStreamToolCall(
                        callId = item.str("callId"),
                        name = item.str("name"),
                        detail = item.str("detail"),
                        arguments = item["arguments"].asStringOrEmpty(),
                    ),
                ),
            )
        } else {
            ChatStreamEvent(
                event = "tool_finished",
                callId = item.str("callId"),
                name = item.str("name"),
                detail = item.str("detail"),
                output = item.str("output"),
                ok = item.str("status") != "failed",
            )
        }
        else -> null
    }
}

internal fun foldSharedRun(current: RemoteChatRun?, frame: WorkbenchRunFrame): RemoteChatRun {
    val stamp = frame.seq * 1_000 + frame.part
    if (current?.seen?.contains(stamp) == true) return current
    val run = if (frame.event.event == "started" || current == null) {
        RemoteChatRun(seen = current?.seen.orEmpty())
    } else {
        current
    }
    val steps = when (frame.event.event) {
        "started" -> listOf(TraceStep("live-think", "正在思考", "", ""))
        "thinking" -> appendLiveTraceTextStep(
            steps = run.steps,
            runningTitle = "正在思考",
            frozenTitle = "思考已完成",
            text = frame.event.text,
        )
        "answer_delta" -> appendLiveTraceTextStep(
            steps = run.steps,
            runningTitle = "正在回复",
            frozenTitle = "回复片段",
            text = frame.event.text,
        )
        "tools_started" -> startLiveToolTraceSteps(
            steps = run.steps,
            calls = frame.event.calls,
        )
        "tool_finished" -> finishLiveToolTraceStep(
            steps = run.steps,
            callId = frame.event.callId,
            name = frame.event.name,
            detail = frame.event.detail,
            output = frame.event.output,
            ok = frame.event.ok,
        )
        "error" -> run.steps + TraceStep(
            id = "shared-error-${run.steps.size}",
            title = "出错",
            summary = frame.event.message.take(80),
            body = frame.event.message,
            failed = true,
        )
        else -> run.steps
    }
    if (frame.event.event == "usage" && frame.event.usage != null) {
        return run.copy(
            sending = true,
            seen = (run.seen + stamp).takeLast(600),
            usage = frame.event.usage,
        )
    }
    val done = frame.event.event in setOf("finished", "stopped", "error")
    return run.copy(
        sending = !done,
        seen = (run.seen + stamp).takeLast(600),
        steps = steps,
        liveAnswer = liveReplyText(steps),
        assistantEntryId = if (frame.event.event == "finished") frame.event.detail else run.assistantEntryId,
    )
}

internal data class RemoteRunResolution(
    val remoteRun: RemoteChatRun?,
    val completedSteps: List<TraceStep>?,
    val reloadJournal: Boolean,
    val statusUpdate: String?,
    val liveError: String?,
)

internal fun resolveRemoteRunFrame(
    current: RemoteChatRun?,
    frame: WorkbenchRunFrame,
    journalEntryIds: Set<String>,
): RemoteRunResolution {
    val next = foldSharedRun(current, frame)
    return when (frame.event.event) {
        "started" -> RemoteRunResolution(
            remoteRun = next,
            completedSteps = null,
            reloadJournal = !frame.replay,
            statusUpdate = if (frame.replay) null else "running",
            liveError = null,
        )
        "finished" -> {
            val assistantId = frame.event.detail
            val alreadyInJournal = assistantId.isBlank() || assistantId in journalEntryIds
            RemoteRunResolution(
                remoteRun = if (alreadyInJournal) null else next,
                completedSteps = next.steps,
                reloadJournal = !alreadyInJournal || !frame.replay,
                statusUpdate = if (frame.replay) null else "stopped",
                liveError = null,
            )
        }
        "stopped" -> RemoteRunResolution(
            remoteRun = null,
            completedSteps = next.steps,
            reloadJournal = !frame.replay,
            statusUpdate = if (frame.replay) null else "stopped",
            liveError = null,
        )
        "error" -> RemoteRunResolution(
            remoteRun = null,
            completedSteps = next.steps,
            reloadJournal = !frame.replay,
            statusUpdate = if (frame.replay) null else "stopped",
            liveError = if (frame.replay) null else frame.event.message.ifBlank { "没有写完" },
        )
        else -> RemoteRunResolution(
            remoteRun = next,
            completedSteps = null,
            reloadJournal = false,
            statusUpdate = null,
            liveError = null,
        )
    }
}

internal class RunEventWatch internal constructor(
    private val client: OkHttpClient,
    private val urlsProvider: () -> List<String>,
    private val hello: String,
    private val replay: String,
    private val onFrame: (WorkbenchRunFrame) -> Unit,
    private val onChoice: () -> Unit = {},
    private val onApproval: () -> Unit = {},
    private val onBoard: () -> Unit = {},
    private val onBrowserOpen: (BrowserOpenEvent) -> Unit = {},
    private val onServiceNotices: (Int) -> Unit = {},
    private val onDecisionSignal: (DecisionWsSignal) -> Unit = {},
    private val onConnected: (String) -> Unit = {},
    private val onFailed: (String) -> Unit = {},
) {
    private val handler = Handler(Looper.getMainLooper())
    private var active = false
    private var socket: WebSocket? = null
    private var candidateIndex = 0
    private var failedInRound = 0

    fun start() {
        if (active) return
        active = true
        candidateIndex = 0
        failedInRound = 0
        handler.post { connect() }
    }

    fun cancel() {
        active = false
        handler.removeCallbacksAndMessages(null)
        socket?.close(1000, "watch-closed")
        socket = null
    }

    private fun connect() {
        if (!active) return
        val urls = urlsProvider().ifEmpty {
            listOf(websocketUrlForBase(BuildConfig.ASTMORA_API_BASE))
        }
        if (failedInRound == 0) {
            candidateIndex = 0
        } else {
            candidateIndex %= urls.size
        }
        val attemptUrl = urls[candidateIndex]
        val attemptClient = if (urls.size > 1) {
            client.newBuilder().connectTimeout(4, TimeUnit.SECONDS).build()
        } else {
            client
        }
        socket = attemptClient.newWebSocket(
            Request.Builder().url(attemptUrl).build(),
            object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    handler.post {
                        if (!active || socket !== webSocket) return@post
                        failedInRound = 0
                        candidateIndex = 0
                        onConnected(attemptUrl)
                        onApproval()
                        onBoard()
                    }
                    webSocket.send(hello)
                    if (replay.isNotBlank()) {
                        webSocket.send(replay)
                    }
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    val obj = parseJsonObject(text)
                    val msgType = obj?.str("type")
                    if (msgType == "choice") {
                        val chObj = obj.obj("choice")
                        val choiceId = obj.str("id").ifBlank { chObj?.str("id").orEmpty() }
                        val created = obj.str("event") == "created"
                        val shouldPopup = if (created) {
                            obj.obj("routing")?.bool("should_popup", true) ?: true
                        } else {
                            false
                        }
                        handler.post {
                            if (active) {
                                onChoice()
                                if (choiceId.isNotBlank()) {
                                    onDecisionSignal(
                                        DecisionWsSignal(
                                            kind = "choice",
                                            id = choiceId,
                                            created = created,
                                            shouldPopup = shouldPopup,
                                        ),
                                    )
                                }
                            }
                        }
                        return
                    }
                    if (msgType == "approval") {
                        val evObj = obj.obj("event")
                        val approvalId = evObj?.str("approval_id").orEmpty()
                        val created = evObj?.str("type") != "approval_resolved"
                        val shouldPopup = if (created) {
                            obj.obj("routing")?.bool("should_popup", true) ?: true
                        } else {
                            false
                        }
                        handler.post {
                            if (active) {
                                onApproval()
                                onBoard()
                                if (approvalId.isNotBlank()) {
                                    onDecisionSignal(
                                        DecisionWsSignal(
                                            kind = "approval",
                                            id = approvalId,
                                            created = created,
                                            shouldPopup = shouldPopup,
                                        ),
                                    )
                                }
                            }
                        }
                        return
                    }
                    if (msgType == "board") {
                        handler.post { if (active) onBoard() }
                        return
                    }
                    if (msgType == "browser") {
                        val url = obj.str("url").ifBlank { obj.str("display_url") }
                        if (url.isNotBlank() || obj.str("action") == "open") {
                            val ev = BrowserOpenEvent(
                                url = url,
                                displayUrl = obj.str("display_url").ifBlank { url },
                                title = obj.str("title"),
                                agentId = obj.str("agent_id"),
                                sessionId = obj.str("session_id"),
                            )
                            handler.post { if (active) onBrowserOpen(ev) }
                        }
                        return
                    }
                    if (msgType == "service_notices") {
                        val unread = obj.int("unread_count", -1)
                        handler.post { if (active) onServiceNotices(unread) }
                        return
                    }
                    if (msgType == "group") {
                        val ev = obj.str("event").ifBlank { "updated" }
                        val gid = obj.str("group_id")
                        val seq = (obj["seq"] as? JsonPrimitive)?.longOrNull
                        val nid = obj.str("node_id")
                        val aid = obj.str("agent_id")
                        val aname = obj.str("agent_name")
                        val typing = (obj["typing"] as? JsonPrimitive)?.booleanOrNull
                        val err = obj.str("error")
                        val searchCount = (obj["search_count"] as? JsonPrimitive)?.longOrNull?.toInt()
                        val toolCount = (obj["tool_count"] as? JsonPrimitive)?.longOrNull?.toInt()
                        val activeTool = obj.str("active_tool")
                        val toolPreview = obj.str("tool_preview")
                        val startedAt = obj.str("started_at")
                        handler.post {
                            if (active) {
                                GroupWsBus.emit(
                                    GroupWsSignalData(
                                        event = ev,
                                        groupId = gid,
                                        seq = seq,
                                        nodeId = nid,
                                        agentId = aid,
                                        agentName = aname,
                                        typing = typing,
                                        error = err,
                                        searchCount = searchCount,
                                        toolCount = toolCount,
                                        activeTool = activeTool,
                                        toolPreview = toolPreview,
                                        startedAt = startedAt,
                                    ),
                                )
                            }
                        }
                        return
                    }
                    val frame = asWorkbenchRunFrame(text) ?: return
                    handler.post { if (active) onFrame(frame) }
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    handler.post {
                        if (!active || socket !== webSocket) return@post
                        socket = null
                        onFailed(attemptUrl)
                        val latestUrls = urlsProvider().ifEmpty { urls }
                        failedInRound += 1
                        candidateIndex = (candidateIndex + 1) % latestUrls.size
                        val fastFailover = latestUrls.size > 1 && failedInRound < latestUrls.size
                        if (failedInRound >= latestUrls.size) failedInRound = 0
                        scheduleReconnect(if (fastFailover) 400L else 1_500L)
                    }
                }

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                    handler.post {
                        if (!active || socket !== webSocket) return@post
                        socket = null
                        failedInRound = 0
                        scheduleReconnect(1_500L)
                    }
                }
            },
        )
    }

    private fun scheduleReconnect(delayMs: Long) {
        if (!active) return
        handler.removeCallbacksAndMessages(null)
        handler.postDelayed({ connect() }, delayMs)
    }
}

internal fun parseWorkspaceFileListingJson(raw: String, fallbackPath: String = ""): WorkspaceFileListing {
    val root = parseJsonObject(raw) ?: return WorkspaceFileListing(fallbackPath, "", emptyList(), 0)
    val items = root.arr("items").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val name = row.str("name")
        val path = row.str("path")
        val kind = row.str("kind")
        if (name.isBlank() || path.isBlank() || (kind != "file" && kind != "directory")) return@mapNotNull null
        WorkspaceFileEntry(
            name = name,
            path = path,
            kind = kind,
            size = row.long("size"),
            modifiedAt = row.str("modified_at"),
            revision = row.str("revision"),
        )
    }
    return WorkspaceFileListing(
        path = root.str("path", fallbackPath),
        rootPath = root.str("root_path"),
        items = items,
        total = root.int("total", items.size),
    )
}

data class ChoiceOptionItem(
    val id: String,
    val label: String,
    val desc: String = "",
    val recommended: Boolean = false,
)

data class ChoiceCardItem(
    val id: String,
    val agentId: String,
    val sessionId: String,
    val title: String,
    val prompt: String = "",
    val mode: String = "single",
    val options: List<ChoiceOptionItem> = emptyList(),
    val allowCustom: Boolean = true,
    val agentName: String = "",
    val status: String = "pending",
    val createdAt: String = "",
)

internal fun parseChoiceCardsJson(raw: String): List<ChoiceCardItem> {
    val root = parseJsonObject(raw) ?: return emptyList()
    return root.arr("items").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val id = row.str("id")
        val title = row.str("title")
        if (id.isBlank() || title.isBlank()) return@mapNotNull null
        val options = row.arr("options").orEmpty().mapIndexedNotNull { idx, item ->
            val opt = item as? JsonObject ?: return@mapIndexedNotNull null
            val label = opt.str("label")
            if (label.isBlank()) return@mapIndexedNotNull null
            ChoiceOptionItem(
                id = opt.str("id", "opt-${idx + 1}"),
                label = label,
                desc = opt.str("desc"),
                recommended = opt.bool("recommended", false),
            )
        }
        if (options.isEmpty()) return@mapNotNull null
        ChoiceCardItem(
            id = id,
            agentId = row.str("agent_id"),
            sessionId = row.str("session_id"),
            title = title,
            prompt = row.str("prompt"),
            mode = row.str("mode", "single"),
            options = options,
            allowCustom = row.bool("allow_custom", true),
            agentName = row.str("agent_name"),
            status = row.str("status", "pending").ifBlank { "pending" },
            createdAt = row.str("created_at"),
        )
    }
}

private fun JsonObject.strList(key: String): List<String> =
    arr(key).orEmpty().mapNotNull { el ->
        (el as? JsonPrimitive)?.contentOrNull?.trim()?.takeIf { it.isNotEmpty() }
    }

internal fun parseConfigSecurityPolicy(
    policyObj: JsonObject?,
    fallbackMode: String = "workspace_write",
    fallbackInteractive: Boolean = true,
    fallbackSandbox: Boolean = true,
): ConfigSecurityPolicy = ConfigSecurityPolicy(
    mode = policyObj?.str("mode", fallbackMode).orEmpty().ifBlank { fallbackMode },
    allowInteractiveApprovals = policyObj?.bool("allow_interactive_approvals", fallbackInteractive)
        ?: fallbackInteractive,
    enableOsSandbox = policyObj?.bool("enable_os_sandbox", fallbackSandbox) ?: fallbackSandbox,
    allowApprovalKeys = policyObj?.strList("allow_approval_keys").orEmpty(),
    denyRules = policyObj?.strList("deny_rules").orEmpty(),
)

internal fun parseSecurityApprovalsJson(raw: String): List<SecurityApprovalItem> {
    val root = parseJsonObject(raw) ?: return emptyList()
    return root.arr("items").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val id = row.str("id").trim()
        val toolName = row.str("tool_name").trim()
        if (id.isEmpty() || toolName.isEmpty()) return@mapNotNull null
        val detailsList = row.obj("details")?.entries?.mapNotNull { (k, v) ->
            if (v is JsonNull) return@mapNotNull null
            val text = when (v) {
                is JsonPrimitive -> v.contentOrNull.orEmpty()
                else -> v.toString()
            }.trim()
            if (text.isEmpty()) null else k to text
        }.orEmpty()
        SecurityApprovalItem(
            id = id,
            agentId = row.str("agent_id"),
            sessionId = row.str("session_id"),
            toolName = toolName,
            risk = row.str("risk", "medium").ifBlank { "medium" },
            reason = row.str("reason"),
            summary = row.str("summary"),
            approvalKey = row.str("approval_key"),
            createdAt = row.str("created_at"),
            title = row.str("title"),
            source = row.str("source"),
            category = row.str("category"),
            stageIndex = row.int("stage_index", 0),
            stageTotal = row.int("stage_total", 0),
            stageLabel = row.str("stage_label"),
            details = detailsList,
            allowedDecisions = row.strList("allowed_decisions"),
            downgradeLabel = row.str("downgrade_label"),
        )
    }
}

internal fun parseSecurityPolicySnapshotJson(raw: String): SecurityPolicySnapshot? {
    val root = parseJsonObject(raw) ?: return null
    val policyObj = root.obj("policy") ?: return null
    val sandboxObj = root.obj("sandbox")
    val abiVal = (sandboxObj?.get("abi_version") as? JsonPrimitive)?.intOrNull
    val hooks = root.arr("hooks").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val id = row.str("id").trim()
        val event = row.str("event").trim()
        if (id.isEmpty() || event.isEmpty()) return@mapNotNull null
        ProjectHookItem(
            id = id,
            event = event,
            tools = row.strList("tools"),
            pathGlobs = row.strList("path_globs"),
            command = row.str("command"),
            timeoutSecs = row.int("timeout_secs", 10),
            blocking = row.bool("blocking", false),
            description = row.str("description"),
        )
    }
    return SecurityPolicySnapshot(
        policy = parseConfigSecurityPolicy(policyObj),
        sandbox = SecuritySandboxStatus(
            backend = sandboxObj?.str("backend", "policy-only").orEmpty().ifBlank { "policy-only" },
            abiVersion = abiVal,
            enforced = sandboxObj?.bool("enforced", false) ?: false,
            note = sandboxObj?.str("note").orEmpty(),
        ),
        projectPolicyPath = root.str("project_policy_path"),
        loadedFiles = root.strList("loaded_files"),
        hooks = hooks,
        warnings = root.strList("warnings"),
    )
}

internal fun parseBoardSnapshotJson(raw: String): BoardSnapshotData? {
    val root = parseJsonObject(raw) ?: return null

    fun parseAttentionItem(obj: JsonObject?): AttentionItemData? {
        if (obj == null) return null
        val title = obj.str("title").trim()
        if (title.isEmpty()) return null
        return AttentionItemData(
            id = obj.str("id").ifBlank { title },
            title = title,
            detail = obj.str("detail"),
            dagId = obj.str("dag_id"),
            dagNodeId = obj.str("dag_node_id"),
            startedAt = obj.str("started_at"),
            switchedAt = obj.str("switched_at"),
        )
    }

    val windows = root.arr("windows").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val agentId = row.str("agent_id").trim()
        val sessionId = row.str("session_id").trim()
        if (agentId.isEmpty() || sessionId.isEmpty()) return@mapNotNull null
        WindowAttentionItem(
            agentId = agentId,
            agentName = row.str("agent_name").ifBlank { agentId },
            sessionId = sessionId,
            sessionKind = row.str("session_kind", "main").ifBlank { "main" },
            running = row.bool("running", false),
            goal = row.str("goal"),
            currentFocus = parseAttentionItem(row.obj("current_focus")),
            deferredStack = row.arr("deferred_stack").orEmpty().mapNotNull { item ->
                parseAttentionItem(item as? JsonObject)
            },
            updatedAt = row.str("updated_at"),
        )
    }

    fun parseDags(key: String): List<BoardDagItem> =
        root.arr(key).orEmpty().mapNotNull { el ->
            val row = el as? JsonObject ?: return@mapNotNull null
            val id = row.str("id").trim()
            val title = row.str("title").trim()
            if (id.isEmpty() || title.isEmpty()) return@mapNotNull null
            val nodes = row.arr("nodes").orEmpty().mapNotNull { nEl ->
                val n = nEl as? JsonObject ?: return@mapNotNull null
                val nid = n.str("id").trim()
                val nTitle = n.str("title").trim()
                if (nid.isEmpty() || nTitle.isEmpty()) return@mapNotNull null
                DagNodeItem(
                    dagId = n.str("dag_id").ifBlank { id },
                    id = nid,
                    title = nTitle,
                    detail = n.str("detail"),
                    dependsOn = n.strList("depends_on"),
                    status = n.str("status", "pending").ifBlank { "pending" },
                    windowAgentId = n.str("window_agent_id"),
                    windowSessionId = n.str("window_session_id"),
                    startedAt = n.str("started_at"),
                    finishedAt = n.str("finished_at"),
                    resultSummary = n.str("result_summary"),
                )
            }
            BoardDagItem(
                id = id,
                title = title,
                detail = row.str("detail"),
                ownerAgentId = row.str("owner_agent_id"),
                sessionId = row.str("session_id", "main").ifBlank { "main" },
                status = row.str("status", "active").ifBlank { "active" },
                nodes = nodes,
                startedAt = row.str("started_at"),
                finishedAt = row.str("finished_at"),
                archivedAt = row.str("archived_at"),
            )
        }

    val activeDags = parseDags("active_dags")
    val archivedDags = parseDags("archived_dags")
    val schedules = root.arr("schedules").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val id = row.str("id").trim()
        if (id.isEmpty()) return@mapNotNull null
        BoardScheduleItem(
            id = id,
            agentId = row.str("agent_id"),
            content = row.str("content"),
            cron = row.str("cron"),
            nextFireAt = row.str("next_fire_at"),
        )
    }

    val countsObj = root.obj("counts")
    val counts = BoardCountsData(
        busyWindows = countsObj?.int("busy_windows", windows.count { it.currentFocus != null || it.running })
            ?: windows.count { it.currentFocus != null || it.running },
        suspendedTotal = countsObj?.int("suspended_total", windows.sumOf { it.deferredStack.size })
            ?: windows.sumOf { it.deferredStack.size },
        activeDags = countsObj?.int("active_dags", activeDags.size) ?: activeDags.size,
        archivedDags = countsObj?.int("archived_dags", archivedDags.size) ?: archivedDags.size,
        runningNodes = countsObj?.int(
            "running_nodes",
            activeDags.sumOf { d -> d.nodes.count { it.status == "running" } },
        ) ?: activeDags.sumOf { d -> d.nodes.count { it.status == "running" } },
        upcomingSchedules = countsObj?.int("upcoming_schedules", schedules.size) ?: schedules.size,
    )
    return BoardSnapshotData(
        windows = windows,
        activeDags = activeDags,
        archivedDags = archivedDags,
        schedules = schedules,
        counts = counts,
    )
}

internal fun extractDownloadPathsFromMessage(message: String): List<String> {
    if (message.isBlank()) return emptyList()
    val marker = "/api/files/download?path="
    val out = LinkedHashSet<String>()
    var idx = 0
    while (true) {
        val pos = message.indexOf(marker, idx)
        if (pos < 0) break
        val start = pos + marker.length
        var end = start
        while (end < message.length) {
            val ch = message[end]
            if (ch.isWhitespace() || ch == ')' || ch == ']' || ch == '"' || ch == '\'' || ch == '<' || ch == '>' || ch == '&') {
                break
            }
            end += 1
        }
        val raw = message.substring(start, end)
        val decoded = runCatching { java.net.URLDecoder.decode(raw, "UTF-8") }.getOrDefault(raw).trim()
        if (decoded.isNotEmpty()) out.add(decoded)
        idx = end
    }
    return out.toList()
}

private fun JsonArray?.asStringList(): List<String> =
    this.orEmpty().mapNotNull { el ->
        (el as? JsonPrimitive)?.takeUnless { it is JsonNull }?.contentOrNull?.trim()?.ifBlank { null }
    }

internal fun parseServiceNoticesJson(raw: String): ServiceNoticeListData {
    val root = parseJsonObject(raw) ?: return ServiceNoticeListData(emptyList(), 0, 0)
    val items = root.arr("items").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val id = row.str("id")
        if (id.isBlank()) return@mapNotNull null
        ServiceNoticeItem(
            id = id,
            level = row.str("level", "info"),
            attentionLevel = row.str("attention_level", "L1"),
            category = row.str("category"),
            title = row.str("title"),
            detail = row.str("detail"),
            agentId = row.str("agent_id"),
            agentName = row.str("agent_name"),
            sessionId = row.str("session_id"),
            count = row.int("count", 1).coerceAtLeast(1),
            createdAt = row.str("created_at"),
            updatedAt = row.str("updated_at"),
            read = row.bool("read", false),
        )
    }
    return ServiceNoticeListData(
        items = items,
        unreadCount = root.int("unread_count", items.count { !it.read }),
        total = root.int("total", items.size),
    )
}

internal fun parseCapabilityBlueprintsJson(raw: String): List<CapabilityBlueprintItem> {
    val rows = parseJsonObject(raw)?.arr("blueprints") ?: return emptyList()
    return rows.mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val id = row.str("id")
        if (id.isBlank()) return@mapNotNull null
        CapabilityBlueprintItem(
            id = id,
            name = row.str("name").ifBlank { id },
            description = row.str("description"),
            persona = row.str("persona"),
            workflow = row.str("workflow"),
            trigger = row.str("trigger", "event_only"),
            plugins = row.arr("plugins").asStringList(),
        )
    }
}

internal fun isPreviewableImagePath(path: String): Boolean {
    val ext = path.trim().substringAfterLast('.', "").lowercase(Locale.ROOT)
    return ext in setOf("png", "jpg", "jpeg", "webp", "gif", "bmp")
}

internal fun parseWorkspaceFilePreviewJson(textBody: String): WorkspaceFilePreview {
    val row = parseJsonObject(textBody)
        ?: return WorkspaceFilePreview.Unsupported("这个文件不能直接预览。")
    val kind = row.str("kind")
    val hasContent = row.containsKey("content") && !row.isMissingOrNull("content")
    if (kind == "text" || (kind.isBlank() && hasContent)) {
        val content = row.str("content")
        val rev = row.str("revision")
        return WorkspaceFilePreview.Text(
            content = content,
            revision = rev,
            writable = row.bool("writable", rev.isNotBlank()) && rev.isNotBlank(),
        )
    }
    val label = when (kind) {
        "pdf" -> "PDF 文档（可在电脑端或下载后查看）"
        "audio" -> "音频文件"
        "video" -> "视频文件"
        else -> "暂不支持直接预览此格式"
    }
    return WorkspaceFilePreview.Unsupported(label)
}

internal fun parseSessionContextJson(raw: String): SessionContextTelemetry? {
    val root = parseJsonObject(raw) ?: return null
    val budget = root.obj("budget") ?: return null
    val totalTokens = if (!budget.isMissingOrNull("total_tokens")) {
        budget.long("total_tokens")
    } else {
        budget.long("estimated_tokens")
    }
    val maxTokens = if (!budget.isMissingOrNull("context_tokens")) {
        budget.long("context_tokens", 128_000L)
    } else {
        budget.long("max_tokens", 128_000L)
    }
    return SessionContextTelemetry(
        estimatedTokens = totalTokens,
        maxTokens = maxTokens,
        softThresholdTokens = budget.long("soft_threshold_tokens", 83_200L),
        messageCount = root.int("message_count"),
        toolCount = root.arr("tool_names")?.size ?: 0,
        hardThresholdTokens = budget.long("hard_threshold_tokens", 0L),
        hotMemoryTokens = budget.long("hot_memory_tokens", 0L),
        prunedSavedTokens = budget.long("pruned_saved_tokens", 0L),
        entriesTokens = budget.long("entries_tokens", 0L),
        toolsTokens = budget.long("tools_tokens", 0L),
        systemStaticTokens = budget.long("system_static_tokens", 0L),
        softExceeded = budget.bool("soft_exceeded", false),
        hardExceeded = budget.bool("hard_exceeded", false),
        usageRatio = budget.double("usage_ratio", 0.0),
    )
}

internal fun parseMcpServersJson(raw: String): List<McpServerItem> {
    val rows = parseJsonObject(raw)?.arr("mcp_servers") ?: return emptyList()
    return rows.mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val id = row.str("id").trim()
        if (id.isEmpty()) return@mapNotNull null
        McpServerItem(
            id = id,
            name = row.str("name").ifBlank { id },
            transport = row.str("transport", "stdio").ifBlank { "stdio" },
            command = row.str("command"),
            url = row.str("url"),
            enabled = row.bool("enabled", true),
        )
    }
}

internal fun parseMcpProbeJson(raw: String): McpProbeResult {
    val root = parseJsonObject(raw) ?: return McpProbeResult(ok = false, error = "探针返回格式异常")
    val probe = root.obj("probe") ?: root
    val ok = probe.bool("ok", root.bool("ok", false))
    val tools = probe.arr("tools")?.size ?: probe.int("tools_count", 0)
    val err = probe.str("error").ifBlank { root.str("error") }
    return McpProbeResult(ok = ok, toolsCount = tools, error = err)
}

internal fun parseServerHistorySearchJson(raw: String): List<ServerHistorySearchHit> {
    val rows = parseJsonObject(raw)?.arr("results") ?: return emptyList()
    return rows.mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val agentId = row.str("agent_id").trim()
        val content = row.str("content").trim()
        if (agentId.isEmpty() || content.isEmpty()) return@mapNotNull null
        ServerHistorySearchHit(
            agentId = agentId,
            sessionId = row.str("session_id", "main").ifBlank { "main" },
            role = row.str("role", "assistant"),
            content = content,
            createdAt = row.str("created_at"),
            seq = row.long("seq", 0L),
        )
    }
}

internal fun parseAgentForksJson(raw: String): List<AgentForkItem> {
    val rows = parseJsonObject(raw)?.arr("forks") ?: return emptyList()
    return rows.mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val sid = row.str("session_id").ifBlank { row.str("id") }
        if (sid.isBlank()) return@mapNotNull null
        AgentForkItem(
            sessionId = sid,
            status = row.str("status", "running"),
            task = row.str("task").ifBlank { row.str("title") },
            summary = row.str("summary"),
        )
    }
}

internal fun parseInstalledPluginItem(row: JsonObject?): InstalledPluginItem? {
    row ?: return null
    val manifest = row.obj("manifest") ?: return null
    val status = row.obj("status")
    val id = manifest.str("id").trim()
    if (id.isBlank()) return null
    return InstalledPluginItem(
        id = id,
        name = manifest.str("name").ifBlank { id },
        version = manifest.str("version", "0.1.0"),
        category = manifest.str("category", "general"),
        description = manifest.str("description"),
        origin = manifest.str("origin", "builtin"),
        removable = manifest.bool("removable", false),
        capabilities = manifest.arr("capabilities").asStringList(),
        tools = manifest.arr("tools").asStringList(),
        enabled = status?.bool("enabled", true) ?: true,
        configured = status?.bool("configured", true) ?: true,
        connected = status?.bool("connected", false) ?: false,
        tone = status?.str("tone", "neutral") ?: "neutral",
        summary = status?.str("summary").orEmpty(),
        subtitle = status?.str("subtitle").orEmpty(),
        error = status?.str("error").orEmpty(),
    )
}

internal fun parsePluginsCatalogJson(raw: String): PluginsCatalogData {
    val root = parseJsonObject(raw) ?: return PluginsCatalogData()
    val sumObj = root.obj("summary")
    val summary = PluginSummaryStats(
        total = sumObj?.int("total", 0) ?: 0,
        enabled = sumObj?.int("enabled", 0) ?: 0,
        online = sumObj?.int("online", 0) ?: 0,
        attentionTotal = sumObj?.int("attention_total", 0) ?: 0,
    )
    val plugins = root.arr("plugins").orEmpty().mapNotNull { el ->
        parseInstalledPluginItem(el as? JsonObject)
    }
    return PluginsCatalogData(summary = summary, plugins = plugins)
}

internal fun parsePluginMarketJson(raw: String): PluginMarketData {
    val root = parseJsonObject(raw) ?: return PluginMarketData()
    val sources = root.arr("sources").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val id = row.str("id").trim()
        if (id.isBlank()) return@mapNotNull null
        MarketSourceItem(
            id = id,
            name = row.str("name").ifBlank { id },
            location = row.str("location"),
            branch = row.str("branch", "main"),
            builtin = row.bool("builtin", false),
            lastSyncedAt = row.str("last_synced_at"),
            lastError = row.str("last_error"),
        )
    }
    val plugins = root.arr("plugins").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val id = row.str("id").trim()
        if (id.isBlank()) return@mapNotNull null
        MarketPluginItem(
            id = id,
            sourceId = row.str("source_id"),
            sourceName = row.str("source_name"),
            name = row.str("name").ifBlank { id },
            version = row.str("version", "0.1.0"),
            category = row.str("category", "general"),
            tags = row.arr("tags").asStringList(),
            description = row.str("description"),
            capabilities = row.arr("capabilities").asStringList(),
            requiredTools = row.arr("required_tools").asStringList(),
            installed = row.bool("installed", false),
            installedVersion = row.str("installed_version"),
        )
    }
    val blueprints = root.arr("blueprints").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val id = row.str("id").trim()
        if (id.isBlank()) return@mapNotNull null
        MarketBlueprintItem(
            id = id,
            sourceId = row.str("source_id"),
            sourceName = row.str("source_name"),
            name = row.str("name").ifBlank { id },
            version = row.str("version", "0.1.0"),
            category = row.str("category", "general"),
            description = row.str("description"),
            requiresPlugins = row.arr("requires_plugins").asStringList(),
            installed = row.bool("installed", false),
        )
    }
    return PluginMarketData(
        sources = sources,
        plugins = plugins,
        blueprints = blueprints,
    )
}
