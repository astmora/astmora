package ai.astmora.workbench

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import android.widget.Toast
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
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
import kotlinx.serialization.json.JsonElement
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
import java.util.concurrent.TimeUnit

@Immutable
data class MeshStatusData(
    val nodeId: String = "",
    val deviceName: String = "",
    val hubUrl: String = "",
    val accountId: String = "",
    val accountHandle: String = "",
    val authMode: String = "none",
    val status: String = "disabled",
    val relayUrl: String = "",
    val lastError: String = "",
    val activeTunnelCount: Int = 0,
)

@Immutable
data class MeshNodeItem(
    val nodeId: String,
    val name: String,
    val os: String = "",
    val arch: String = "",
    val online: Boolean = false,
    val relation: String = "self",
    val scopes: List<String> = emptyList(),
)

@Immutable
data class MeshPingResult(
    val rttMs: Long,
    val pathLabel: String,
)

@Immutable
data class MeshPairInviteData(
    val code: String,
    val expiresAt: String,
    val mode: String,
    val pairUri: String,
)

@Immutable
data class MeshTunnelData(
    val nodeId: String,
    val localUrl: String,
    val wsUrl: String,
)

internal object LocalMeshClient {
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

    suspend fun resolveLocalBaseUrl(): String {
        val status = runCatching { LocalRootServerController.probeStatus() }.getOrNull()
        val port = status?.port?.takeIf { it in 1..65535 } ?: LOCAL_ROOT_DEFAULT_PORT
        return localRootBaseUrl(port)
    }

    suspend fun fetchStatus(baseUrl: String): Result<MeshStatusData> =
        requestJson(baseUrl, "GET", "/api/mesh/status", null).map { parseStatus(it) }

    suspend fun connectAnonymous(
        baseUrl: String,
        deviceName: String = Build.MODEL.orEmpty().trim().ifBlank { "Android" },
    ): Result<MeshStatusData> {
        val body = buildJsonObject {
            put("device_name", deviceName)
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/hub/connect", body).map { parseStatus(it) }
    }

    suspend fun disconnect(baseUrl: String): Result<MeshStatusData> =
        requestJson(baseUrl, "POST", "/api/mesh/hub/logout", "{}").map { parseStatus(it) }

    suspend fun listNodes(baseUrl: String): Result<List<MeshNodeItem>> =
        requestJson(baseUrl, "GET", "/api/mesh/nodes", null).map { obj ->
            val arr = (obj["nodes"] as? JsonArray) ?: JsonArray(emptyList())
            arr.mapNotNull { el ->
                val item = el as? JsonObject ?: return@mapNotNull null
                val nodeId = item.str("node_id")
                if (nodeId.isEmpty()) return@mapNotNull null
                val scopesArr = (item["scopes"] as? JsonArray).orEmpty()
                val scopes = scopesArr.mapNotNull { (it as? JsonPrimitive)?.contentOrNull?.trim() }
                    .filter { it.isNotEmpty() }
                MeshNodeItem(
                    nodeId = nodeId,
                    name = item.str("name").ifBlank { nodeId.take(12) },
                    os = item.str("os"),
                    arch = item.str("arch"),
                    online = item.bool("online", false),
                    relation = item.str("relation").ifBlank { "self" },
                    scopes = scopes,
                )
            }
        }

    suspend fun pingNode(baseUrl: String, nodeId: String): Result<MeshPingResult> =
        requestJson(baseUrl, "POST", "/api/mesh/ping/$nodeId", "{}").map { obj ->
            val rtt = (obj["rtt_ms"] as? JsonPrimitive)?.longOrNull ?: 0L
            val pathLabel = parsePathLabel(obj["path_kind"])
            MeshPingResult(rttMs = rtt, pathLabel = pathLabel)
        }

    suspend fun createPairInvite(baseUrl: String, mode: String): Result<MeshPairInviteData> {
        val body = buildJsonObject {
            put("mode", mode)
            put(
                "scopes",
                buildJsonArray {
                    add(JsonPrimitive("workbench"))
                    add(JsonPrimitive("xfer"))
                    add(JsonPrimitive("group"))
                },
            )
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/pair/create", body).map { obj ->
            MeshPairInviteData(
                code = obj.str("code"),
                expiresAt = obj.str("expires_at"),
                mode = obj.str("mode").ifBlank { mode },
                pairUri = obj.str("pair_uri"),
            )
        }
    }

    suspend fun redeemPairInvite(baseUrl: String, codeOrUri: String): Result<String> {
        val trimmed = codeOrUri.trim()
        if (trimmed.isEmpty()) {
            return Result.failure(IllegalArgumentException("请输入配对码或 astmora://mesh-pair 链接"))
        }
        val body = buildJsonObject {
            put("code_or_uri", trimmed)
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/pair/redeem", body).map { obj ->
            val name = extractMeshPairParam(trimmed, "name")
            val issuer = obj.str("issuer_account_id")
            if (name.isNotBlank()) "已加入设备组网：$name"
            else if (issuer.isNotBlank()) "已加入信任环 ($issuer)"
            else "已加入 Mesh 组网"
        }
    }

    suspend fun openTunnel(baseUrl: String, nodeId: String): Result<MeshTunnelData> {
        val body = buildJsonObject {
            put("node_id", nodeId)
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/tunnels/open", body).map { obj ->
            val localUrl = obj.str("local_url")
            if (localUrl.isEmpty()) {
                throw IllegalStateException("未返回有效的本地隧道地址")
            }
            MeshTunnelData(
                nodeId = obj.str("node_id").ifBlank { nodeId },
                localUrl = localUrl,
                wsUrl = obj.str("ws_url"),
            )
        }
    }

    private suspend fun requestJson(
        baseUrl: String,
        method: String,
        path: String,
        jsonBody: String?,
    ): Result<JsonObject> = withContext(Dispatchers.IO) {
        runCatching {
            val cleanBase = baseUrl.trim().trimEnd('/')
            val reqBuilder = Request.Builder().url("$cleanBase$path")
            when (method) {
                "POST" -> reqBuilder.post((jsonBody ?: "{}").toRequestBody(jsonType))
                "DELETE" -> reqBuilder.delete((jsonBody ?: "").toRequestBody(jsonType))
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

    private fun parseStatus(obj: JsonObject): MeshStatusData {
        val tunnels = (obj["active_tunnels"] as? JsonArray)?.size ?: 0
        return MeshStatusData(
            nodeId = obj.str("node_id"),
            deviceName = obj.str("device_name"),
            hubUrl = obj.str("hub_url"),
            accountId = obj.str("account_id"),
            accountHandle = obj.str("account_handle"),
            authMode = obj.str("auth_mode").ifBlank { "none" },
            status = obj.str("status").ifBlank { "disabled" },
            relayUrl = obj.str("relay_url"),
            lastError = obj.str("last_error"),
            activeTunnelCount = tunnels,
        )
    }

    private fun parsePathLabel(el: JsonElement?): String {
        if (el is JsonObject) {
            if (el.containsKey("Direct")) return "直连"
            if (el.containsKey("Relay")) return "中继"
        }
        val text = (el as? JsonPrimitive)?.contentOrNull?.lowercase().orEmpty()
        return when {
            text.contains("direct") -> "直连"
            text.contains("relay") -> "中继"
            else -> "未知"
        }
    }

    private fun JsonObject.str(key: String): String =
        (this[key] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty()

    private fun JsonObject.bool(key: String, fallback: Boolean): Boolean =
        (this[key] as? JsonPrimitive)?.booleanOrNull ?: fallback
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun MeshSettingsCard(
    context: Context,
    onEndpointsChanged: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()

    var localBaseUrl by remember { mutableStateOf(localRootBaseUrl()) }
    var status by remember { mutableStateOf<MeshStatusData?>(null) }
    var reachable by remember { mutableStateOf(true) }
    var loading by remember { mutableStateOf(false) }
    var busyAction by remember { mutableStateOf("") }
    var errorMsg by remember { mutableStateOf("") }
    var nodes by remember { mutableStateOf<List<MeshNodeItem>>(emptyList()) }
    var pingResults by remember { mutableStateOf<Map<String, MeshPingResult>>(emptyMap()) }
    var activeInvite by remember { mutableStateOf<MeshPairInviteData?>(null) }
    var pairDraft by remember { mutableStateOf("") }

    fun copyText(label: String, value: String) {
        val manager = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        manager?.setPrimaryClip(ClipData.newPlainText(label, value))
        Toast.makeText(context, "已复制$label", Toast.LENGTH_SHORT).show()
    }

    suspend fun refreshMesh(resolvePort: Boolean = false) {
        loading = true
        val base = if (resolvePort) LocalMeshClient.resolveLocalBaseUrl().also { localBaseUrl = it } else localBaseUrl
        LocalMeshClient.fetchStatus(base).fold(
            onSuccess = { cur ->
                reachable = true
                status = cur
                errorMsg = cur.lastError
                if (cur.status == "ready") {
                    LocalMeshClient.listNodes(base).fold(
                        onSuccess = { list -> nodes = list },
                        onFailure = { err -> errorMsg = err.message ?: errorMsg },
                    )
                } else {
                    nodes = emptyList()
                }
            },
            onFailure = {
                reachable = false
                status = null
                nodes = emptyList()
                errorMsg = ""
            },
        )
        loading = false
    }

    LaunchedEffect(Unit) {
        refreshMesh(resolvePort = true)
    }

    val curStatus = status
    val badgeText: String
    val badgeColor: Color
    when {
        !reachable -> {
            badgeText = "本机内核离线"
            badgeColor = colors.mutedForeground
        }
        curStatus == null || loading && curStatus.nodeId.isEmpty() -> {
            badgeText = "探测中"
            badgeColor = colors.mutedForeground
        }
        curStatus.status == "ready" -> {
            badgeText = "已就绪"
            badgeColor = colors.statusOnline
        }
        curStatus.status == "connecting" -> {
            badgeText = "连接中"
            badgeColor = colors.statusWarning
        }
        curStatus.status == "error" -> {
            badgeText = "连接异常"
            badgeColor = colors.destructive
        }
        else -> {
            badgeText = "未接入"
            badgeColor = colors.mutedForeground
        }
    }

    val remotePeers = remember(nodes, curStatus?.nodeId) {
        val selfId = curStatus?.nodeId.orEmpty()
        nodes.filter { peer ->
            peer.nodeId != selfId && (peer.relation == "self" || peer.scopes.contains("workbench"))
        }
    }

    CardShell {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 13.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(
                    modifier = Modifier
                        .weight(1f)
                        .padding(end = 8.dp),
                ) {
                    Text(
                        text = "Astmora Mesh 跨网组网",
                        color = colors.foreground,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    val subtitle = when {
                        !reachable -> "请先启动上方「本机内核 (KernelSU chroot)」以管理点对点组网"
                        curStatus == null -> "正在读取本机 Mesh 节点状态…"
                        else -> {
                            val authLabel = when (curStatus.authMode) {
                                "anonymous" -> "免账号设备密钥"
                                "account" -> curStatus.accountHandle.ifBlank { "账号模式" }
                                else -> "未接入 Hub"
                            }
                            val dev = curStatus.deviceName.ifBlank { Build.MODEL }
                            "$dev · $authLabel"
                        }
                    }
                    Text(
                        text = subtitle,
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                    if (reachable && curStatus != null && curStatus.nodeId.isNotEmpty()) {
                        Text(
                            text = "节点 ID：${curStatus.nodeId.take(16)}…（点击复制）",
                            color = colors.brandBright,
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier
                                .padding(top = 2.dp)
                                .clickable { copyText("节点 ID", curStatus.nodeId) },
                        )
                    }
                }
                Box(
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(badgeColor.copy(alpha = 0.14f))
                        .padding(horizontal = 9.dp, vertical = 4.dp),
                ) {
                    Text(
                        text = badgeText,
                        color = badgeColor,
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }

            if (errorMsg.isNotBlank()) {
                Text(
                    text = errorMsg,
                    color = colors.destructive,
                    fontSize = 11.sp,
                    maxLines = 3,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                if (reachable && curStatus != null && curStatus.status != "ready") {
                    SmallButton(
                        label = if (busyAction == "connect") "接入中…" else "免账号一键接入",
                        enabled = busyAction.isEmpty(),
                    ) {
                        scope.launch {
                            busyAction = "connect"
                            errorMsg = ""
                            LocalMeshClient.connectAnonymous(localBaseUrl).fold(
                                onSuccess = {
                                    status = it
                                    activeInvite = null
                                    refreshMesh()
                                    Toast.makeText(context, "已免账号接入 Astmora Mesh", Toast.LENGTH_SHORT).show()
                                },
                                onFailure = { err ->
                                    errorMsg = err.message ?: "接入 Mesh 失败"
                                },
                            )
                            busyAction = ""
                        }
                    }
                }

                if (reachable && curStatus != null && curStatus.status == "ready") {
                    TonalPillButton(
                        label = if (busyAction == "invite-owner") "生成中…" else "添加我的设备",
                        enabled = busyAction.isEmpty(),
                    ) {
                        scope.launch {
                            busyAction = "invite-owner"
                            errorMsg = ""
                            LocalMeshClient.createPairInvite(localBaseUrl, "same_owner").fold(
                                onSuccess = { activeInvite = it },
                                onFailure = { err -> errorMsg = err.message ?: "生成配对链接失败" },
                            )
                            busyAction = ""
                        }
                    }
                    TextButton(
                        label = if (busyAction == "invite-peer") "生成中…" else "临时授权码",
                        enabled = busyAction.isEmpty(),
                    ) {
                        scope.launch {
                            busyAction = "invite-peer"
                            errorMsg = ""
                            LocalMeshClient.createPairInvite(localBaseUrl, "peer_grant").fold(
                                onSuccess = { activeInvite = it },
                                onFailure = { err -> errorMsg = err.message ?: "生成授权码失败" },
                            )
                            busyAction = ""
                        }
                    }
                    TextButton(
                        label = if (busyAction == "disconnect") "断开中…" else "断开 Mesh",
                        color = colors.destructive,
                        enabled = busyAction.isEmpty(),
                    ) {
                        scope.launch {
                            busyAction = "disconnect"
                            errorMsg = ""
                            LocalMeshClient.disconnect(localBaseUrl).fold(
                                onSuccess = {
                                    status = it
                                    nodes = emptyList()
                                    activeInvite = null
                                    Toast.makeText(context, "已断开 Mesh Hub", Toast.LENGTH_SHORT).show()
                                },
                                onFailure = { err -> errorMsg = err.message ?: "断开失败" },
                            )
                            busyAction = ""
                        }
                    }
                }

                TextButton(
                    label = if (loading) "刷新中" else "刷新",
                    enabled = !loading && busyAction.isEmpty(),
                ) {
                    scope.launch { refreshMesh(resolvePort = true) }
                }
            }

            if (activeInvite != null) {
                val invite = activeInvite!!
                val modeLabel = if (invite.mode == "same_owner") {
                    "同主人设备信任环（永久双向可见）"
                } else {
                    "跨端临时授权（单次配对）"
                }
                Column(
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted.copy(alpha = 0.6f))
                        .padding(horizontal = 10.dp, vertical = 9.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            text = modeLabel,
                            color = colors.foreground,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier.weight(1f),
                        )
                        Text(
                            text = "配对码 ${invite.code}",
                            color = colors.brandBright,
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                        )
                    }
                    Text(
                        text = invite.pairUri,
                        color = colors.mutedForeground,
                        fontSize = 11.sp,
                        fontFamily = FontFamily.Monospace,
                        maxLines = 3,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        TonalPillButton(label = "复制配对链接") {
                            copyText("Mesh 配对链接", invite.pairUri)
                        }
                        TextButton(label = "收起") {
                            activeInvite = null
                        }
                    }
                }
            }

            if (reachable) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = "加入其他设备组网",
                        color = colors.foreground,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    BasicTextField(
                        value = pairDraft,
                        onValueChange = {
                            pairDraft = it
                            errorMsg = ""
                        },
                        singleLine = true,
                        textStyle = TextStyle(
                            color = colors.foreground,
                            fontSize = 12.sp,
                            fontFamily = FontFamily.Monospace,
                        ),
                        cursorBrush = SolidColor(colors.brandBright),
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(36.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                            .padding(horizontal = 10.dp, vertical = 9.dp),
                        decorationBox = { inner ->
                            Box {
                                if (pairDraft.isBlank()) {
                                    Text(
                                        text = "粘贴 astmora://mesh-pair?... 或 8 位配对码",
                                        color = colors.mutedForeground,
                                        fontSize = 12.sp,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                                inner()
                            }
                        },
                    )
                    val launchMeshQrScan = rememberQrScanner(
                        prompt = "扫描 Astmora Mesh 配对二维码",
                        onScanned = { scanned ->
                            pairDraft = scanned
                            errorMsg = ""
                        },
                    )
                    val launchMeshAlbumScan = rememberAlbumQrPicker(
                        onScanned = { scanned ->
                            pairDraft = scanned
                            errorMsg = ""
                        },
                    )
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        TextButton(label = "扫码", enabled = busyAction.isEmpty()) {
                            launchMeshQrScan()
                        }
                        TextButton(label = "相册", enabled = busyAction.isEmpty()) {
                            launchMeshAlbumScan()
                        }
                        TextButton(label = "粘贴剪贴板", enabled = busyAction.isEmpty()) {
                            val manager = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                            val clipText = manager?.primaryClip?.takeIf { it.itemCount > 0 }
                                ?.getItemAt(0)
                                ?.coerceToText(context)?.toString().orEmpty().trim()
                            if (clipText.isNotEmpty()) {
                                pairDraft = clipText
                                errorMsg = ""
                            } else {
                                Toast.makeText(context, "剪贴板为空", Toast.LENGTH_SHORT).show()
                            }
                        }
                        SmallButton(
                            label = if (busyAction == "redeem") "加入中…" else "加入组网",
                            enabled = busyAction.isEmpty() && pairDraft.isNotBlank(),
                        ) {
                            scope.launch {
                                busyAction = "redeem"
                                errorMsg = ""
                                val submitted = pairDraft.trim()
                                LocalMeshClient.redeemPairInvite(localBaseUrl, submitted).fold(
                                    onSuccess = { msg ->
                                        pairDraft = ""
                                        refreshMesh()
                                        Toast.makeText(context, msg, Toast.LENGTH_SHORT).show()
                                    },
                                    onFailure = { err ->
                                        errorMsg = err.message ?: "兑换配对链接失败"
                                    },
                                )
                                busyAction = ""
                            }
                        }
                    }
                }
            }

            if (reachable && curStatus?.status == "ready") {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(1.dp)
                        .background(colors.border.copy(alpha = 0.58f)),
                )
                Text(
                    text = "可访问的组网主机 (${remotePeers.size})",
                    color = colors.foreground,
                    fontSize = 12.5.sp,
                    fontWeight = FontWeight.Medium,
                )
                if (remotePeers.isEmpty()) {
                    Text(
                        text = "暂无已信任的远程工作台主机。点击上方「添加我的设备」或粘贴电脑端配对链接即可点对点直连。",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                    )
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        remotePeers.forEach { peer ->
                            val pingInfo = pingResults[peer.nodeId]
                            val relationLabel = if (peer.relation == "self") "同主人设备" else "跨端授权"
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(colors.muted.copy(alpha = 0.45f))
                                    .padding(horizontal = 10.dp, vertical = 8.dp),
                            ) {
                                Box(
                                    modifier = Modifier
                                        .size(8.dp)
                                        .clip(CircleShape)
                                        .background(if (peer.online) colors.statusOnline else colors.mutedForeground),
                                )
                                Column(
                                    modifier = Modifier.weight(1f),
                                ) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    ) {
                                        Text(
                                            text = peer.name,
                                            color = colors.foreground,
                                            fontSize = 13.sp,
                                            fontWeight = FontWeight.Medium,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        Text(
                                            text = relationLabel,
                                            color = colors.brandBright,
                                            fontSize = 10.5.sp,
                                        )
                                    }
                                    val meta = buildString {
                                        append(if (peer.online) "在线" else "离线")
                                        val sys = listOf(peer.os, peer.arch).filter { it.isNotBlank() }.joinToString("/")
                                        if (sys.isNotBlank()) append(" · $sys")
                                        if (pingInfo != null) append(" · ${pingInfo.pathLabel} ${pingInfo.rttMs}ms")
                                    }
                                    Text(
                                        text = meta,
                                        color = colors.mutedForeground,
                                        fontSize = 11.sp,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                                TextButton(
                                    label = if (busyAction == "ping:${peer.nodeId}") "…" else "Ping",
                                    enabled = busyAction.isEmpty(),
                                ) {
                                    scope.launch {
                                        busyAction = "ping:${peer.nodeId}"
                                        errorMsg = ""
                                        LocalMeshClient.pingNode(localBaseUrl, peer.nodeId).fold(
                                            onSuccess = { res ->
                                                pingResults = pingResults + (peer.nodeId to res)
                                                Toast.makeText(
                                                    context,
                                                    "${peer.name}：${res.pathLabel} ${res.rttMs} ms",
                                                    Toast.LENGTH_SHORT,
                                                ).show()
                                            },
                                            onFailure = { err ->
                                                errorMsg = "${peer.name} Ping 失败：${err.message ?: "超时"}"
                                            },
                                        )
                                        busyAction = ""
                                    }
                                }
                                TonalPillButton(
                                    label = if (busyAction == "tunnel:${peer.nodeId}") "接入中" else "Mesh 接入",
                                    enabled = busyAction.isEmpty(),
                                ) {
                                    scope.launch {
                                        busyAction = "tunnel:${peer.nodeId}"
                                        errorMsg = ""
                                        LocalMeshClient.openTunnel(localBaseUrl, peer.nodeId).fold(
                                            onSuccess = { tunnel ->
                                                ServerEndpointStore.upsertMeshTunnelEndpoint(
                                                    context = context,
                                                    nodeId = tunnel.nodeId,
                                                    nodeName = peer.name,
                                                    localUrl = tunnel.localUrl,
                                                    activate = true,
                                                ).onSuccess {
                                                    onEndpointsChanged()
                                                    Toast.makeText(
                                                        context,
                                                        "已通过 Mesh 切换到 ${peer.name} (${tunnel.localUrl})",
                                                        Toast.LENGTH_SHORT,
                                                    ).show()
                                                }.onFailure { err ->
                                                    errorMsg = err.message ?: "保存隧道地址失败"
                                                }
                                            },
                                            onFailure = { err ->
                                                errorMsg = "开启 ${peer.name} 隧道失败：${err.message ?: "未知错误"}"
                                            },
                                        )
                                        busyAction = ""
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
