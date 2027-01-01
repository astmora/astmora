package ai.astmora.workbench

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.VpnService
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.json.put
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.net.URLEncoder
import java.util.Locale
import java.util.concurrent.TimeUnit

@Immutable
data class MeshTrafficData(
    val activeConnections: Long = 0L,
    val totalConnections: Long = 0L,
    val bytesTx: Long = 0L,
    val bytesRx: Long = 0L,
    val lastError: String = "",
)

@Immutable
data class ExitNetworkConfigData(
    val advertiseExit: Boolean = false,
    val advertiseRoutes: List<String> = emptyList(),
    val acceptRoutes: Boolean = true,
    val allowJumpLan: Boolean = true,
    val exitProxyEnabled: Boolean = false,
    val tunExitEnabled: Boolean = false,
    val exitProxyBind: String = "127.0.0.1",
    val exitProxyPort: Int = 10890,
    val exitNodeId: String? = null,
    val autoSelectExit: Boolean = true,
    val exitHealthFailover: Boolean = true,
    val exitRttThresholdMs: Long = 1500L,
    val bypassLan: Boolean = true,
    val bypassChinaIps: Boolean = true,
    val excludeRoutes: List<String> = emptyList(),
)

@Immutable
data class ExitNodeCandidateData(
    val nodeId: String,
    val name: String,
    val meshIp: String = "",
    val os: String = "",
    val arch: String = "",
    val online: Boolean = false,
    val advertiseExit: Boolean = false,
    val allowJumpLan: Boolean = false,
    val advertiseRoutes: List<String> = emptyList(),
    val active: Boolean = false,
)

@Immutable
data class ExitNodeHealthData(
    val nodeId: String,
    val name: String = "",
    val ok: Boolean = true,
    val rttMs: Long = 0L,
    val hasRtt: Boolean = false,
    val path: String = "",
    val error: String = "",
    val lastProbeAt: String = "",
    val consecutiveBad: Int = 0,
    val unhealthySecs: Long = 0L,
)

@Immutable
data class ExitHealthData(
    val failoverEnabled: Boolean = false,
    val rttThresholdMs: Long = 1500L,
    val probeIntervalSecs: Long = 0L,
    val minBadProbes: Int = 0,
    val sustainSecs: Long = 0L,
    val recoverGoodProbes: Int = 0,
    val cooldownSecs: Long = 0L,
    val degraded: Boolean = false,
    val degradedNodeId: String = "",
    val degradedReason: String = "",
    val degradedAt: String = "",
    val cooldownUntil: String = "",
    val nodes: List<ExitNodeHealthData> = emptyList(),
)

@Immutable
data class ActiveSubnetRouteData(
    val cidr: String,
    val nodeId: String,
    val nodeName: String,
    val active: Boolean = true,
    val skippedLocalConflict: Boolean = false,
)

@Immutable
data class MeshJumpRuleData(
    val id: String,
    val name: String,
    val kind: String = "tcp_forward",
    val jumpNodeId: String = "",
    val jumpNodeName: String = "",
    val localBind: String = "127.0.0.1",
    val localPort: Int = 0,
    val remoteHost: String = "",
    val remotePort: Int = 0,
    val enabled: Boolean = true,
    val jumpNodeOnline: Boolean = false,
    val active: Boolean = false,
    val boundAddr: String = "",
    val traffic: MeshTrafficData = MeshTrafficData(),
    val startError: String = "",
)

@Immutable
data class MeshNetworkStatusData(
    val ok: Boolean = true,
    val meshReady: Boolean = false,
    val selfNodeId: String = "",
    val config: ExitNetworkConfigData = ExitNetworkConfigData(),
    val effectiveExitNodeId: String = "",
    val effectiveExitNodeName: String = "",
    val proxyActive: Boolean = false,
    val proxyAddr: String = "",
    val proxyTraffic: MeshTrafficData = MeshTrafficData(),
    val tunExitActive: Boolean = false,
    val tunExitError: String = "",
    val tunExitTraffic: MeshTrafficData = MeshTrafficData(),
    val inboundTraffic: MeshTrafficData = MeshTrafficData(),
    val localPhysicalSubnets: List<String> = emptyList(),
    val availableExitNodes: List<ExitNodeCandidateData> = emptyList(),
    val exitHealth: ExitHealthData = ExitHealthData(),
    val activeSubnetRoutes: List<ActiveSubnetRouteData> = emptyList(),
    val jumpRules: List<MeshJumpRuleData> = emptyList(),
    val bypassRuleErrors: List<String> = emptyList(),
    val lastError: String = "",
)

@Immutable
data class MeshNetworkProbeData(
    val ok: Boolean,
    val rttMs: Long,
    val resolvedAddr: String = "",
)

internal fun formatNetworkBytes(bytes: Long): String {
    if (bytes <= 0L) return "0 B"
    val locale = Locale.US
    return when {
        bytes < 1024L -> "$bytes B"
        bytes < 1024L * 1024L -> String.format(locale, "%.1f KB", bytes / 1024.0)
        bytes < 1024L * 1024L * 1024L -> String.format(locale, "%.1f MB", bytes / (1024.0 * 1024.0))
        else -> String.format(locale, "%.2f GB", bytes / (1024.0 * 1024.0 * 1024.0))
    }
}

internal fun displayNetworkProxyHost(boundAddr: String): String {
    val clean = boundAddr.trim()
    return if (clean.startsWith("0.0.0.0:")) {
        "127.0.0.1:${clean.removePrefix("0.0.0.0:")}"
    } else {
        clean
    }
}

internal object MeshNetworkClient {
    private val jsonType = "application/json; charset=utf-8".toMediaType()
    private val json = Json {
        ignoreUnknownKeys = true
        isLenient = true
    }
    private val httpClient = OkHttpClient.Builder()
        .connectTimeout(5, TimeUnit.SECONDS)
        .readTimeout(20, TimeUnit.SECONDS)
        .writeTimeout(10, TimeUnit.SECONDS)
        .build()

    suspend fun fetchNetworkStatus(baseUrl: String): Result<MeshNetworkStatusData> =
        requestJson(baseUrl, "GET", "/api/mesh/network/status", null).map { parseNetworkStatus(it) }

    suspend fun setTunEnabled(
        baseUrl: String,
        enabled: Boolean,
        interfaceName: String? = null,
    ): Result<MeshTunStatusData> {
        val body = buildJsonObject {
            put("enabled", enabled)
            if (!interfaceName.isNullOrBlank()) put("interface_name", interfaceName.trim())
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/tun", body).map { parseTunStatus(it) }
    }

    suspend fun updateExitConfig(
        baseUrl: String,
        patch: JsonObject,
    ): Result<MeshNetworkStatusData> =
        requestJson(baseUrl, "POST", "/api/mesh/network/exit", patch.toString())
            .map { parseNetworkStatus(it) }

    suspend fun createJumpRule(
        baseUrl: String,
        name: String?,
        kind: String,
        jumpNodeId: String,
        jumpNodeName: String?,
        localBind: String,
        localPort: Int,
        remoteHost: String?,
        remotePort: Int?,
    ): Result<MeshNetworkStatusData> {
        val body = buildJsonObject {
            if (!name.isNullOrBlank()) put("name", name.trim())
            put("kind", kind)
            put("jump_node_id", jumpNodeId)
            if (!jumpNodeName.isNullOrBlank()) put("jump_node_name", jumpNodeName.trim())
            put("local_bind", localBind)
            put("local_port", localPort)
            if (kind == "tcp_forward") {
                if (!remoteHost.isNullOrBlank()) put("remote_host", remoteHost.trim())
                if (remotePort != null && remotePort in 1..65535) put("remote_port", remotePort)
            }
            put("enabled", true)
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/network/jump", body)
            .map { parseNetworkStatus(it) }
    }

    suspend fun toggleJumpRule(
        baseUrl: String,
        id: String,
        enabled: Boolean,
    ): Result<MeshNetworkStatusData> {
        val encoded = URLEncoder.encode(id, "UTF-8")
        val body = buildJsonObject { put("enabled", enabled) }.toString()
        return requestJson(baseUrl, "PATCH", "/api/mesh/network/jump/$encoded", body)
            .map { parseNetworkStatus(it) }
    }

    suspend fun deleteJumpRule(baseUrl: String, id: String): Result<MeshNetworkStatusData> {
        val encoded = URLEncoder.encode(id, "UTF-8")
        return requestJson(baseUrl, "DELETE", "/api/mesh/network/jump/$encoded", null)
            .map { parseNetworkStatus(it) }
    }

    suspend fun probeTarget(
        baseUrl: String,
        jumpNodeId: String,
        host: String,
        port: Int,
    ): Result<MeshNetworkProbeData> {
        val body = buildJsonObject {
            put("jump_node_id", jumpNodeId)
            put("host", host.trim())
            put("port", port)
            put("purpose", "jump")
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/network/probe", body).map { obj ->
            MeshNetworkProbeData(
                ok = obj.bool("ok", true),
                rttMs = obj.long("rtt_ms", 0L),
                resolvedAddr = obj.str("resolved_addr"),
            )
        }
    }

    internal fun parseTunStatus(obj: JsonObject): MeshTunStatusData =
        MeshTunStatusData(
            enabled = obj.bool("enabled", false),
            running = obj.bool("running", false),
            interfaceName = obj.str("interface_name"),
            meshIp = obj.str("mesh_ip"),
            cidr = obj.str("cidr").ifBlank { "10.123.45.0/24" },
            mtu = obj.long("mtu", 1280L).toInt(),
            peerCount = obj.long("peer_count", 0L).toInt(),
            txPackets = obj.long("tx_packets", 0L),
            rxPackets = obj.long("rx_packets", 0L),
            txBytes = obj.long("tx_bytes", 0L),
            rxBytes = obj.long("rx_bytes", 0L),
            lastError = obj.str("last_error"),
        )

    internal fun parseNetworkStatus(obj: JsonObject): MeshNetworkStatusData {
        val cfgObj = obj["config"] as? JsonObject ?: JsonObject(emptyMap())
        val config = ExitNetworkConfigData(
            advertiseExit = cfgObj.bool("advertise_exit", false),
            advertiseRoutes = cfgObj.strList("advertise_routes"),
            acceptRoutes = cfgObj.bool("accept_routes", true),
            allowJumpLan = cfgObj.bool("allow_jump_lan", true),
            exitProxyEnabled = cfgObj.bool("exit_proxy_enabled", false),
            tunExitEnabled = cfgObj.bool("tun_exit_enabled", false),
            exitProxyBind = cfgObj.str("exit_proxy_bind").ifBlank { "127.0.0.1" },
            exitProxyPort = cfgObj.long("exit_proxy_port", 10890L).toInt(),
            exitNodeId = cfgObj.str("exit_node_id").ifBlank { null },
            autoSelectExit = cfgObj.bool("auto_select_exit", true),
            exitHealthFailover = cfgObj.bool("exit_health_failover", true),
            exitRttThresholdMs = cfgObj.long("exit_rtt_threshold_ms", 1500L),
            bypassLan = cfgObj.bool("bypass_lan", true),
            bypassChinaIps = cfgObj.bool("bypass_china_ips", true),
            excludeRoutes = cfgObj.strList("exclude_routes"),
        )
        val candidates = ((obj["available_exit_nodes"] as? JsonArray).orEmpty()).mapNotNull { el ->
            val m = el as? JsonObject ?: return@mapNotNull null
            val nid = m.str("node_id")
            if (nid.isEmpty()) return@mapNotNull null
            ExitNodeCandidateData(
                nodeId = nid,
                name = m.str("name").ifBlank { nid.take(12) },
                meshIp = m.str("mesh_ip"),
                os = m.str("os"),
                arch = m.str("arch"),
                online = m.bool("online", false),
                advertiseExit = m.bool("advertise_exit", false),
                allowJumpLan = m.bool("allow_jump_lan", false),
                advertiseRoutes = m.strList("advertise_routes"),
                active = m.bool("active", false),
            )
        }
        val routes = ((obj["active_subnet_routes"] as? JsonArray).orEmpty()).mapNotNull { el ->
            val m = el as? JsonObject ?: return@mapNotNull null
            val cidr = m.str("cidr")
            if (cidr.isEmpty()) return@mapNotNull null
            ActiveSubnetRouteData(
                cidr = cidr,
                nodeId = m.str("node_id"),
                nodeName = m.str("node_name").ifBlank { m.str("node_id").take(12) },
                active = m.bool("active", true),
                skippedLocalConflict = m.bool("skipped_local_conflict", false),
            )
        }
        val jumps = ((obj["jump_rules"] as? JsonArray).orEmpty()).mapNotNull { el ->
            val m = el as? JsonObject ?: return@mapNotNull null
            val id = m.str("id")
            if (id.isEmpty()) return@mapNotNull null
            MeshJumpRuleData(
                id = id,
                name = m.str("name").ifBlank { id },
                kind = m.str("kind").ifBlank { "tcp_forward" },
                jumpNodeId = m.str("jump_node_id"),
                jumpNodeName = m.str("jump_node_name").ifBlank { m.str("jump_node_id").take(12) },
                localBind = m.str("local_bind").ifBlank { "127.0.0.1" },
                localPort = m.long("local_port", 0L).toInt(),
                remoteHost = m.str("remote_host"),
                remotePort = m.long("remote_port", 0L).toInt(),
                enabled = m.bool("enabled", true),
                jumpNodeOnline = m.bool("jump_node_online", false),
                active = m.bool("active", false),
                boundAddr = m.str("bound_addr"),
                traffic = parseTraffic(m["traffic"] as? JsonObject),
                startError = m.str("start_error"),
            )
        }
        return MeshNetworkStatusData(
            ok = obj.bool("ok", true),
            meshReady = obj.bool("mesh_ready", false),
            selfNodeId = obj.str("self_node_id"),
            config = config,
            effectiveExitNodeId = obj.str("effective_exit_node_id"),
            effectiveExitNodeName = obj.str("effective_exit_node_name"),
            proxyActive = obj.bool("proxy_active", false),
            proxyAddr = obj.str("proxy_addr"),
            proxyTraffic = parseTraffic(obj["proxy_traffic"] as? JsonObject),
            tunExitActive = obj.bool("tun_exit_active", false),
            tunExitError = obj.str("tun_exit_error"),
            tunExitTraffic = parseTraffic(obj["tun_exit_traffic"] as? JsonObject),
            inboundTraffic = parseTraffic(obj["inbound_traffic"] as? JsonObject),
            localPhysicalSubnets = obj.strList("local_physical_subnets"),
            availableExitNodes = candidates,
            exitHealth = parseExitHealth(obj["exit_health"] as? JsonObject),
            activeSubnetRoutes = routes,
            jumpRules = jumps,
            bypassRuleErrors = obj.strList("bypass_rule_errors"),
            lastError = obj.str("last_error"),
        )
    }

    private fun parseExitHealth(obj: JsonObject?): ExitHealthData {
        if (obj == null) return ExitHealthData()
        val nodes = ((obj["nodes"] as? JsonArray).orEmpty()).mapNotNull { el ->
            val m = el as? JsonObject ?: return@mapNotNull null
            val nid = m.str("node_id")
            if (nid.isEmpty()) return@mapNotNull null
            val rtt = (m["rtt_ms"] as? JsonPrimitive)?.longOrNull
            ExitNodeHealthData(
                nodeId = nid,
                name = m.str("name"),
                ok = m.bool("ok", false),
                rttMs = rtt ?: 0L,
                hasRtt = rtt != null,
                path = m.str("path"),
                error = m.str("error"),
                lastProbeAt = m.str("last_probe_at"),
                consecutiveBad = m.long("consecutive_bad", 0L).toInt(),
                unhealthySecs = (m["unhealthy_secs"] as? JsonPrimitive)?.longOrNull ?: 0L,
            )
        }
        return ExitHealthData(
            failoverEnabled = obj.bool("failover_enabled", false),
            rttThresholdMs = obj.long("rtt_threshold_ms", 1500L),
            probeIntervalSecs = obj.long("probe_interval_secs", 0L),
            minBadProbes = obj.long("min_bad_probes", 0L).toInt(),
            sustainSecs = obj.long("sustain_secs", 0L),
            recoverGoodProbes = obj.long("recover_good_probes", 0L).toInt(),
            cooldownSecs = obj.long("cooldown_secs", 0L),
            degraded = obj.bool("degraded", false),
            degradedNodeId = obj.str("degraded_node_id"),
            degradedReason = obj.str("degraded_reason"),
            degradedAt = obj.str("degraded_at"),
            cooldownUntil = obj.str("cooldown_until"),
            nodes = nodes,
        )
    }

    private fun parseTraffic(obj: JsonObject?): MeshTrafficData {
        if (obj == null) return MeshTrafficData()
        return MeshTrafficData(
            activeConnections = obj.long("active_connections", 0L),
            totalConnections = obj.long("total_connections", 0L),
            bytesTx = obj.long("bytes_tx", 0L),
            bytesRx = obj.long("bytes_rx", 0L),
            lastError = obj.str("last_error"),
        )
    }

    private suspend fun requestJson(
        baseUrl: String,
        method: String,
        path: String,
        jsonBody: String?,
    ): Result<JsonObject> = withContext(Dispatchers.IO) {
        runCatching {
            val cleanBase = baseUrl.trim().trimEnd('/')
            val fullUrl = "$cleanBase$path"
            val reqBuilder = Request.Builder()
                .url(fullUrl)
                .header("Accept", "application/json")
            val authToken = EmbeddedMeshEngine.authTokenForUrl(fullUrl)
                .ifBlank { ServerEndpointStore.tokenForUrl(fullUrl) }
            if (authToken.isNotBlank()) {
                reqBuilder.header("Authorization", "Bearer $authToken")
            }
            when (method) {
                "POST" -> reqBuilder.post((jsonBody ?: "{}").toRequestBody(jsonType))
                "PATCH" -> reqBuilder.patch((jsonBody ?: "{}").toRequestBody(jsonType))
                "DELETE" -> {
                    if (jsonBody != null) reqBuilder.delete(jsonBody.toRequestBody(jsonType))
                    else reqBuilder.delete()
                }
                else -> reqBuilder.get()
            }
            httpClient.newCall(reqBuilder.build()).execute().use { resp ->
                val raw = resp.body?.string().orEmpty()
                val parsed = runCatching { json.parseToJsonElement(raw) as? JsonObject }.getOrNull()
                if (!resp.isSuccessful) {
                    val errMsg = parsed?.str("error")?.ifBlank { null }
                        ?: parsed?.str("message")?.ifBlank { null }
                        ?: raw.trim().take(180).ifBlank { "HTTP ${resp.code}" }
                    throw IllegalStateException(errMsg)
                }
                parsed ?: JsonObject(emptyMap())
            }
        }
    }

    private fun JsonObject.str(key: String): String =
        (this[key] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty()

    private fun JsonObject.bool(key: String, fallback: Boolean): Boolean =
        (this[key] as? JsonPrimitive)?.booleanOrNull ?: fallback

    private fun JsonObject.long(key: String, fallback: Long): Long =
        (this[key] as? JsonPrimitive)?.longOrNull ?: fallback

    private fun JsonObject.strList(key: String): List<String> =
        ((this[key] as? JsonArray).orEmpty())
            .mapNotNull { (it as? JsonPrimitive)?.contentOrNull?.trim() }
            .filter { it.isNotEmpty() }
}

internal enum class NetworkTakeoverMode(val prefValue: String) {
    ROOT_TRANSPARENT("root_transparent"),
    SYSTEM_VPN("system_vpn"),
    ;

    companion object {
        private const val PREFS_NAME = "astmora_network_management"
        private const val KEY_MODE = "takeover_mode"

        fun load(context: Context): NetworkTakeoverMode {
            val raw = runCatching {
                context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                    .getString(KEY_MODE, null)
            }.getOrNull()
            return fromPrefValue(raw)
        }

        fun save(context: Context, mode: NetworkTakeoverMode) {
            runCatching {
                context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                    .edit()
                    .putString(KEY_MODE, mode.prefValue)
                    .apply()
            }
        }

        internal fun fromPrefValue(raw: String?): NetworkTakeoverMode =
            when (raw?.trim()?.lowercase(Locale.ROOT)) {
                SYSTEM_VPN.prefValue -> SYSTEM_VPN
                else -> ROOT_TRANSPARENT
            }
    }
}

internal data class NetworkManagementTarget(
    val baseUrl: String,
    val label: String,
    val isLocalKernel: Boolean,
    val isEmbeddedVpn: Boolean,
    val localKernelRunning: Boolean,
    val rootKernelAvailable: Boolean = false,
    val rootKernelBaseUrl: String = "",
    val localStatus: LocalRootServerStatus? = null,
)

internal suspend fun resolveNetworkManagementTarget(
    context: Context,
    preferredMode: NetworkTakeoverMode? = null,
): NetworkManagementTarget {
    EmbeddedMeshEngine.init(context)
    val activeSpace = ServerEndpointStore.activeHostSpace(context)
    val activeUrl = ServerEndpointStore.activeBaseUrl(context).trim().trimEnd('/')
    val localStatus = runCatching { LocalRootServerController.probeStatus() }.getOrNull()
    val localPort = localStatus?.port?.takeIf { it in 1..65535 } ?: LOCAL_ROOT_DEFAULT_PORT
    val localUrl = localRootBaseUrl(localPort)
    val chrootReachable = localStatus?.running == true ||
        LocalMeshClient.fetchStatus(localUrl).isSuccess

    val desiredMode = preferredMode
        ?: if (AstmoraVpnService.stateFlow.value.running) {
            NetworkTakeoverMode.SYSTEM_VPN
        } else {
            NetworkTakeoverMode.load(context)
        }

    // If user explicitly chose System VPN mode (or System VPN is already active), use EmbeddedMeshEngine
    // even when Root chroot kernel is also running so both takeover modes are available on Root phones.
    if (desiredMode == NetworkTakeoverMode.SYSTEM_VPN) {
        val embeddedUrl = EmbeddedMeshEngine.ensureStarted(context).getOrNull()
        if (!embeddedUrl.isNullOrBlank()) {
            return NetworkManagementTarget(
                baseUrl = embeddedUrl,
                label = if (chrootReachable) "手机本机（系统 VPN 模式）" else "手机本机（免 Root）",
                isLocalKernel = true,
                isEmbeddedVpn = true,
                localKernelRunning = true,
                rootKernelAvailable = chrootReachable,
                rootKernelBaseUrl = if (chrootReachable) localUrl else "",
                localStatus = localStatus,
            )
        }
    }

    if (chrootReachable) {
        return NetworkManagementTarget(
            baseUrl = localUrl,
            label = "手机本机（Root 内核）",
            isLocalKernel = true,
            isEmbeddedVpn = false,
            localKernelRunning = true,
            rootKernelAvailable = true,
            rootKernelBaseUrl = localUrl,
            localStatus = localStatus,
        )
    }

    val embeddedUrl = EmbeddedMeshEngine.ensureStarted(context).getOrNull()
    if (!embeddedUrl.isNullOrBlank()) {
        return NetworkManagementTarget(
            baseUrl = embeddedUrl,
            label = "手机本机（免 Root）",
            isLocalKernel = true,
            isEmbeddedVpn = true,
            localKernelRunning = true,
            rootKernelAvailable = false,
            rootKernelBaseUrl = "",
            localStatus = localStatus,
        )
    }

    if (activeUrl.isNotBlank()) {
        val label = activeSpace?.name?.takeIf { it.isNotBlank() } ?: activeUrl
        val isLocalUrl = activeUrl == localUrl ||
            activeUrl.startsWith("http://127.0.0.1") ||
            activeUrl.startsWith("http://localhost")
        return NetworkManagementTarget(
            baseUrl = activeUrl,
            label = if (isLocalUrl) "手机本机" else label,
            isLocalKernel = isLocalUrl,
            isEmbeddedVpn = false,
            localKernelRunning = false,
            rootKernelAvailable = false,
            rootKernelBaseUrl = "",
            localStatus = localStatus,
        )
    }
    return NetworkManagementTarget(
        baseUrl = localUrl,
        label = "手机本机",
        isLocalKernel = true,
        isEmbeddedVpn = false,
        localKernelRunning = false,
        rootKernelAvailable = false,
        rootKernelBaseUrl = "",
        localStatus = localStatus,
    )
}

private val ANDROID_TCP_PRESETS = listOf(
    "RDP 3389" to 3389,
    "SSH 22" to 22,
    "HTTP 80" to 80,
    "HTTPS 443" to 443,
    "MySQL 3306" to 3306,
)

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun NetworkManagementPanel(
    context: Context,
    serverConfigRevision: Int,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()

    var localKernelRunning by remember { mutableStateOf(false) }
    var localKernelInstalled by remember { mutableStateOf(false) }
    var rootKernelAvailable by remember { mutableStateOf(false) }
    var rootKernelBaseUrl by remember { mutableStateOf("") }
    var preferredMode by remember { mutableStateOf(NetworkTakeoverMode.load(context)) }
    var targetIsLocalKernel by remember { mutableStateOf(true) }
    var targetIsEmbeddedVpn by remember { mutableStateOf(false) }
    var targetBaseUrl by remember { mutableStateOf("") }
    var targetHostLabel by remember { mutableStateOf("") }
    var pendingVpnStartIp by remember { mutableStateOf("") }
    var pendingVpnStartMtu by remember { mutableStateOf(1380) }
    val vpnState by AstmoraVpnService.stateFlow.collectAsState()

    // Per-app capture whitelist for System VPN mode (empty = full-device Mesh VPN).
    var capturePackages by remember { mutableStateOf(AstmoraVpnService.readSavedCapturePackages(context)) }
    var capturePkgDraft by remember { mutableStateOf("") }
    var capturePickerOpen by remember { mutableStateOf(false) }
    var capturePickerQuery by remember { mutableStateOf("") }
    var installedLaunchableApps by remember { mutableStateOf<List<Pair<String, String>>>(emptyList()) }

    var meshStatus by remember { mutableStateOf<MeshStatusData?>(null) }
    var networkStatus by remember { mutableStateOf<MeshNetworkStatusData?>(null) }
    var loading by remember { mutableStateOf(true) }
    var busyAction by remember { mutableStateOf("") }
    var errorMsg by remember { mutableStateOf("") }
    var noticeMsg by remember { mutableStateOf("") }

    // Proxy listener draft
    var proxyPortDraft by remember { mutableStateOf("10890") }
    var proxyLanShare by remember { mutableStateOf(false) }
    var proxyDraftDirty by remember { mutableStateOf(false) }

    // Subnet & bypass drafts
    var manualSubnetInput by remember { mutableStateOf("") }
    var excludeExpanded by remember { mutableStateOf(false) }
    var excludeDraft by remember { mutableStateOf("") }

    // Per-node ping readings
    var pingResults by remember { mutableStateOf<Map<String, MeshPingResult>>(emptyMap()) }
    var pingingNodeId by remember { mutableStateOf("") }

    // Jump rule creation form
    var jumpFormOpen by remember { mutableStateOf(false) }
    var jumpKind by remember { mutableStateOf("tcp_forward") }
    var jumpNodeId by remember { mutableStateOf("") }
    var jumpName by remember { mutableStateOf("") }
    var jumpLocalPort by remember { mutableStateOf("") }
    var jumpLanShare by remember { mutableStateOf(false) }
    var jumpRemoteHost by remember { mutableStateOf("127.0.0.1") }
    var jumpRemotePort by remember { mutableStateOf("3389") }
    var probeSummary by remember { mutableStateOf("") }

    fun copyText(label: String, value: String) {
        val manager = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        manager?.setPrimaryClip(ClipData.newPlainText(label, value))
        Toast.makeText(context, "已复制$label", Toast.LENGTH_SHORT).show()
    }

    fun applyNetworkSnapshot(
        next: MeshNetworkStatusData,
        syncExclude: Boolean = false,
        syncProxy: Boolean = false,
    ) {
        networkStatus = next
        if (syncProxy || !proxyDraftDirty) {
            proxyPortDraft = (next.config.exitProxyPort.takeIf { it in 0..65535 } ?: 10890).toString()
            proxyLanShare = next.config.exitProxyBind == "0.0.0.0"
            proxyDraftDirty = false
        }
        if (syncExclude || !excludeExpanded) {
            excludeDraft = next.config.excludeRoutes.joinToString("\n")
        }
        if (jumpNodeId.isBlank() && next.availableExitNodes.isNotEmpty()) {
            val preferred = next.availableExitNodes.firstOrNull { it.online } ?: next.availableExitNodes.first()
            jumpNodeId = preferred.nodeId
        }
    }

    suspend fun refreshAll(
        silent: Boolean = false,
        modeOverride: NetworkTakeoverMode? = null,
    ) {
        if (!silent) loading = true
        val effectiveMode = modeOverride ?: preferredMode
        val target = resolveNetworkManagementTarget(context, effectiveMode)
        targetBaseUrl = target.baseUrl
        targetHostLabel = target.label
        targetIsLocalKernel = target.isLocalKernel
        targetIsEmbeddedVpn = target.isEmbeddedVpn
        localKernelRunning = target.localKernelRunning
        rootKernelAvailable = target.rootKernelAvailable
        rootKernelBaseUrl = target.rootKernelBaseUrl
        localKernelInstalled = target.localStatus?.moduleInstalled == true &&
            target.localStatus.rootfsReady &&
            target.localStatus.binaryReady

        val errors = mutableListOf<String>()
        val meshRes = LocalMeshClient.fetchStatus(target.baseUrl)
        meshRes.fold(
            onSuccess = { cur ->
                meshStatus = cur
                if (target.isLocalKernel) localKernelRunning = true
                if (target.isEmbeddedVpn &&
                    !cur.tunActive &&
                    cur.tun?.running != true &&
                    AstmoraVpnService.stateFlow.value.running &&
                    !AstmoraVpnService.isTransitioning()
                ) {
                    AstmoraVpnService.stopAndAwait(context)
                }
            },
            onFailure = { err ->
                errors += err.message ?: "读取本机 Mesh 状态失败"
            },
        )
        val netRes = MeshNetworkClient.fetchNetworkStatus(target.baseUrl)
        netRes.fold(
            onSuccess = { snap ->
                applyNetworkSnapshot(snap)
            },
            onFailure = { err ->
                errors += err.message ?: "读取网络管理状态失败"
            },
        )
        if (errors.isEmpty()) {
            errorMsg = ""
        } else if (!silent || errorMsg.isBlank()) {
            errorMsg = errors.distinct().joinToString(" · ")
        }
        if (!silent) loading = false
    }

    fun switchTakeoverMode(nextMode: NetworkTakeoverMode) {
        if (busyAction.isNotEmpty()) return
        scope.launch {
            busyAction = "mode"
            errorMsg = ""
            noticeMsg = ""
            val warnings = mutableListOf<String>()
            if (nextMode == NetworkTakeoverMode.SYSTEM_VPN) {
                // Capture Root kernel's exit preferences before switching so we can mirror them
                // to the embedded VPN engine if it has no pinned exit node yet.
                val rootUrl = rootKernelBaseUrl.ifBlank { localRootBaseUrl() }
                val rootSnap = MeshNetworkClient.fetchNetworkStatus(rootUrl).getOrNull()
                if (rootSnap?.config?.tunExitEnabled == true || rootSnap?.tunExitActive == true) {
                    MeshNetworkClient.updateExitConfig(
                        rootUrl,
                        buildJsonObject { put("tun_exit_enabled", false) },
                    ).onFailure { err ->
                        warnings += "关闭 Root 透明出口失败：${err.message ?: "未知错误"}"
                    }
                }
                val embeddedUrl = EmbeddedMeshEngine.ensureStarted(context).getOrElse { err ->
                    errorMsg = err.message ?: "无法启动内置系统 VPN 引擎"
                    busyAction = ""
                    return@launch
                }
                // EmbeddedMeshEngine requires an explicit logged-in account (anonymous mode is disabled).
                val embMesh = LocalMeshClient.fetchStatus(embeddedUrl).getOrNull()
                if (embMesh?.status != "ready" || embMesh.authMode != "account") {
                    warnings += "内置系统 VPN 引擎尚未登录组网账号，请先在「Mesh 账号组网」登录账号后再开启系统 VPN 出口"
                }
                if (rootSnap != null) {
                    val embSnap = MeshNetworkClient.fetchNetworkStatus(embeddedUrl).getOrNull()
                    if (embSnap != null && embSnap.config.exitNodeId.isNullOrBlank()) {
                        val syncPatch = buildJsonObject {
                            if (!rootSnap.config.exitNodeId.isNullOrBlank()) {
                                put("exit_node_id", rootSnap.config.exitNodeId)
                            }
                            put("auto_select_exit", rootSnap.config.autoSelectExit)
                            put("bypass_lan", rootSnap.config.bypassLan)
                            put("bypass_china_ips", rootSnap.config.bypassChinaIps)
                            put(
                                "exclude_routes",
                                buildJsonArray {
                                    rootSnap.config.excludeRoutes.forEach { add(JsonPrimitive(it)) }
                                },
                            )
                        }
                        MeshNetworkClient.updateExitConfig(embeddedUrl, syncPatch).onFailure { err ->
                            warnings += "同步出口配置失败：${err.message ?: "未知错误"}"
                        }
                    }
                }
                NetworkTakeoverMode.save(context, NetworkTakeoverMode.SYSTEM_VPN)
                preferredMode = NetworkTakeoverMode.SYSTEM_VPN
                noticeMsg = "已切换为系统 VPN 模式（AstmoraVpnService）"
            } else {
                // Stop system VPN first so it releases the Android VPN slot cleanly before Root mode.
                if (AstmoraVpnService.stateFlow.value.running) {
                    AstmoraVpnService.stopAndAwait(context).onFailure { err ->
                        warnings += "停止系统 VPN 失败：${err.message ?: "未知错误"}"
                    }
                }
                NetworkTakeoverMode.save(context, NetworkTakeoverMode.ROOT_TRANSPARENT)
                preferredMode = NetworkTakeoverMode.ROOT_TRANSPARENT
                noticeMsg = "已切换为 Root 透明模式（免占系统 VPN 槽位）"
            }
            refreshAll(silent = false, modeOverride = nextMode)
            if (warnings.isNotEmpty()) {
                val joined = warnings.distinct().joinToString("；")
                errorMsg = if (errorMsg.isBlank()) joined else "$joined · $errorMsg"
            }
            busyAction = ""
        }
    }

    LaunchedEffect(serverConfigRevision) {
        refreshAll(silent = false)
    }

    LaunchedEffect(vpnState.running) {
        if (targetIsEmbeddedVpn && targetBaseUrl.isNotBlank()) {
            refreshAll(silent = true)
        }
    }

    fun startEmbeddedVpnNow(
        ip: String,
        mtu: Int,
        allowedPackagesOverride: List<String>? = null,
    ) {
        val targetPkgs = allowedPackagesOverride ?: capturePackages
        scope.launch {
            busyAction = "tun"
            errorMsg = ""
            // Ensure Root transparent exit Netlink rules are disabled before starting Android VpnService.
            if (rootKernelAvailable && rootKernelBaseUrl.isNotBlank()) {
                MeshNetworkClient.updateExitConfig(
                    rootKernelBaseUrl,
                    buildJsonObject { put("tun_exit_enabled", false) },
                )
            }
            AstmoraVpnService.startAndAwait(context, ip, mtu, targetPkgs).fold(
                onSuccess = { snap ->
                    meshStatus = meshStatus?.copy(tun = snap)
                    noticeMsg = if (snap.running) {
                        if (targetPkgs.isNotEmpty()) {
                            "已开启单应用抓包 VPN（仅接管 ${targetPkgs.size} 个应用：${targetPkgs.take(2).joinToString(", ")}）"
                        } else {
                            "已开启系统 VPN 虚拟网卡 ${snap.interfaceName.ifBlank { "tun0" }}（${snap.meshIp.ifBlank { ip }}/24）"
                        }
                    } else {
                        "已关闭虚拟网卡 (TUN)"
                    }
                    refreshAll(silent = true)
                },
                onFailure = { err ->
                    errorMsg = err.message ?: "开启系统 VPN 虚拟网卡失败"
                },
            )
            busyAction = ""
        }
    }

    fun updateCapturePackages(next: List<String>) {
        val saved = AstmoraVpnService.saveCapturePackages(context, next)
        capturePackages = saved
    }

    fun loadInstalledLaunchableApps() {
        scope.launch {
            val loaded = withContext(Dispatchers.IO) {
                runCatching {
                    val pm = context.packageManager
                    val queryIntent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
                    val resolved = pm.queryIntentActivities(queryIntent, 0)
                    val selfPkg = context.packageName
                    val seen = LinkedHashMap<String, String>()
                    for (ri in resolved) {
                        val pkg = ri.activityInfo?.packageName?.trim().orEmpty()
                        if (pkg.isEmpty() || pkg == selfPkg || seen.containsKey(pkg)) continue
                        val label = runCatching { ri.loadLabel(pm).toString().trim() }
                            .getOrDefault("")
                            .ifBlank { pkg }
                        seen[pkg] = label
                    }
                    seen.entries
                        .map { it.key to it.value }
                        .sortedBy { it.second.lowercase(Locale.ROOT) }
                }.getOrDefault(emptyList())
            }
            installedLaunchableApps = loaded
        }
    }

    val vpnConsentLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        val ip = pendingVpnStartIp
        val mtu = pendingVpnStartMtu
        pendingVpnStartIp = ""
        if (result.resultCode == Activity.RESULT_OK && ip.isNotBlank()) {
            startEmbeddedVpnNow(ip, mtu)
        } else {
            errorMsg = "已取消系统 VPN 授权，未开启虚拟网卡"
        }
    }

    fun applyExitPatch(
        patch: JsonObject,
        successMsg: String,
        syncExclude: Boolean = false,
        syncProxy: Boolean = false,
    ) {
        val base = targetBaseUrl.ifBlank { return }
        if (busyAction.isNotEmpty()) return
        scope.launch {
            busyAction = "exit"
            errorMsg = ""
            MeshNetworkClient.updateExitConfig(base, patch).fold(
                onSuccess = { next ->
                    applyNetworkSnapshot(next, syncExclude = syncExclude, syncProxy = syncProxy)
                    noticeMsg = successMsg
                },
                onFailure = { err ->
                    errorMsg = err.message ?: "更新网络配置失败"
                },
            )
            busyAction = ""
        }
    }

    var renameDialogOpen by remember { mutableStateOf(false) }
    var renameDraft by remember { mutableStateOf("") }

    val cfg = networkStatus?.config
    val tun = meshStatus?.tun
    val tunRunning = tun?.running == true
    val meshReady = networkStatus?.meshReady == true || meshStatus?.status == "ready"
    val meshIp = tun?.meshIp?.ifBlank { null } ?: meshStatus?.meshIp.orEmpty()
    val onlineCandidates = remember(networkStatus) {
        networkStatus?.availableExitNodes.orEmpty().filter { it.online }
    }
    val activeRemoteSubnets = remember(networkStatus) {
        networkStatus?.activeSubnetRoutes.orEmpty().filter { it.active }
    }
    val exitHealth = networkStatus?.exitHealth ?: ExitHealthData()
    val exitHealthByNode = remember(networkStatus) {
        networkStatus?.exitHealth?.nodes.orEmpty().associateBy { it.nodeId }
    }
    val pinnedExitMismatch = cfg?.exitNodeId?.isNotBlank() == true &&
        networkStatus?.effectiveExitNodeId?.isNotBlank() == true &&
        cfg?.exitNodeId != networkStatus?.effectiveExitNodeId
    val proxyHostPort = remember(networkStatus?.proxyAddr) {
        networkStatus?.proxyAddr?.takeIf { it.isNotBlank() }?.let(::displayNetworkProxyHost).orEmpty()
    }

    Column(
        verticalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        // Target host bar + refresh
        CardShell {
            Column(
                verticalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(14.dp),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(34.dp)
                            .clip(RoundedCornerShape(9.dp))
                            .background(
                                if (tunRunning || networkStatus?.proxyActive == true) {
                                    colors.statusOnline.copy(alpha = 0.14f)
                                } else {
                                    colors.muted
                                },
                            ),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_globe),
                            contentDescription = null,
                            tint = if (tunRunning || networkStatus?.proxyActive == true) colors.statusOnline else colors.mutedForeground,
                            modifier = Modifier.size(17.dp),
                        )
                    }
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = meshStatus?.deviceName?.takeIf { it.isNotBlank() }
                                ?: targetHostLabel.ifBlank { "手机本机" },
                            color = colors.foreground,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            text = if (meshReady) {
                                buildString {
                                    append("Mesh 已就绪")
                                    if (meshIp.isNotBlank()) append(" · $meshIp")
                                    if (networkStatus?.effectiveExitNodeName?.isNotBlank() == true) {
                                        append(" · 出口 ${networkStatus?.effectiveExitNodeName}")
                                    }
                                }
                            } else {
                                "Mesh 未连接 · 请先在「设备与远程操控」接入组网"
                            },
                            color = colors.mutedForeground,
                            fontSize = 11.5.sp,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    if (targetBaseUrl.isNotBlank()) {
                        NetworkChipButton(
                            text = "改名",
                            enabled = !loading && busyAction.isEmpty(),
                            onClick = {
                                renameDraft = meshStatus?.deviceName?.takeIf { it.isNotBlank() }
                                    ?: targetHostLabel
                                renameDialogOpen = true
                            },
                        )
                    }
                    NetworkChipButton(
                        text = if (loading) "刷新中" else "刷新",
                        enabled = !loading && busyAction.isEmpty(),
                        onClick = { scope.launch { refreshAll(silent = false) } },
                    )
                }
            }
        }

        if (noticeMsg.isNotBlank()) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(8.dp))
                    .background(colors.statusOnline.copy(alpha = 0.12f))
                    .border(1.dp, colors.statusOnline.copy(alpha = 0.35f), RoundedCornerShape(8.dp))
                    .padding(horizontal = 12.dp, vertical = 9.dp),
            ) {
                Text(text = noticeMsg, color = colors.statusOnline, fontSize = 12.sp)
            }
        }
        val bannerErrors = buildList {
            if (errorMsg.isNotBlank()) add(errorMsg.trim())
            val netErr = networkStatus?.lastError?.trim().orEmpty()
            if (netErr.isNotBlank()) add(netErr)
            networkStatus?.bypassRuleErrors.orEmpty()
                .map { it.trim() }
                .filter { it.isNotEmpty() }
                .forEach { add("分流规则无效：$it") }
        }.distinct()
        if (bannerErrors.isNotEmpty()) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(8.dp))
                    .background(colors.destructive.copy(alpha = 0.12f))
                    .border(1.dp, colors.destructive.copy(alpha = 0.35f), RoundedCornerShape(8.dp))
                    .padding(horizontal = 12.dp, vertical = 9.dp),
            ) {
                Text(text = bannerErrors.joinToString("\n"), color = colors.destructive, fontSize = 12.sp)
            }
        }

        // 1. Virtual NIC (TUN) & Dual-Mode Takeover Card
        NetworkSectionTitle("虚拟网卡与出口接管")
        CardShell {
            Column(
                verticalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(14.dp),
            ) {
                if (rootKernelAvailable) {
                    Column(
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            text = "接管模式（支持双模式随时切换）",
                            color = colors.mutedForeground,
                            fontSize = 11.5.sp,
                        )
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            NetworkChipButton(
                                text = "Root 透明（免占 VPN）",
                                primary = !targetIsEmbeddedVpn,
                                enabled = busyAction.isEmpty(),
                                onClick = {
                                    if (targetIsEmbeddedVpn) {
                                        switchTakeoverMode(NetworkTakeoverMode.ROOT_TRANSPARENT)
                                    }
                                },
                                modifier = Modifier.weight(1f),
                            )
                            NetworkChipButton(
                                text = "系统 VPN（AstmoraVpn）",
                                primary = targetIsEmbeddedVpn,
                                enabled = busyAction.isEmpty(),
                                onClick = {
                                    if (!targetIsEmbeddedVpn) {
                                        switchTakeoverMode(NetworkTakeoverMode.SYSTEM_VPN)
                                    }
                                },
                                modifier = Modifier.weight(1f),
                            )
                        }
                    }
                    NetworkThinDivider(colors)
                }

                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Column(
                        verticalArrangement = Arrangement.spacedBy(3.dp),
                        modifier = Modifier.weight(1f),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Text(
                                text = if (targetIsEmbeddedVpn) "系统 VPN 接管" else "虚拟网卡 (TUN)",
                                color = colors.foreground,
                                fontSize = 14.sp,
                                fontWeight = FontWeight.Medium,
                            )
                            NetworkStatusPill(
                                text = if (tunRunning) {
                                    if (targetIsEmbeddedVpn) {
                                        "系统 VPN · ${tun?.interfaceName?.ifBlank { "tun0" }}"
                                    } else {
                                        "运行中 · ${tun?.interfaceName?.ifBlank { "astmora0" }}"
                                    }
                                } else {
                                    "未开启"
                                },
                                active = tunRunning,
                            )
                        }
                        Text(
                            text = if (tun != null && tun.running) {
                                val boundAddrText = if (meshIp.isNotBlank()) "$meshIp/24" else tun.cidr
                                if (targetIsEmbeddedVpn) {
                                    val exitTraffic = networkStatus?.tunExitTraffic
                                    val exitLabel = networkStatus?.effectiveExitNodeName?.ifBlank { null }
                                    buildString {
                                        append("已绑定 $boundAddrText · 同组 ${tun.peerCount} 台")
                                        if (exitLabel != null) {
                                            append(" · 出口 $exitLabel")
                                        } else {
                                            // Same failure mode as the Root row: with no effective
                                            // exit node the tunnel rejects foreign traffic, so the
                                            // user has to be told instead of silently losing 外网.
                                            append(" · 没有生效的出口节点，外网已阻断")
                                        }
                                        if (exitTraffic != null) {
                                            append(" · 活跃 ${exitTraffic.activeConnections} · ↑${formatNetworkBytes(exitTraffic.bytesTx)} / ↓${formatNetworkBytes(exitTraffic.bytesRx)}")
                                        }
                                    }
                                } else {
                                    "已绑定 $boundAddrText · 同组路由 ${tun.peerCount} 台 · ↑${formatNetworkBytes(tun.txBytes)} / ↓${formatNetworkBytes(tun.rxBytes)}"
                                }
                            } else if (targetIsEmbeddedVpn) {
                                "Android 系统 VPN 模式：同时接管 10.123.45.x 组网互通 + 智能分流出口（外网自动走出口节点，国内与局域网直连）。"
                            } else {
                                "Root 虚拟网卡（不占系统 VPN 槽位）：开启后可直接用 10.123.45.x 互访，搭配下方「Root 透明出口」可全机分流走出口。"
                            },
                            color = colors.mutedForeground,
                            fontSize = 11.5.sp,
                            lineHeight = 16.sp,
                        )
                    }
                    WorkbenchSwitch(
                        checked = tunRunning,
                        enabled = targetIsLocalKernel && meshReady && meshIp.isNotBlank() && busyAction.isEmpty(),
                        onCheckedChange = { wantEnable ->
                            if (targetIsEmbeddedVpn) {
                                if (wantEnable) {
                                    val mtu = (tun?.mtu ?: 1380).coerceIn(576, 1500)
                                    val prepIntent = runCatching { VpnService.prepare(context) }.getOrNull()
                                    if (prepIntent != null) {
                                        pendingVpnStartIp = meshIp
                                        pendingVpnStartMtu = mtu
                                        errorMsg = ""
                                        vpnConsentLauncher.launch(prepIntent)
                                    } else {
                                        startEmbeddedVpnNow(meshIp, mtu)
                                    }
                                } else {
                                    scope.launch {
                                        busyAction = "tun"
                                        errorMsg = ""
                                        AstmoraVpnService.stopAndAwait(context).fold(
                                            onSuccess = { snap ->
                                                meshStatus = meshStatus?.copy(tun = snap)
                                                noticeMsg = "已关闭虚拟网卡 (TUN)"
                                                refreshAll(silent = true)
                                            },
                                            onFailure = { err ->
                                                errorMsg = err.message ?: "关闭虚拟网卡失败"
                                            },
                                        )
                                        busyAction = ""
                                    }
                                }
                                return@WorkbenchSwitch
                            }

                            val base = targetBaseUrl.ifBlank { return@WorkbenchSwitch }
                            scope.launch {
                                busyAction = "tun"
                                errorMsg = ""
                                MeshNetworkClient.setTunEnabled(base, wantEnable).fold(
                                    onSuccess = { snap ->
                                        meshStatus = meshStatus?.copy(tun = snap)
                                        noticeMsg = if (snap.running) {
                                            "已开启虚拟网卡 ${snap.interfaceName}（${snap.meshIp.ifBlank { meshIp }}/24）"
                                        } else {
                                            "已关闭虚拟网卡 (TUN)"
                                        }
                                        refreshAll(silent = true)
                                    },
                                    onFailure = { err ->
                                        errorMsg = err.message ?: if (wantEnable) "开启虚拟网卡失败" else "关闭虚拟网卡失败"
                                    },
                                )
                                busyAction = ""
                            }
                        },
                    )
                }

                if (!targetIsEmbeddedVpn && targetIsLocalKernel && localKernelRunning) {
                    NetworkThinDivider(colors)
                    val tunExitActive = networkStatus?.tunExitActive == true
                    val tunExitTraffic = networkStatus?.tunExitTraffic
                    NetworkToggleRow(
                        title = "Root 透明出口接管（免占 VPN 槽位）",
                        subtitle = if (tunExitActive && networkStatus?.effectiveExitNodeId.isNullOrBlank()) {
                            val reason = networkStatus?.lastError?.takeIf { it.isNotBlank() }
                            if (reason != null) {
                                "透明出口已开启，但没有生效的出口节点，外网已阻断：$reason"
                            } else {
                                "透明出口已开启，但没有生效的出口节点，外网已阻断（国内与局域网仍直连）"
                            }
                        } else if (tunExitActive) {
                            "已接管手机 App 外网流量（智能分流 + 防污染 DNS）· 活跃 ${tunExitTraffic?.activeConnections ?: 0} · ↑${formatNetworkBytes(tunExitTraffic?.bytesTx ?: 0)} / ↓${formatNetworkBytes(tunExitTraffic?.bytesRx ?: 0)}"
                        } else {
                            "不占 Android VPN 槽位，通过 Root 策略路由自动接管浏览器/App 外网流量走出口节点（国内与局域网直连）"
                        },
                        checked = cfg?.tunExitEnabled == true,
                        enabled = cfg != null && meshReady && meshIp.isNotBlank() && busyAction.isEmpty(),
                        onCheckedChange = { enabled ->
                            val base = targetBaseUrl.ifBlank { return@NetworkToggleRow }
                            scope.launch {
                                busyAction = "tun_exit"
                                errorMsg = ""
                                if (enabled && AstmoraVpnService.stateFlow.value.running) {
                                    AstmoraVpnService.stopAndAwait(context)
                                }
                                MeshNetworkClient.updateExitConfig(
                                    base,
                                    buildJsonObject { put("tun_exit_enabled", enabled) },
                                ).fold(
                                    onSuccess = { next ->
                                        applyNetworkSnapshot(next)
                                        noticeMsg = if (enabled) {
                                            "已开启 Root 透明出口接管（免占 VPN 槽位）"
                                        } else {
                                            "已关闭 Root 透明出口接管"
                                        }
                                        refreshAll(silent = true)
                                    },
                                    onFailure = { err ->
                                        errorMsg = err.message ?: "切换 Root 透明出口失败"
                                        refreshAll(silent = true)
                                    },
                                )
                                busyAction = ""
                            }
                        },
                    )
                    val tunExitErr = networkStatus?.tunExitError.orEmpty()
                    if (tunExitErr.isNotBlank() && !tunExitActive) {
                        Text(
                            text = "Root 透明出口提示：$tunExitErr",
                            color = colors.statusWarning,
                            fontSize = 11.5.sp,
                        )
                    }
                } else if (targetIsEmbeddedVpn) {
                    NetworkThinDivider(colors)
                    val activeAllowed = vpnState.allowedPackages
                    val hasPendingApply = tunRunning && activeAllowed != capturePackages
                    Column(
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text(
                                text = "按应用精准抓包（免 Root · 仅接管指定包）",
                                color = colors.foreground,
                                fontSize = 13.sp,
                                fontWeight = FontWeight.Medium,
                                modifier = Modifier.weight(1f),
                            )
                            NetworkStatusPill(
                                text = if (capturePackages.isEmpty()) "整机模式" else "仅抓 ${capturePackages.size} 个应用",
                                active = capturePackages.isNotEmpty(),
                            )
                        }
                        Text(
                            text = if (capturePackages.isEmpty()) {
                                "留空为整机 Mesh VPN；添加目标包名后，系统 VPN 仅接管这些应用的流量直连 net-studio 出口（不挂 http_proxy，不干扰手机上其他应用）。"
                            } else {
                                "仅将下方应用流量送入 Mesh 出口（Astmora 自身与其余应用直连）。若目标接口在国内，记得同时关闭「绕过国内 IP」。"
                            },
                            color = colors.mutedForeground,
                            fontSize = 11.5.sp,
                            lineHeight = 16.sp,
                        )
                        if (capturePackages.isNotEmpty()) {
                            FlowRow(
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                capturePackages.forEach { pkg ->
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(6.dp))
                                            .background(colors.brand.copy(alpha = 0.14f))
                                            .border(1.dp, colors.brand.copy(alpha = 0.35f), RoundedCornerShape(6.dp))
                                            .clickable(enabled = busyAction.isEmpty()) {
                                                updateCapturePackages(capturePackages.filterNot { it == pkg })
                                            }
                                            .padding(horizontal = 8.dp, vertical = 4.dp),
                                    ) {
                                        Text(
                                            text = pkg,
                                            color = colors.brandBright,
                                            fontSize = 11.sp,
                                            fontFamily = FontFamily.Monospace,
                                        )
                                        Text(
                                            text = "×",
                                            color = colors.brandBright,
                                            fontSize = 12.sp,
                                            fontWeight = FontWeight.Bold,
                                        )
                                    }
                                }
                            }
                        }
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            NetworkCompactInput(
                                value = capturePkgDraft,
                                onValueChange = { capturePkgDraft = it },
                                placeholder = "输入包名（如 com.datalink.miyi）",
                                modifier = Modifier.weight(1f),
                            )
                            NetworkChipButton(
                                text = "添加",
                                enabled = busyAction.isEmpty() && capturePkgDraft.trim().isNotEmpty(),
                                onClick = {
                                    val candidate = capturePkgDraft.trim()
                                    if (candidate == context.packageName) {
                                        errorMsg = "不能将 Astmora 自身加入抓包白名单（防止 VPN 路由环路）"
                                        return@NetworkChipButton
                                    }
                                    val normalized = normalizeVpnAllowedPackages(listOf(candidate), context.packageName)
                                    if (normalized.isEmpty()) {
                                        errorMsg = "包名格式无效：$candidate"
                                        return@NetworkChipButton
                                    }
                                    errorMsg = ""
                                    updateCapturePackages(capturePackages + normalized)
                                    capturePkgDraft = ""
                                },
                            )
                            NetworkChipButton(
                                text = "选应用",
                                enabled = busyAction.isEmpty(),
                                onClick = {
                                    capturePickerQuery = ""
                                    capturePickerOpen = true
                                    loadInstalledLaunchableApps()
                                },
                            )
                        }
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            if (capturePackages.isNotEmpty()) {
                                NetworkChipButton(
                                    text = "清空（恢复整机）",
                                    enabled = busyAction.isEmpty(),
                                    onClick = { updateCapturePackages(emptyList()) },
                                )
                            }
                            if (capturePackages.isNotEmpty() && cfg?.bypassChinaIps == true) {
                                NetworkChipButton(
                                    text = "关闭国内绕过（抓国内接口）",
                                    enabled = busyAction.isEmpty(),
                                    onClick = {
                                        applyExitPatch(
                                            patch = buildJsonObject { put("bypass_china_ips", false) },
                                            successMsg = "已关闭国内 IP 绕过（国内测试接口也会进入 Mesh 抓包）",
                                        )
                                    },
                                )
                            }
                            if (hasPendingApply && meshReady && meshIp.isNotBlank()) {
                                NetworkChipButton(
                                    text = if (busyAction == "tun") "重建中…" else "立即应用白名单",
                                    primary = true,
                                    enabled = busyAction.isEmpty(),
                                    onClick = {
                                        val mtu = (tun?.mtu ?: 1380).coerceIn(576, 1500)
                                        startEmbeddedVpnNow(meshIp, mtu, capturePackages)
                                    },
                                )
                            }
                        }
                    }
                    if (!meshReady) {
                        Text(
                            text = "系统 VPN 模式使用独立内置组网引擎（避免与 Root 进程形成路由环路）。若尚未接入组网，请先在「设备与远程操控」加入同组后再开启开关。",
                            color = colors.statusWarning,
                            fontSize = 11.5.sp,
                            lineHeight = 16.sp,
                        )
                    }
                }

                if (!targetIsEmbeddedVpn && !localKernelRunning && localKernelInstalled) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            text = "手机本机内核未运行，启动后即可开启虚拟网卡 (TUN)。",
                            color = colors.statusWarning,
                            fontSize = 11.5.sp,
                            modifier = Modifier.weight(1f),
                        )
                        NetworkChipButton(
                            text = if (busyAction == "start_kernel") "启动中…" else "启动本机内核",
                            enabled = busyAction.isEmpty(),
                            onClick = {
                                scope.launch {
                                    busyAction = "start_kernel"
                                    errorMsg = ""
                                    LocalRootServerController.start().fold(
                                        onSuccess = {
                                            noticeMsg = "本机内核已启动"
                                            refreshAll(silent = false)
                                        },
                                        onFailure = { err ->
                                            errorMsg = err.message ?: "启动本机内核失败"
                                        },
                                    )
                                    busyAction = ""
                                }
                            },
                        )
                    }
                } else if (targetIsLocalKernel && !targetIsEmbeddedVpn && meshReady && meshIp.isBlank()) {
                    Column(
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            text = "当前手机本机 chroot 内核版本较旧（尚未包含虚拟 IP / TUN 支持），升级内核后即可开启虚拟网卡。",
                            color = colors.statusWarning,
                            fontSize = 11.5.sp,
                        )
                        if (localKernelRunning) {
                            NetworkChipButton(
                                text = if (busyAction == "upgrade_kernel") "正在更新内核…" else "一键更新手机本机内核",
                                enabled = busyAction.isEmpty(),
                                onClick = {
                                    scope.launch {
                                        busyAction = "upgrade_kernel"
                                        errorMsg = ""
                                        noticeMsg = "正在从发布中心下载最新 ARM64 内核…"
                                        LocalRootServerController.upgradeBinaryFromReleases(
                                            context = context,
                                            onStatus = { msg -> noticeMsg = msg },
                                        ).fold(
                                            onSuccess = { (ver, _) ->
                                                noticeMsg = "手机本机内核已升级到 $ver，正在刷新状态…"
                                                refreshAll(silent = false)
                                            },
                                            onFailure = { err ->
                                                noticeMsg = ""
                                                errorMsg = err.message ?: "更新本机内核失败"
                                            },
                                        )
                                        busyAction = ""
                                    }
                                },
                            )
                        }
                    }
                } else if (!targetIsLocalKernel) {
                    Text(
                        text = "手机端虚拟网卡 (TUN) 需要本机 Root（KernelSU / APatch chroot）内核支持。",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                    )
                }

                if (meshIp.isNotBlank()) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text(
                            text = "组网 IP",
                            color = colors.mutedForeground,
                            fontSize = 11.5.sp,
                        )
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                            modifier = Modifier
                                .clip(RoundedCornerShape(6.dp))
                                .background(colors.brand.copy(alpha = 0.12f))
                                .clickable { copyText("虚拟组网 IP", meshIp) }
                                .padding(horizontal = 8.dp, vertical = 4.dp),
                        ) {
                            Text(
                                text = meshIp,
                                color = colors.brandBright,
                                fontSize = 12.sp,
                                fontFamily = FontFamily.Monospace,
                                fontWeight = FontWeight.Medium,
                            )
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_copy),
                                contentDescription = "复制 IP",
                                tint = colors.brandBright,
                                modifier = Modifier.size(12.dp),
                            )
                        }
                    }
                }

                val tunErr = tun?.lastError.orEmpty()
                if (tunErr.isNotBlank() && !tunRunning) {
                    Text(
                        text = "上次启动提示：$tunErr",
                        color = colors.statusWarning,
                        fontSize = 11.5.sp,
                    )
                }
            }
        }

        // 2. Exit Proxy & Mixed Proxy Card
        NetworkSectionTitle("出口代理与本地混合代理")
        CardShell {
            Column(
                verticalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(14.dp),
            ) {
                NetworkToggleRow(
                    title = "本地混合代理 (SOCKS5 + HTTP)",
                    subtitle = if (networkStatus?.proxyActive == true) {
                        "活跃 ${networkStatus?.proxyTraffic?.activeConnections ?: 0} · ↑${formatNetworkBytes(networkStatus?.proxyTraffic?.bytesTx ?: 0)} / ↓${formatNetworkBytes(networkStatus?.proxyTraffic?.bytesRx ?: 0)}"
                    } else {
                        "免 root / 免 TUN，单端口同时支持 SOCKS5 防污染解析与 HTTP 代理"
                    },
                    checked = cfg?.exitProxyEnabled == true,
                    enabled = cfg != null && busyAction.isEmpty(),
                    onCheckedChange = { enabled ->
                        applyExitPatch(
                            buildJsonObject { put("exit_proxy_enabled", enabled) },
                            if (enabled) "已开启本地混合代理" else "已关闭本地混合代理",
                        )
                    },
                )

                if (networkStatus?.proxyActive == true && proxyHostPort.isNotBlank()) {
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        val socksUrl = "socks5h://$proxyHostPort"
                        val httpUrl = "http://$proxyHostPort"
                        val exportCmd = "export HTTP_PROXY=$httpUrl HTTPS_PROXY=$httpUrl ALL_PROXY=$socksUrl"
                        NetworkCopyPill(label = socksUrl, onClick = { copyText("SOCKS5 地址", socksUrl) })
                        NetworkCopyPill(label = httpUrl, onClick = { copyText("HTTP 地址", httpUrl) })
                        NetworkCopyPill(label = "复制 export 命令", onClick = { copyText("终端代理命令", exportCmd) })
                    }
                }

                NetworkThinDivider(colors)

                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = "监听端口",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                    )
                    NetworkCompactInput(
                        value = proxyPortDraft,
                        onValueChange = {
                            proxyPortDraft = it.filter { ch -> ch.isDigit() }.take(5)
                            proxyDraftDirty = true
                        },
                        placeholder = "10890",
                        modifier = Modifier.width(86.dp),
                    )
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .weight(1f)
                            .clickable {
                                proxyLanShare = !proxyLanShare
                                proxyDraftDirty = true
                            },
                    ) {
                        Text(
                            text = if (proxyLanShare) "局域网共享 (0.0.0.0)" else "仅本机 (127.0.0.1)",
                            color = colors.foreground,
                            fontSize = 12.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    NetworkChipButton(
                        text = "保存",
                        primary = true,
                        enabled = cfg != null && busyAction.isEmpty(),
                        onClick = {
                            val port = proxyPortDraft.trim().toIntOrNull()?.takeIf { it in 0..65535 } ?: 10890
                            val bind = if (proxyLanShare) "0.0.0.0" else "127.0.0.1"
                            applyExitPatch(
                                buildJsonObject {
                                    put("exit_proxy_port", port)
                                    put("exit_proxy_bind", bind)
                                },
                                "已更新代理监听（$bind:$port）",
                                syncProxy = true,
                            )
                        },
                    )
                }

                NetworkThinDivider(colors)

                NetworkToggleRow(
                    title = "本机提供出口服务",
                    subtitle = "允许同组其他设备经本机网络访问外网",
                    checked = cfg?.advertiseExit == true,
                    enabled = cfg != null && busyAction.isEmpty(),
                    onCheckedChange = { enabled ->
                        applyExitPatch(
                            buildJsonObject { put("advertise_exit", enabled) },
                            if (enabled) "已开启本机出口服务" else "已关闭本机出口服务",
                        )
                    },
                )

                NetworkThinDivider(colors)

                NetworkToggleRow(
                    title = "自动选择最佳出口",
                    subtitle = "未指定固定出口节点时自动挑选在线出口",
                    checked = cfg?.autoSelectExit == true,
                    enabled = cfg != null && busyAction.isEmpty(),
                    onCheckedChange = { enabled ->
                        applyExitPatch(
                            buildJsonObject { put("auto_select_exit", enabled) },
                            if (enabled) "已开启自动选择出口" else "已关闭自动选择出口",
                        )
                    },
                )

                NetworkThinDivider(colors)

                NetworkToggleRow(
                    title = "健康度故障转移",
                    subtitle = "周期探测首选出口，连续失败或 RTT 持续超 ${cfg?.exitRttThresholdMs ?: 1500L}ms 才降级到其他在线出口",
                    checked = cfg?.exitHealthFailover == true,
                    enabled = cfg != null && busyAction.isEmpty() && cfg?.autoSelectExit == true,
                    onCheckedChange = { enabled ->
                        applyExitPatch(
                            buildJsonObject { put("exit_health_failover", enabled) },
                            if (enabled) "已开启健康度故障转移" else "已关闭健康度故障转移",
                        )
                    },
                )
            }
        }

        // 3. Available Exit Nodes
        NetworkSectionTitle("出口与组网节点（${onlineCandidates.size} 在线）")
        CardShell {
            Column(
                verticalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(14.dp),
            ) {
                if (exitHealth.degraded) {
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(
                            text = "首选出口节点已降级 · 当前出口：${networkStatus?.effectiveExitNodeName?.ifBlank { "无" } ?: "无"}",
                            color = colors.destructive,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        if (exitHealth.degradedReason.isNotBlank()) {
                            Text(
                                text = exitHealth.degradedReason,
                                color = colors.mutedForeground,
                                fontSize = 11.sp,
                            )
                        }
                        Text(
                            text = "冷却 ${exitHealth.cooldownSecs}s 且连续 ${exitHealth.recoverGoodProbes} 次探测正常后自动恢复首选节点",
                            color = colors.mutedForeground,
                            fontSize = 10.5.sp,
                        )
                    }
                    NetworkThinDivider(colors)
                } else if (pinnedExitMismatch) {
                    Text(
                        text = "固定首选出口与当前生效出口不一致（当前：${networkStatus?.effectiveExitNodeName?.ifBlank { "无" } ?: "无"}）",
                        color = colors.destructive,
                        fontSize = 12.sp,
                    )
                    NetworkThinDivider(colors)
                }
                if (onlineCandidates.isEmpty()) {
                    Text(
                        text = "当前暂无在线组网节点",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                    )
                } else {
                    onlineCandidates.forEachIndexed { idx, node ->
                        if (idx > 0) NetworkThinDivider(colors)
                        val isPinnedExit = cfg?.exitNodeId == node.nodeId
                        val isActiveExit = node.active
                        val isPinnedDegraded = isPinnedExit && !isActiveExit
                        val ping = pingResults[node.nodeId]
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Box(
                                modifier = Modifier
                                    .size(7.dp)
                                    .clip(CircleShape)
                                    .background(
                                        when {
                                            isActiveExit -> colors.statusOnline
                                            isPinnedDegraded -> colors.statusWarning
                                            else -> colors.brandBright
                                        },
                                    ),
                            )
                            Column(
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                                modifier = Modifier.weight(1f),
                            ) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    Text(
                                        text = node.name,
                                        color = colors.foreground,
                                        fontSize = 13.5.sp,
                                        fontWeight = FontWeight.Medium,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                    if (node.meshIp.isNotBlank()) {
                                        Box(
                                            modifier = Modifier
                                                .clip(RoundedCornerShape(4.dp))
                                                .background(colors.brandBright.copy(alpha = 0.14f))
                                                .clickable { copyText("组网 IP", node.meshIp) }
                                                .padding(horizontal = 5.dp, vertical = 1.dp),
                                        ) {
                                            Text(
                                                text = node.meshIp,
                                                color = colors.brandBright,
                                                fontSize = 10.sp,
                                                fontFamily = FontFamily.Monospace,
                                            )
                                        }
                                    }
                                    if (node.advertiseExit) {
                                        NetworkStatusPill(text = "可作出口", active = true)
                                    }
                                    if (isActiveExit) {
                                        NetworkStatusPill(text = "当前出口", active = true)
                                    } else if (isPinnedDegraded) {
                                        NetworkStatusPill(text = "已固定(降级)", active = false, warning = true)
                                    }
                                }
                                Text(
                                    text = buildString {
                                        append(listOf(node.os, node.arch).filter { it.isNotBlank() }.joinToString("/").ifBlank { "节点" })
                                        if (ping != null) append(" · ${ping.pathLabel} ${ping.rttMs}ms")
                                        val health = exitHealthByNode[node.nodeId]
                                        if (health != null) {
                                            append(
                                                if (health.ok) {
                                                    if (health.hasRtt) " · 探测 ${health.rttMs}ms" else " · 探测正常"
                                                } else {
                                                    " · 探测失败"
                                                },
                                            )
                                        }
                                        if (node.advertiseRoutes.isNotEmpty()) {
                                            append(" · 子网 ${node.advertiseRoutes.joinToString(",")}")
                                        }
                                    },
                                    color = colors.mutedForeground,
                                    fontSize = 11.sp,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            NetworkChipButton(
                                text = if (pingingNodeId == node.nodeId) "…" else "测速",
                                enabled = pingingNodeId.isEmpty() && targetBaseUrl.isNotBlank(),
                                onClick = {
                                    val base = targetBaseUrl
                                    scope.launch {
                                        pingingNodeId = node.nodeId
                                        LocalMeshClient.pingNode(base, node.nodeId).fold(
                                            onSuccess = { res ->
                                                pingResults = pingResults + (node.nodeId to res)
                                            },
                                            onFailure = { err ->
                                                errorMsg = err.message ?: "测速失败"
                                            },
                                        )
                                        pingingNodeId = ""
                                    }
                                },
                            )
                            if (node.advertiseExit || isPinnedExit || isActiveExit) {
                                NetworkChipButton(
                                    text = if (isPinnedExit) "取消" else "设为出口",
                                    primary = !isPinnedExit && !isActiveExit,
                                    enabled = busyAction.isEmpty(),
                                    onClick = {
                                        val patch = if (isPinnedExit) {
                                            buildJsonObject {
                                                put("exit_node_id", JsonNull)
                                                put("auto_select_exit", true)
                                            }
                                        } else {
                                            buildJsonObject {
                                                put("exit_node_id", node.nodeId)
                                                if (cfg?.exitProxyEnabled != true && cfg?.tunExitEnabled != true && !targetIsEmbeddedVpn) {
                                                    put("exit_proxy_enabled", true)
                                                }
                                            }
                                        }
                                        applyExitPatch(
                                            patch,
                                            if (isPinnedExit) "已取消固定出口节点，恢复自动选择" else "已将「${node.name}」设为出口节点",
                                        )
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }

        // 4. Subnet Routes & Bypass Rules
        NetworkSectionTitle("子网路由与分流")
        CardShell {
            Column(
                verticalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(14.dp),
            ) {
                NetworkToggleRow(
                    title = "接受远端子网路由",
                    subtitle = if (activeRemoteSubnets.isNotEmpty()) {
                        "已接入 ${activeRemoteSubnets.size} 条远端内网子网"
                    } else {
                        "自动接通同组设备宣告的局域网段"
                    },
                    checked = cfg?.acceptRoutes == true,
                    enabled = cfg != null && busyAction.isEmpty(),
                    onCheckedChange = { enabled ->
                        applyExitPatch(
                            buildJsonObject { put("accept_routes", enabled) },
                            if (enabled) "已开启接受远端子网路由" else "已关闭接受远端子网路由",
                        )
                    },
                )
                NetworkThinDivider(colors)
                NetworkToggleRow(
                    title = "允许他端经本机跳板访内网",
                    subtitle = "允许同组节点通过本机访问所在局域网服务",
                    checked = cfg?.allowJumpLan == true,
                    enabled = cfg != null && busyAction.isEmpty(),
                    onCheckedChange = { enabled ->
                        applyExitPatch(
                            buildJsonObject { put("allow_jump_lan", enabled) },
                            if (enabled) "已允许内网跳板访问" else "已关闭内网跳板访问",
                        )
                    },
                )
                NetworkThinDivider(colors)
                NetworkToggleRow(
                    title = "绕过局域网与回环地址",
                    subtitle = "10.0.0.0/8、172.16.0.0/12、192.168.0.0/16 直连不走出口",
                    checked = cfg?.bypassLan == true,
                    enabled = cfg != null && busyAction.isEmpty(),
                    onCheckedChange = { enabled ->
                        applyExitPatch(
                            buildJsonObject { put("bypass_lan", enabled) },
                            if (enabled) "已开启局域网直连绕过" else "已关闭局域网直连绕过",
                        )
                    },
                )
                NetworkThinDivider(colors)
                NetworkToggleRow(
                    title = "绕过中国大陆 IP",
                    subtitle = "国内目标直连，减少绕行延迟",
                    checked = cfg?.bypassChinaIps == true,
                    enabled = cfg != null && busyAction.isEmpty(),
                    onCheckedChange = { enabled ->
                        applyExitPatch(
                            buildJsonObject { put("bypass_china_ips", enabled) },
                            if (enabled) "已开启大陆 IP 直连绕过" else "已关闭大陆 IP 直连绕过",
                        )
                    },
                )

                // Advertise local physical / manual subnets
                val physicalSubnets = networkStatus?.localPhysicalSubnets.orEmpty()
                val advertisedRoutes = cfg?.advertiseRoutes.orEmpty()
                val allSubnets = remember(physicalSubnets, advertisedRoutes) {
                    (physicalSubnets + advertisedRoutes).distinct()
                }
                NetworkThinDivider(colors)
                Text(
                    text = "宣告本机子网（点击切换）",
                    color = colors.mutedForeground,
                    fontSize = 11.5.sp,
                )
                if (allSubnets.isNotEmpty()) {
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        allSubnets.forEach { cidr ->
                            val advertised = advertisedRoutes.contains(cidr)
                            Box(
                                modifier = Modifier
                                    .clip(RoundedCornerShape(6.dp))
                                    .background(
                                        if (advertised) colors.brand.copy(alpha = 0.16f) else colors.muted,
                                    )
                                    .border(
                                        1.dp,
                                        if (advertised) colors.brand.copy(alpha = 0.45f) else colors.border,
                                        RoundedCornerShape(6.dp),
                                    )
                                    .clickable(enabled = busyAction.isEmpty()) {
                                        val next = if (advertised) {
                                            advertisedRoutes.filterNot { it == cidr }
                                        } else {
                                            advertisedRoutes + cidr
                                        }
                                        applyExitPatch(
                                            buildJsonObject {
                                                put("advertise_routes", buildJsonArray { next.forEach { add(JsonPrimitive(it)) } })
                                            },
                                            if (advertised) "已停止宣告 $cidr" else "已宣告子网 $cidr",
                                        )
                                    }
                                    .padding(horizontal = 8.dp, vertical = 5.dp),
                            ) {
                                Text(
                                    text = if (advertised) "✓ $cidr" else "+ $cidr",
                                    color = if (advertised) colors.brandBright else colors.foreground,
                                    fontSize = 11.5.sp,
                                    fontFamily = FontFamily.Monospace,
                                )
                            }
                        }
                    }
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    NetworkCompactInput(
                        value = manualSubnetInput,
                        onValueChange = { manualSubnetInput = it },
                        placeholder = "手动添加子网，如 192.168.31.0/24",
                        modifier = Modifier.weight(1f),
                    )
                    NetworkChipButton(
                        text = "宣告",
                        enabled = manualSubnetInput.trim().isNotEmpty() && busyAction.isEmpty(),
                        onClick = {
                            val cidr = manualSubnetInput.trim()
                            if (cidr.isEmpty() || advertisedRoutes.contains(cidr)) {
                                manualSubnetInput = ""
                                return@NetworkChipButton
                            }
                            val next = advertisedRoutes + cidr
                            manualSubnetInput = ""
                            applyExitPatch(
                                buildJsonObject {
                                    put("advertise_routes", buildJsonArray { next.forEach { add(JsonPrimitive(it)) } })
                                },
                                "已宣告本机子网 $cidr",
                            )
                        },
                    )
                }

                if (activeRemoteSubnets.isNotEmpty()) {
                    NetworkThinDivider(colors)
                    Text(
                        text = "已接入远端子网",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                    )
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        activeRemoteSubnets.forEach { route ->
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Text(
                                    text = route.cidr,
                                    color = colors.foreground,
                                    fontSize = 12.sp,
                                    fontFamily = FontFamily.Monospace,
                                )
                                Text(
                                    text = "经 ${route.nodeName}",
                                    color = colors.mutedForeground,
                                    fontSize = 11.5.sp,
                                )
                            }
                        }
                    }
                }

                // Custom exclude routes collapsible
                NetworkThinDivider(colors)
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable { excludeExpanded = !excludeExpanded },
                ) {
                    Text(
                        text = "自定义直连分流规则（${cfg?.excludeRoutes?.size ?: 0} 条）",
                        color = colors.foreground,
                        fontSize = 12.5.sp,
                    )
                    Text(
                        text = if (excludeExpanded) "收起" else "编辑",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                    )
                }
                if (excludeExpanded) {
                    BasicTextField(
                        value = excludeDraft,
                        onValueChange = { excludeDraft = it },
                        textStyle = TextStyle(
                            color = colors.foreground,
                            fontSize = 12.sp,
                            fontFamily = FontFamily.Monospace,
                            lineHeight = 17.sp,
                        ),
                        cursorBrush = SolidColor(colors.brand),
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(84.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .background(colors.input)
                            .border(1.dp, colors.border, RoundedCornerShape(8.dp))
                            .padding(8.dp),
                        decorationBox = { inner ->
                            if (excludeDraft.isEmpty()) {
                                Text(
                                    text = "每行一条 CIDR 或域名后缀，如 10.20.0.0/16 或 .corp.local",
                                    color = colors.mutedForeground,
                                    fontSize = 11.5.sp,
                                )
                            }
                            inner()
                        },
                    )
                    Row(
                        horizontalArrangement = Arrangement.End,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        NetworkChipButton(
                            text = "保存分流规则",
                            primary = true,
                            enabled = busyAction.isEmpty(),
                            onClick = {
                                val list = excludeDraft
                                    .split('\n')
                                    .map { it.trim() }
                                    .filter { it.isNotEmpty() }
                                applyExitPatch(
                                    buildJsonObject {
                                        put("exclude_routes", buildJsonArray { list.forEach { add(JsonPrimitive(it)) } })
                                    },
                                    "已保存直连分流规则（${list.size} 条）",
                                    syncExclude = true,
                                )
                            },
                        )
                    }
                }
            }
        }

        // 5. Jump Rules & TCP Port Forwarding
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 2.dp),
        ) {
            Text(
                text = "内网跳板与端口转发（${networkStatus?.jumpRules?.size ?: 0}）",
                color = colors.mutedForeground,
                fontSize = 12.sp,
                fontWeight = FontWeight.Medium,
            )
            NetworkChipButton(
                text = if (jumpFormOpen) "取消" else "+ 新建规则",
                primary = !jumpFormOpen,
                enabled = onlineCandidates.isNotEmpty() || jumpFormOpen,
                onClick = {
                    jumpFormOpen = !jumpFormOpen
                    probeSummary = ""
                },
            )
        }

        if (jumpFormOpen) {
            CardShell {
                Column(
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(14.dp),
                ) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        NetworkSegmentChip(
                            label = "TCP 端口转发",
                            selected = jumpKind == "tcp_forward",
                            onClick = { jumpKind = "tcp_forward" },
                            modifier = Modifier.weight(1f),
                        )
                        NetworkSegmentChip(
                            label = "定向跳板代理",
                            selected = jumpKind == "proxy",
                            onClick = { jumpKind = "proxy" },
                            modifier = Modifier.weight(1f),
                        )
                    }

                    Text(text = "选择跳板节点", color = colors.mutedForeground, fontSize = 11.5.sp)
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        onlineCandidates.forEach { node ->
                            val selected = jumpNodeId == node.nodeId
                            Box(
                                modifier = Modifier
                                    .clip(RoundedCornerShape(6.dp))
                                    .background(if (selected) colors.brand else colors.muted)
                                    .clickable { jumpNodeId = node.nodeId }
                                    .padding(horizontal = 9.dp, vertical = 5.dp),
                            ) {
                                Text(
                                    text = node.name,
                                    color = if (selected) colors.onBrand else colors.foreground,
                                    fontSize = 11.5.sp,
                                    fontWeight = if (selected) FontWeight.Medium else FontWeight.Normal,
                                )
                            }
                        }
                    }

                    NetworkCompactInput(
                        value = jumpName,
                        onValueChange = { jumpName = it },
                        placeholder = "规则名称（可选，例如 办公室 RDP）",
                        modifier = Modifier.fillMaxWidth(),
                    )

                    Row(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        NetworkCompactInput(
                            value = jumpLocalPort,
                            onValueChange = { jumpLocalPort = it.filter { ch -> ch.isDigit() }.take(5) },
                            placeholder = "本地端口 (0=自动)",
                            modifier = Modifier.weight(1f),
                        )
                        NetworkChipButton(
                            text = if (jumpLanShare) "0.0.0.0 共享" else "127.0.0.1 本机",
                            onClick = { jumpLanShare = !jumpLanShare },
                        )
                    }

                    if (jumpKind == "tcp_forward") {
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            ANDROID_TCP_PRESETS.forEach { (label, port) ->
                                Box(
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(6.dp))
                                        .background(colors.muted)
                                        .clickable { jumpRemotePort = port.toString() }
                                        .padding(horizontal = 8.dp, vertical = 4.dp),
                                ) {
                                    Text(
                                        text = label,
                                        color = colors.foreground,
                                        fontSize = 11.sp,
                                        fontFamily = FontFamily.Monospace,
                                    )
                                }
                            }
                        }
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            NetworkCompactInput(
                                value = jumpRemoteHost,
                                onValueChange = { jumpRemoteHost = it },
                                placeholder = "目标地址 (如 127.0.0.1)",
                                modifier = Modifier.weight(1.4f),
                            )
                            NetworkCompactInput(
                                value = jumpRemotePort,
                                onValueChange = { jumpRemotePort = it.filter { ch -> ch.isDigit() }.take(5) },
                                placeholder = "端口",
                                modifier = Modifier.weight(0.6f),
                            )
                        }
                    }

                    if (probeSummary.isNotBlank()) {
                        Text(
                            text = probeSummary,
                            color = colors.statusOnline,
                            fontSize = 11.5.sp,
                        )
                    }

                    Row(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        if (jumpKind == "tcp_forward") {
                            NetworkChipButton(
                                text = if (busyAction == "probe") "探测中…" else "探测连通",
                                enabled = busyAction.isEmpty() && jumpNodeId.isNotBlank(),
                                onClick = {
                                    val port = jumpRemotePort.trim().toIntOrNull()
                                    if (jumpRemoteHost.isBlank() || port == null || port !in 1..65535) {
                                        errorMsg = "请填写有效的目标地址和端口"
                                        return@NetworkChipButton
                                    }
                                    scope.launch {
                                        busyAction = "probe"
                                        errorMsg = ""
                                        probeSummary = ""
                                        MeshNetworkClient.probeTarget(targetBaseUrl, jumpNodeId, jumpRemoteHost, port).fold(
                                            onSuccess = { res ->
                                                probeSummary = "连通成功 · ${res.rttMs} ms" +
                                                    if (res.resolvedAddr.isNotBlank()) "（${res.resolvedAddr}）" else ""
                                            },
                                            onFailure = { err ->
                                                errorMsg = err.message ?: "连通性探测失败"
                                            },
                                        )
                                        busyAction = ""
                                    }
                                },
                            )
                        }
                        Spacer(modifier = Modifier.weight(1f))
                        NetworkChipButton(
                            text = if (busyAction == "create_jump") "创建中…" else "创建并启动",
                            primary = true,
                            enabled = busyAction.isEmpty() && jumpNodeId.isNotBlank(),
                            onClick = {
                                val localPort = jumpLocalPort.trim().toIntOrNull() ?: 0
                                val remotePort = if (jumpKind == "tcp_forward") jumpRemotePort.trim().toIntOrNull() else null
                                if (jumpKind == "tcp_forward" && (jumpRemoteHost.isBlank() || remotePort == null || remotePort !in 1..65535)) {
                                    errorMsg = "TCP 转发必须填写有效的远端地址与端口"
                                    return@NetworkChipButton
                                }
                                val matchedNode = onlineCandidates.firstOrNull { it.nodeId == jumpNodeId }
                                scope.launch {
                                    busyAction = "create_jump"
                                    errorMsg = ""
                                    MeshNetworkClient.createJumpRule(
                                        baseUrl = targetBaseUrl,
                                        name = jumpName.ifBlank { null },
                                        kind = jumpKind,
                                        jumpNodeId = jumpNodeId,
                                        jumpNodeName = matchedNode?.name,
                                        localBind = if (jumpLanShare) "0.0.0.0" else "127.0.0.1",
                                        localPort = localPort,
                                        remoteHost = jumpRemoteHost.ifBlank { null },
                                        remotePort = remotePort,
                                    ).fold(
                                        onSuccess = { next ->
                                            applyNetworkSnapshot(next)
                                            jumpFormOpen = false
                                            jumpName = ""
                                            jumpLocalPort = ""
                                            probeSummary = ""
                                            noticeMsg = "已创建并启动跳板规则"
                                        },
                                        onFailure = { err ->
                                            errorMsg = err.message ?: "创建跳板规则失败"
                                        },
                                    )
                                    busyAction = ""
                                }
                            },
                        )
                    }
                }
            }
        }

        CardShell {
            Column(
                verticalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(14.dp),
            ) {
                val rules = networkStatus?.jumpRules.orEmpty()
                if (rules.isEmpty()) {
                    Text(
                        text = "暂无跳板/端口转发规则，点右上角「+ 新建规则」可把远端 RDP / SSH / Web 服务映射到本地端口。",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                        lineHeight = 17.sp,
                    )
                } else {
                    rules.forEachIndexed { idx, rule ->
                        if (idx > 0) NetworkThinDivider(colors)
                        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Column(
                                    verticalArrangement = Arrangement.spacedBy(2.dp),
                                    modifier = Modifier.weight(1f),
                                ) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    ) {
                                        Text(
                                            text = rule.name,
                                            color = colors.foreground,
                                            fontSize = 13.5.sp,
                                            fontWeight = FontWeight.Medium,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        NetworkStatusPill(
                                            text = if (rule.kind == "proxy") "定向代理" else "TCP",
                                            active = rule.active,
                                        )
                                    }
                                    Text(
                                        text = buildString {
                                            append("经 ${rule.jumpNodeName}")
                                            if (rule.kind == "tcp_forward" && rule.remoteHost.isNotBlank()) {
                                                append(" → ${rule.remoteHost}:${rule.remotePort}")
                                            }
                                            if (rule.active) {
                                                append(" · ↑${formatNetworkBytes(rule.traffic.bytesTx)} / ↓${formatNetworkBytes(rule.traffic.bytesRx)}")
                                            }
                                        },
                                        color = colors.mutedForeground,
                                        fontSize = 11.5.sp,
                                    )
                                }
                                WorkbenchSwitch(
                                    checked = rule.enabled,
                                    enabled = busyAction.isEmpty(),
                                    onCheckedChange = { nextEnabled ->
                                        scope.launch {
                                            busyAction = "rule:${rule.id}"
                                            errorMsg = ""
                                            MeshNetworkClient.toggleJumpRule(targetBaseUrl, rule.id, nextEnabled).fold(
                                                onSuccess = { snap ->
                                                    applyNetworkSnapshot(snap)
                                                    noticeMsg = if (nextEnabled) "已启动跳板规则" else "已暂停跳板规则"
                                                },
                                                onFailure = { err ->
                                                    errorMsg = err.message ?: "切换跳板规则失败"
                                                },
                                            )
                                            busyAction = ""
                                        }
                                    },
                                )
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .size(28.dp)
                                        .clip(RoundedCornerShape(6.dp))
                                        .clickable(enabled = busyAction.isEmpty()) {
                                            scope.launch {
                                                busyAction = "del:${rule.id}"
                                                errorMsg = ""
                                                MeshNetworkClient.deleteJumpRule(targetBaseUrl, rule.id).fold(
                                                    onSuccess = { snap ->
                                                        applyNetworkSnapshot(snap)
                                                        noticeMsg = "已删除跳板规则"
                                                    },
                                                    onFailure = { err ->
                                                        errorMsg = err.message ?: "删除跳板规则失败"
                                                    },
                                                )
                                                busyAction = ""
                                            }
                                        },
                                ) {
                                    Icon(
                                        painter = painterResource(R.drawable.ic_lucide_trash_2),
                                        contentDescription = "删除规则",
                                        tint = colors.destructive,
                                        modifier = Modifier.size(14.dp),
                                    )
                                }
                            }
                            if (rule.boundAddr.isNotBlank()) {
                                val displayAddr = displayNetworkProxyHost(rule.boundAddr)
                                NetworkCopyPill(
                                    label = "本地监听 $displayAddr",
                                    onClick = { copyText("监听地址", displayAddr) },
                                )
                            }
                            if (rule.startError.isNotBlank()) {
                                Text(
                                    text = "错误：${rule.startError}",
                                    color = colors.destructive,
                                    fontSize = 11.sp,
                                )
                            }
                        }
                    }
                }
            }
        }
    }

    if (capturePickerOpen) {
        val q = capturePickerQuery.trim().lowercase(Locale.ROOT)
        val filteredApps = if (q.isEmpty()) {
            installedLaunchableApps
        } else {
            installedLaunchableApps.filter { (pkg, label) ->
                pkg.lowercase(Locale.ROOT).contains(q) || label.lowercase(Locale.ROOT).contains(q)
            }
        }
        AlertDialog(
            onDismissRequest = { capturePickerOpen = false },
            containerColor = colors.card,
            title = {
                Text(
                    text = "选择要抓包的应用（仅选中的走 VPN）",
                    color = colors.foreground,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            },
            text = {
                Column(
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    NetworkCompactInput(
                        value = capturePickerQuery,
                        onValueChange = { capturePickerQuery = it },
                        placeholder = "搜索应用名或包名…",
                        modifier = Modifier.fillMaxWidth(),
                    )
                    Column(
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(max = 320.dp)
                            .verticalScroll(rememberScrollState()),
                    ) {
                        if (filteredApps.isEmpty()) {
                            Text(
                                text = if (installedLaunchableApps.isEmpty()) "正在加载已安装应用…" else "未找到匹配的应用",
                                color = colors.mutedForeground,
                                fontSize = 12.sp,
                                modifier = Modifier.padding(vertical = 12.dp),
                            )
                        } else {
                            filteredApps.forEach { (pkg, label) ->
                                val selected = capturePackages.contains(pkg)
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(7.dp))
                                        .background(if (selected) colors.brand.copy(alpha = 0.14f) else colors.muted.copy(alpha = 0.45f))
                                        .clickable {
                                            val next = if (selected) {
                                                capturePackages.filterNot { it == pkg }
                                            } else {
                                                capturePackages + pkg
                                            }
                                            updateCapturePackages(next)
                                        }
                                        .padding(horizontal = 9.dp, vertical = 7.dp),
                                ) {
                                    Column(modifier = Modifier.weight(1f)) {
                                        Text(
                                            text = label,
                                            color = colors.foreground,
                                            fontSize = 12.5.sp,
                                            fontWeight = FontWeight.Medium,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        Text(
                                            text = pkg,
                                            color = colors.mutedForeground,
                                            fontSize = 10.5.sp,
                                            fontFamily = FontFamily.Monospace,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                    NetworkStatusPill(
                                        text = if (selected) "已选" else "添加",
                                        active = selected,
                                    )
                                }
                            }
                        }
                    }
                }
            },
            confirmButton = {
                SmallButton(label = "完成", enabled = true) { capturePickerOpen = false }
            },
        )
    }

    if (renameDialogOpen) {
        AlertDialog(
            onDismissRequest = { renameDialogOpen = false },
            containerColor = colors.card,
            title = {
                Text(
                    text = "修改设备名称",
                    color = colors.foreground,
                    fontSize = 16.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            },
            text = {
                BasicTextField(
                    value = renameDraft,
                    onValueChange = { if (it.length <= 64) renameDraft = it },
                    singleLine = true,
                    textStyle = TextStyle(color = colors.foreground, fontSize = 14.sp),
                    cursorBrush = SolidColor(colors.brandBright),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(40.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                        .padding(horizontal = 10.dp, vertical = 10.dp),
                )
            },
            confirmButton = {
                SmallButton(
                    label = if (busyAction == "rename") "保存中…" else "保存",
                    enabled = busyAction.isEmpty() && renameDraft.trim().isNotEmpty(),
                ) {
                    val base = targetBaseUrl.ifBlank { return@SmallButton }
                    val nextName = renameDraft.trim()
                    renameDialogOpen = false
                    scope.launch {
                        busyAction = "rename"
                        errorMsg = ""
                        LocalMeshClient.renameSelfDevice(base, nextName).fold(
                            onSuccess = { savedName ->
                                noticeMsg = "已将设备名修改为「$savedName」"
                                refreshAll(silent = true)
                            },
                            onFailure = { err ->
                                errorMsg = err.message ?: "修改设备名称失败"
                            },
                        )
                        busyAction = ""
                    }
                }
            },
            dismissButton = {
                TextButton("取消") { renameDialogOpen = false }
            },
        )
    }
}

@Composable
private fun NetworkSectionTitle(text: String) {
    val colors = LocalWorkbenchColors.current
    Text(
        text = text,
        color = colors.mutedForeground,
        fontSize = 12.sp,
        fontWeight = FontWeight.Medium,
        modifier = Modifier.padding(horizontal = 2.dp),
    )
}

@Composable
private fun NetworkThinDivider(colors: WorkbenchColors) {
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .height(1.dp)
            .background(colors.border.copy(alpha = 0.65f)),
    )
}

@Composable
private fun NetworkStatusPill(text: String, active: Boolean, warning: Boolean = false) {
    val colors = LocalWorkbenchColors.current
    val bgColor = when {
        active -> colors.statusOnline.copy(alpha = 0.14f)
        warning -> colors.statusWarning.copy(alpha = 0.16f)
        else -> colors.muted
    }
    val fgColor = when {
        active -> colors.statusOnline
        warning -> colors.statusWarning
        else -> colors.mutedForeground
    }
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(999.dp))
            .background(bgColor)
            .padding(horizontal = 7.dp, vertical = 2.dp),
    ) {
        Text(
            text = text,
            color = fgColor,
            fontSize = 10.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

@Composable
private fun NetworkToggleRow(
    title: String,
    subtitle: String,
    checked: Boolean,
    enabled: Boolean,
    onCheckedChange: (Boolean) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(2.dp),
            modifier = Modifier.weight(1f),
        ) {
            Text(
                text = title,
                color = colors.foreground,
                fontSize = 13.5.sp,
                fontWeight = FontWeight.Medium,
            )
            Text(
                text = subtitle,
                color = colors.mutedForeground,
                fontSize = 11.5.sp,
                lineHeight = 16.sp,
            )
        }
        WorkbenchSwitch(
            checked = checked,
            enabled = enabled,
            onCheckedChange = onCheckedChange,
        )
    }
}

@Composable
private fun NetworkChipButton(
    text: String,
    primary: Boolean = false,
    enabled: Boolean = true,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    val shape = RoundedCornerShape(7.dp)
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .clip(shape)
            .background(
                when {
                    primary && enabled -> colors.brand
                    primary -> colors.brand.copy(alpha = 0.45f)
                    else -> colors.muted
                },
            )
            .border(1.dp, if (primary) Color.Transparent else colors.border, shape)
            .clickable(enabled = enabled, onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 6.dp),
    ) {
        Text(
            text = text,
            color = if (primary) colors.onBrand else if (enabled) colors.foreground else colors.mutedForeground,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

@Composable
private fun NetworkSegmentChip(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    val shape = RoundedCornerShape(7.dp)
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .clip(shape)
            .background(if (selected) colors.brand.copy(alpha = 0.16f) else colors.muted)
            .border(1.dp, if (selected) colors.brand.copy(alpha = 0.45f) else colors.border, shape)
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 7.dp),
    ) {
        Text(
            text = label,
            color = if (selected) colors.brandBright else colors.mutedForeground,
            fontSize = 12.sp,
            fontWeight = if (selected) FontWeight.Medium else FontWeight.Normal,
        )
    }
}

@Composable
private fun NetworkCopyPill(label: String, onClick: () -> Unit) {
    val colors = LocalWorkbenchColors.current
    val shape = RoundedCornerShape(6.dp)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(5.dp),
        modifier = Modifier
            .clip(shape)
            .background(colors.muted)
            .border(1.dp, colors.border, shape)
            .clickable(onClick = onClick)
            .padding(horizontal = 8.dp, vertical = 5.dp),
    ) {
        Icon(
            painter = painterResource(R.drawable.ic_lucide_copy),
            contentDescription = null,
            tint = colors.mutedForeground,
            modifier = Modifier.size(11.dp),
        )
        Text(
            text = label,
            color = colors.foreground,
            fontSize = 11.sp,
            fontFamily = FontFamily.Monospace,
        )
    }
}

@Composable
private fun NetworkCompactInput(
    value: String,
    onValueChange: (String) -> Unit,
    placeholder: String,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    val shape = RoundedCornerShape(7.dp)
    BasicTextField(
        value = value,
        onValueChange = onValueChange,
        singleLine = true,
        textStyle = TextStyle(
            color = colors.foreground,
            fontSize = 12.sp,
            fontFamily = FontFamily.Monospace,
        ),
        cursorBrush = SolidColor(colors.brand),
        modifier = modifier
            .clip(shape)
            .background(colors.input)
            .border(1.dp, colors.border, shape)
            .padding(horizontal = 9.dp, vertical = 7.dp),
        decorationBox = { inner ->
            if (value.isEmpty()) {
                Text(
                    text = placeholder,
                    color = colors.mutedForeground,
                    fontSize = 11.5.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            inner()
        },
    )
}
