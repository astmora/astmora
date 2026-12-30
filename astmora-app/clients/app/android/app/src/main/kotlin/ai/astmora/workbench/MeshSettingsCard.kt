package ai.astmora.workbench

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import android.widget.Toast
import androidx.compose.foundation.Image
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
import androidx.compose.material3.AlertDialog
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
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.net.URLEncoder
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
data class MeshTunStatusData(
    val enabled: Boolean = false,
    val running: Boolean = false,
    val interfaceName: String = "",
    val meshIp: String = "",
    val cidr: String = "10.123.45.0/24",
    val mtu: Int = 1280,
    val peerCount: Int = 0,
    val txPackets: Long = 0L,
    val rxPackets: Long = 0L,
    val txBytes: Long = 0L,
    val rxBytes: Long = 0L,
    val lastError: String = "",
)

internal const val DEFAULT_OFFICIAL_HUB_URL = "https://hub.astmora.ai"

internal object AccountAuthEvents {
    val revision = MutableStateFlow(0)
    fun notifyChanged() {
        revision.value = revision.value + 1
    }
}

@Immutable
data class AccountAuthStatusData(
    val requireAuth: Boolean = true,
    val authenticated: Boolean = false,
    val accountId: String = "",
    val accountHandle: String = "",
    val accountEmail: String = "",
    val accountDisplayName: String = "",
    val hubUrl: String = DEFAULT_OFFICIAL_HUB_URL,
    val defaultHubUrl: String = DEFAULT_OFFICIAL_HUB_URL,
    val meshStatus: String = "disabled",
)

@Immutable
data class AuthProvidersData(
    val hubUrl: String = DEFAULT_OFFICIAL_HUB_URL,
    val reachable: Boolean = false,
    val allowRegister: Boolean = true,
    val password: Boolean = true,
    val emailCode: Boolean = true,
    val google: Boolean = true,
    val github: Boolean = true,
    val error: String = "",
)

@Immutable
data class SendEmailCodeData(
    val ok: Boolean = true,
    val expiresInSecs: Long = 600L,
    val cooldownSecs: Long = 60L,
    val debugCode: String = "",
)

@Immutable
data class OAuthStartData(
    val hubUrl: String,
    val provider: String,
    val authUrl: String,
    val pollId: String,
    val pollSecret: String,
    val expiresInSecs: Long = 300L,
)

@Immutable
data class OAuthPollData(
    val status: String,
    val error: String = "",
)

@Immutable
data class MeshStatusData(
    val nodeId: String = "",
    val deviceName: String = "",
    val hubUrl: String = "",
    val accountId: String = "",
    val accountHandle: String = "",
    val accountEmail: String = "",
    val authMode: String = "none",
    val status: String = "disabled",
    val relayUrl: String = "",
    val meshIp: String = "",
    val tun: MeshTunStatusData? = null,
    val tunActive: Boolean = false,
    val tunGeneration: Long = 0L,
    val lastError: String = "",
    val activeTunnelCount: Int = 0,
)

@Immutable
data class MeshNodeItem(
    val nodeId: String,
    val name: String,
    val meshIp: String = "",
    val directAddrs: List<String> = emptyList(),
    val relayUrl: String = "",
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

@Immutable
data class MeshGroupInviteData(
    val id: String,
    val code: String = "",
    val inviteUri: String = "",
)

@Immutable
data class MeshGroupMemberData(
    val nodeId: String,
    val accountId: String = "",
    val deviceName: String,
    val meshIp: String = "",
    val directAddrs: List<String> = emptyList(),
    val relayUrl: String = "",
    val os: String = "",
    val arch: String = "",
    val role: String = "member",
    val online: Boolean = false,
)

@Immutable
data class MeshGroupItem(
    val id: String,
    val name: String,
    val description: String = "",
    val isAccountDefault: Boolean = false,
    val ownerAccountId: String = "",
    val myRole: String = "member",
    val memberCount: Int = 0,
    val onlineCount: Int = 0,
    val members: List<MeshGroupMemberData> = emptyList(),
    val activeInvite: MeshGroupInviteData? = null,
)

internal object LocalMeshClient {
    private val jsonType = "application/json; charset=utf-8".toMediaType()
    private val json = Json {
        ignoreUnknownKeys = true
        isLenient = true
    }
    private val httpClient = OkHttpClient.Builder()
        .connectTimeout(5, TimeUnit.SECONDS)
        .readTimeout(45, TimeUnit.SECONDS)
        .writeTimeout(10, TimeUnit.SECONDS)
        .build()

    suspend fun resolveLocalBaseUrl(context: Context? = null): String {
        context?.let { EmbeddedMeshEngine.init(it) }
        val ctx = context ?: EmbeddedMeshEngine.appContextOrNull()
        val preferSystemVpn = AstmoraVpnService.stateFlow.value.running ||
            (ctx != null && NetworkTakeoverMode.load(ctx) == NetworkTakeoverMode.SYSTEM_VPN)
        if (preferSystemVpn) {
            val embedded = EmbeddedMeshEngine.ensureStarted(ctx).getOrNull()
            if (!embedded.isNullOrBlank()) {
                return embedded
            }
        }
        val status = runCatching { LocalRootServerController.probeStatus() }.getOrNull()
        val chrootPort = status?.port?.takeIf { it in 1..65535 } ?: LOCAL_ROOT_DEFAULT_PORT
        val chrootUrl = localRootBaseUrl(chrootPort)
        if (status?.running == true || fetchStatus(chrootUrl).isSuccess) {
            return chrootUrl
        }
        val embedded = EmbeddedMeshEngine.ensureStarted(ctx).getOrNull()
        if (!embedded.isNullOrBlank()) {
            return embedded
        }
        return chrootUrl
    }

    suspend fun fetchStatus(baseUrl: String): Result<MeshStatusData> =
        requestJson(baseUrl, "GET", "/api/mesh/status", null).map { parseStatus(it) }

    suspend fun fetchAuthStatus(baseUrl: String): Result<AccountAuthStatusData> {
        val direct = requestJson(baseUrl, "GET", "/api/auth/status", null)
        if (direct.isSuccess) {
            val obj = direct.getOrThrow()
            return Result.success(
                AccountAuthStatusData(
                    requireAuth = obj.bool("require_auth", true),
                    authenticated = obj.bool("authenticated", false),
                    accountId = obj.str("account_id"),
                    accountHandle = obj.str("account_handle"),
                    accountEmail = obj.str("account_email"),
                    accountDisplayName = obj.str("account_display_name"),
                    hubUrl = obj.str("hub_url").ifBlank { DEFAULT_OFFICIAL_HUB_URL },
                    defaultHubUrl = obj.str("default_hub_url").ifBlank { DEFAULT_OFFICIAL_HUB_URL },
                    meshStatus = obj.str("mesh_status").ifBlank { "disabled" },
                ),
            )
        }
        return fetchStatus(baseUrl).map { st ->
            AccountAuthStatusData(
                requireAuth = true,
                authenticated = st.authMode == "account" && (st.accountId.isNotBlank() || st.accountHandle.isNotBlank()),
                accountId = st.accountId,
                accountHandle = st.accountHandle,
                accountEmail = st.accountEmail,
                hubUrl = st.hubUrl.ifBlank { DEFAULT_OFFICIAL_HUB_URL },
                defaultHubUrl = DEFAULT_OFFICIAL_HUB_URL,
                meshStatus = st.status,
            )
        }
    }

    suspend fun fetchAuthProviders(baseUrl: String, hubUrl: String = ""): Result<AuthProvidersData> {
        val query = if (hubUrl.isNotBlank()) {
            "?hub_url=" + URLEncoder.encode(hubUrl.trim(), "UTF-8")
        } else {
            ""
        }
        return requestJson(baseUrl, "GET", "/api/auth/providers$query", null).map { obj ->
            val providers = obj["auth_providers"] as? JsonObject
            AuthProvidersData(
                hubUrl = obj.str("hub_url").ifBlank { hubUrl.ifBlank { DEFAULT_OFFICIAL_HUB_URL } },
                reachable = obj.bool("reachable", false),
                allowRegister = obj.bool("allow_register", true),
                password = providers?.bool("password", true) ?: true,
                emailCode = providers?.bool("email_code", true) ?: true,
                google = providers?.bool("google", true) ?: true,
                github = providers?.bool("github", true) ?: true,
                error = obj.str("error"),
            )
        }
    }

    suspend fun sendEmailCode(
        baseUrl: String,
        email: String,
        purpose: String = "login",
        hubUrl: String = "",
    ): Result<SendEmailCodeData> {
        val body = buildJsonObject {
            put("email", email.trim())
            put("purpose", purpose)
            if (hubUrl.isNotBlank()) put("hub_url", hubUrl.trim())
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/hub/email/send-code", body).map { obj ->
            SendEmailCodeData(
                ok = obj.bool("ok", true),
                expiresInSecs = (obj["expires_in_secs"] as? JsonPrimitive)?.longOrNull ?: 600L,
                cooldownSecs = (obj["cooldown_secs"] as? JsonPrimitive)?.longOrNull ?: 60L,
                debugCode = obj.str("debug_code"),
            )
        }
    }

    suspend fun loginWithEmailCode(
        baseUrl: String,
        email: String,
        code: String,
        hubUrl: String = "",
    ): Result<MeshStatusData> {
        val body = buildJsonObject {
            put("email", email.trim())
            put("code", code.trim())
            if (hubUrl.isNotBlank()) put("hub_url", hubUrl.trim())
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/hub/email/login", body).map { obj ->
            AccountAuthEvents.notifyChanged()
            parseStatus(obj)
        }
    }

    suspend fun registerWithEmail(
        baseUrl: String,
        email: String,
        code: String,
        handle: String,
        password: String,
        hubUrl: String = "",
    ): Result<MeshStatusData> {
        val body = buildJsonObject {
            put("email", email.trim())
            put("code", code.trim())
            if (handle.isNotBlank()) put("handle", handle.trim())
            put("password", password)
            if (hubUrl.isNotBlank()) put("hub_url", hubUrl.trim())
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/hub/register", body).map { obj ->
            AccountAuthEvents.notifyChanged()
            parseStatus(obj)
        }
    }

    suspend fun startOAuth(
        baseUrl: String,
        provider: String,
        hubUrl: String = "",
    ): Result<OAuthStartData> {
        val body = buildJsonObject {
            put("provider", provider.trim().lowercase())
            put("client_kind", "android")
            if (hubUrl.isNotBlank()) put("hub_url", hubUrl.trim())
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/hub/oauth/start", body).map { obj ->
            OAuthStartData(
                hubUrl = obj.str("hub_url").ifBlank { hubUrl.ifBlank { DEFAULT_OFFICIAL_HUB_URL } },
                provider = obj.str("provider").ifBlank { provider },
                authUrl = obj.str("auth_url"),
                pollId = obj.str("poll_id"),
                pollSecret = obj.str("poll_secret"),
                expiresInSecs = (obj["expires_in_secs"] as? JsonPrimitive)?.longOrNull ?: 300L,
            )
        }
    }

    suspend fun pollOAuth(
        baseUrl: String,
        pollId: String,
        pollSecret: String,
        hubUrl: String = "",
    ): Result<OAuthPollData> {
        val body = buildJsonObject {
            put("poll_id", pollId)
            put("poll_secret", pollSecret)
            if (hubUrl.isNotBlank()) put("hub_url", hubUrl.trim())
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/hub/oauth/poll", body).map { obj ->
            val st = obj.str("status").ifBlank { "pending" }
            if (st == "completed") {
                AccountAuthEvents.notifyChanged()
            }
            OAuthPollData(
                status = st,
                error = obj.str("error"),
            )
        }
    }

    suspend fun disconnect(baseUrl: String): Result<MeshStatusData> =
        requestJson(baseUrl, "POST", "/api/mesh/hub/logout", "{}").map { obj ->
            AccountAuthEvents.notifyChanged()
            parseStatus(obj)
        }

    suspend fun authAccount(
        baseUrl: String,
        register: Boolean,
        handle: String,
        password: String,
        hubUrl: String = "",
    ): Result<MeshStatusData> {
        val body = buildJsonObject {
            put("handle", handle.trim())
            put("password", password)
            if (hubUrl.isNotBlank()) put("hub_url", hubUrl.trim())
        }.toString()
        val path = if (register) "/api/mesh/hub/register" else "/api/mesh/hub/login"
        return requestJson(baseUrl, "POST", path, body).map { obj ->
            AccountAuthEvents.notifyChanged()
            parseStatus(obj)
        }
    }

    suspend fun unbindAccount(baseUrl: String): Result<MeshStatusData> =
        requestJson(baseUrl, "POST", "/api/mesh/hub/unbind", "{}").map { obj ->
            AccountAuthEvents.notifyChanged()
            parseStatus(obj)
        }

    suspend fun listMeshGroups(baseUrl: String): Result<List<MeshGroupItem>> =
        requestJson(baseUrl, "GET", "/api/mesh/groups", null).map { obj ->
            val arr = (obj["groups"] as? JsonArray) ?: JsonArray(emptyList())
            arr.mapNotNull { el -> (el as? JsonObject)?.let(::parseMeshGroup) }
        }

    suspend fun joinMeshGroup(baseUrl: String, codeOrUri: String): Result<MeshGroupItem> {
        val trimmed = codeOrUri.trim()
        if (trimmed.isEmpty()) {
            return Result.failure(IllegalArgumentException("请输入分组邀请码或扫描二维码"))
        }
        val parsed = parseAstmoraMeshGroupInput(trimmed)
        val cur = fetchStatus(baseUrl).getOrNull()
        if (cur == null || cur.status != "ready" || cur.authMode != "account") {
            return Result.failure(IllegalStateException("请先登录或注册账号后再加入 Mesh 分组"))
        }
        val codeToSend = parsed?.code ?: trimmed
        val body = buildJsonObject {
            put("code", codeToSend)
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/groups/join", body).map(::parseMeshGroup)
    }

    suspend fun rotateMeshGroupInvite(baseUrl: String, groupId: String): Result<MeshGroupInviteData> {
        val body = buildJsonObject {
            put("revoke_existing", true)
        }.toString()
        return requestJson(baseUrl, "POST", "/api/mesh/groups/$groupId/invites", body).map(::parseMeshGroupInvite)
    }

    suspend fun removeMeshGroupMember(baseUrl: String, groupId: String, nodeId: String): Result<Unit> =
        requestJson(baseUrl, "DELETE", "/api/mesh/groups/$groupId/members/$nodeId", null).map { Unit }

    suspend fun renameMeshNode(baseUrl: String, nodeId: String, name: String): Result<String> {
        val clean = name.trim()
        if (clean.isEmpty()) {
            return Result.failure(IllegalArgumentException("设备名称不能为空"))
        }
        val encoded = URLEncoder.encode(nodeId.trim(), "UTF-8")
        val body = buildJsonObject {
            put("name", clean)
        }.toString()
        return requestJson(baseUrl, "PATCH", "/api/mesh/nodes/$encoded/name", body).map { obj ->
            obj.str("name").ifBlank { clean }
        }
    }

    suspend fun renameSelfDevice(baseUrl: String, name: String): Result<String> {
        val clean = name.trim()
        if (clean.isEmpty()) {
            return Result.failure(IllegalArgumentException("设备名称不能为空"))
        }
        val body = buildJsonObject {
            put("name", clean)
        }.toString()
        return requestJson(baseUrl, "PATCH", "/api/mesh/self/name", body).map { obj ->
            obj.str("name").ifBlank { clean }
        }
    }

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
                val addrsArr = (item["direct_addrs"] as? JsonArray).orEmpty()
                val directAddrs = addrsArr.mapNotNull { (it as? JsonPrimitive)?.contentOrNull?.trim() }
                    .filter { it.isNotEmpty() }
                MeshNodeItem(
                    nodeId = nodeId,
                    name = item.str("name").ifBlank { nodeId.take(12) },
                    meshIp = item.str("mesh_ip"),
                    directAddrs = directAddrs,
                    relayUrl = item.str("relay_url"),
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
            val fullUrl = "$cleanBase$path"
            val reqBuilder = Request.Builder().url(fullUrl)
            val authToken = EmbeddedMeshEngine.authTokenForUrl(fullUrl)
                .ifBlank { ServerEndpointStore.tokenForUrl(fullUrl) }
            if (authToken.isNotBlank()) {
                reqBuilder.header("Authorization", "Bearer $authToken")
            }
            when (method) {
                "POST" -> reqBuilder.post((jsonBody ?: "{}").toRequestBody(jsonType))
                "PATCH" -> reqBuilder.patch((jsonBody ?: "{}").toRequestBody(jsonType))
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

    private fun parseMeshGroupInvite(obj: JsonObject): MeshGroupInviteData =
        MeshGroupInviteData(
            id = obj.str("id"),
            code = obj.str("code"),
            inviteUri = obj.str("invite_uri"),
        )

    private fun parseMeshGroup(obj: JsonObject): MeshGroupItem {
        val membersArr = (obj["members"] as? JsonArray) ?: JsonArray(emptyList())
        val members = membersArr.mapNotNull { el ->
            val m = el as? JsonObject ?: return@mapNotNull null
            val nid = m.str("node_id")
            if (nid.isEmpty()) return@mapNotNull null
            val addrsArr = (m["direct_addrs"] as? JsonArray).orEmpty()
            val directAddrs = addrsArr.mapNotNull { (it as? JsonPrimitive)?.contentOrNull?.trim() }
                .filter { it.isNotEmpty() }
            MeshGroupMemberData(
                nodeId = nid,
                accountId = m.str("account_id"),
                deviceName = m.str("device_name").ifBlank { m.str("name").ifBlank { nid.take(12) } },
                meshIp = m.str("mesh_ip"),
                directAddrs = directAddrs,
                relayUrl = m.str("relay_url"),
                os = m.str("os"),
                arch = m.str("arch"),
                role = m.str("role").ifBlank { "member" },
                online = m.bool("online", false),
            )
        }
        val activeInvite = (obj["active_invite"] as? JsonObject)?.let(::parseMeshGroupInvite)
        return MeshGroupItem(
            id = obj.str("id"),
            name = obj.str("name").ifBlank { "账号分组" },
            description = obj.str("description"),
            isAccountDefault = obj.bool("is_account_default", false),
            ownerAccountId = obj.str("owner_account_id"),
            myRole = obj.str("my_role").ifBlank { "member" },
            memberCount = ((obj["member_count"] as? JsonPrimitive)?.longOrNull ?: members.size.toLong()).toInt(),
            onlineCount = ((obj["online_count"] as? JsonPrimitive)?.longOrNull ?: members.count { it.online }.toLong()).toInt(),
            members = members,
            activeInvite = activeInvite,
        )
    }

    private fun parseTun(obj: JsonObject): MeshTunStatusData =
        MeshTunStatusData(
            enabled = obj.bool("enabled", false),
            running = obj.bool("running", false),
            interfaceName = obj.str("interface_name"),
            meshIp = obj.str("mesh_ip"),
            cidr = obj.str("cidr").ifBlank { "10.123.45.0/24" },
            mtu = ((obj["mtu"] as? JsonPrimitive)?.longOrNull ?: 1280L).toInt(),
            peerCount = ((obj["peer_count"] as? JsonPrimitive)?.longOrNull ?: 0L).toInt(),
            txPackets = (obj["tx_packets"] as? JsonPrimitive)?.longOrNull ?: 0L,
            rxPackets = (obj["rx_packets"] as? JsonPrimitive)?.longOrNull ?: 0L,
            txBytes = (obj["tx_bytes"] as? JsonPrimitive)?.longOrNull ?: 0L,
            rxBytes = (obj["rx_bytes"] as? JsonPrimitive)?.longOrNull ?: 0L,
            lastError = obj.str("last_error"),
        )

    private fun parseStatus(obj: JsonObject): MeshStatusData {
        val tunnels = (obj["active_tunnels"] as? JsonArray)?.size ?: 0
        val tun = (obj["tun"] as? JsonObject)?.let(::parseTun)
        return MeshStatusData(
            nodeId = obj.str("node_id"),
            deviceName = obj.str("device_name"),
            hubUrl = obj.str("hub_url"),
            accountId = obj.str("account_id"),
            accountHandle = obj.str("account_handle"),
            accountEmail = obj.str("account_email"),
            authMode = obj.str("auth_mode").ifBlank { "none" },
            status = obj.str("status").ifBlank { "disabled" },
            relayUrl = obj.str("relay_url"),
            meshIp = obj.str("mesh_ip"),
            tun = tun,
            tunActive = obj.bool("tun_active", tun?.running == true),
            tunGeneration = (obj["tun_generation"] as? JsonPrimitive)?.longOrNull ?: 0L,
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
    showPeerList: Boolean = true,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    EmbeddedMeshEngine.init(context)

    var localBaseUrl by remember { mutableStateOf(localRootBaseUrl()) }
    var status by remember { mutableStateOf<MeshStatusData?>(null) }
    var reachable by remember { mutableStateOf(true) }
    var loading by remember { mutableStateOf(false) }
    var busyAction by remember { mutableStateOf("") }
    var errorMsg by remember { mutableStateOf("") }
    var groups by remember { mutableStateOf<List<MeshGroupItem>>(emptyList()) }
    var nodes by remember { mutableStateOf<List<MeshNodeItem>>(emptyList()) }
    var pingResults by remember { mutableStateOf<Map<String, MeshPingResult>>(emptyMap()) }
    var qrOpenGroupId by remember { mutableStateOf<String?>(null) }
    var voiceTarget by remember { mutableStateOf<Triple<String, String, Boolean>?>(null) }
    var renameTarget by remember { mutableStateOf<Pair<String?, String>?>(null) }
    var renameDraft by remember { mutableStateOf("") }

    // Account Login / Register (required to enable Mesh; standalone local use needs no login)
    var authOpen by remember { mutableStateOf(true) }
    var authRegister by remember { mutableStateOf(false) }
    var authHandle by remember { mutableStateOf("") }
    var authPassword by remember { mutableStateOf("") }

    // Manual Invite Code fallback drawer (tapping「加入分组」launches camera QR scan directly!)
    var manualJoinOpen by remember { mutableStateOf(false) }
    var joinDraft by remember { mutableStateOf("") }

    fun copyText(label: String, value: String) {
        val manager = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        manager?.setPrimaryClip(ClipData.newPlainText(label, value))
        Toast.makeText(context, "已复制$label", Toast.LENGTH_SHORT).show()
    }

    suspend fun refreshMesh(resolvePort: Boolean = false) {
        loading = true
        val base = if (resolvePort) LocalMeshClient.resolveLocalBaseUrl(context).also { localBaseUrl = it } else localBaseUrl
        LocalMeshClient.fetchStatus(base).fold(
            onSuccess = { cur ->
                reachable = true
                status = cur
                errorMsg = cur.lastError
                if (EmbeddedMeshEngine.isEmbeddedBaseUrl(base) &&
                    !cur.tunActive &&
                    cur.tun?.running != true &&
                    AstmoraVpnService.stateFlow.value.running &&
                    !AstmoraVpnService.isTransitioning()
                ) {
                    AstmoraVpnService.stopAndAwait(context)
                }
                if (cur.status == "ready") {
                    LocalMeshClient.listMeshGroups(base).fold(
                        onSuccess = { list -> groups = list },
                        onFailure = { err -> errorMsg = err.message ?: errorMsg },
                    )
                    if (showPeerList) {
                        LocalMeshClient.listNodes(base).fold(
                            onSuccess = { list -> nodes = list },
                            onFailure = { /* keep previous */ },
                        )
                    }
                } else {
                    groups = emptyList()
                    nodes = emptyList()
                }
            },
            onFailure = {
                reachable = false
                status = null
                groups = emptyList()
                nodes = emptyList()
                errorMsg = ""
            },
        )
        loading = false
    }

    fun submitJoinInput(rawInput: String) {
        val clean = rawInput.trim()
        if (clean.isEmpty() || busyAction.isNotEmpty()) return
        scope.launch {
            busyAction = "join"
            errorMsg = ""
            val base = LocalMeshClient.resolveLocalBaseUrl(context).also { localBaseUrl = it }
            if (parseAstmoraMeshGroupInput(clean) != null) {
                LocalMeshClient.joinMeshGroup(base, clean).fold(
                    onSuccess = { grp ->
                        joinDraft = ""
                        manualJoinOpen = false
                        refreshMesh()
                        onEndpointsChanged()
                        Toast.makeText(context, "已加入账号分组「${grp.name}」", Toast.LENGTH_SHORT).show()
                    },
                    onFailure = { err ->
                        errorMsg = err.message ?: "加入账号分组失败"
                    },
                )
            } else if (isAstmoraMeshPairUri(clean)) {
                LocalMeshClient.redeemPairInvite(base, clean).fold(
                    onSuccess = { msg ->
                        joinDraft = ""
                        manualJoinOpen = false
                        refreshMesh()
                        onEndpointsChanged()
                        Toast.makeText(context, msg, Toast.LENGTH_SHORT).show()
                    },
                    onFailure = { err ->
                        errorMsg = err.message ?: "兑换配对链接失败"
                    },
                )
            } else {
                errorMsg = "未识别为有效的分组邀请码（MG-...）或 astmora://mesh-group?... 二维码"
            }
            busyAction = ""
        }
    }

    val launchGroupCameraScan = rememberQrScanner(
        prompt = "扫描电脑端账号分组邀请二维码",
        onScanned = { scanned ->
            submitJoinInput(scanned)
        },
    )
    val launchGroupAlbumScan = rememberAlbumQrPicker(
        onScanned = { scanned ->
            submitJoinInput(scanned)
        },
    )

    LaunchedEffect(Unit) {
        refreshMesh(resolvePort = true)
    }

    val curStatus = status
    val selfNodeId = curStatus?.nodeId.orEmpty()
    val ownDefaultGroup = groups.firstOrNull { g ->
        g.isAccountDefault && g.ownerAccountId.isNotBlank() && (
            (curStatus?.accountId?.isNotBlank() == true && curStatus.accountId == g.ownerAccountId) ||
                g.members.any { m -> m.nodeId == selfNodeId && m.accountId == g.ownerAccountId }
            )
    }
    val inferredHandle = Regex("[（(]@([^）)]+)[）)]")
        .find(ownDefaultGroup?.name.orEmpty())
        ?.groupValues?.getOrNull(1)?.trim()
        ?.takeIf { it.isNotEmpty() && !it.startsWith("anon_") }
        .orEmpty()
    val effectiveAccountHandle = curStatus?.accountHandle?.trim().orEmpty().ifBlank { inferredHandle }
    val isAccountBound = (curStatus?.authMode == "account" && effectiveAccountHandle.isNotBlank()) ||
        (curStatus?.status == "ready" && ownDefaultGroup != null && effectiveAccountHandle.isNotBlank())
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
        curStatus.status == "ready" && isAccountBound -> {
            badgeText = "内置组网在线"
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
            badgeText = "单机模式"
            badgeColor = colors.mutedForeground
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
                        text = "Mesh 账号组网",
                        color = colors.foreground,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    val subtitle = when {
                        !reachable -> if (EmbeddedMeshNative.loadError.isNotBlank()) {
                            "内置组网引擎加载失败：${EmbeddedMeshNative.loadError}"
                        } else {
                            "本机内核离线，请检查内置组网引擎或在下方高级选项启动「本机内核 (KernelSU chroot)」"
                        }
                        curStatus == null -> "正在读取本机 Mesh 节点状态…"
                        isAccountBound -> "已登录账号 @$effectiveAccountHandle · 同账号设备自动同组"
                        else -> "单机模式（未登录）· 单机自用无需登录，如需组网请先登录或注册账号"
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
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier.padding(top = 3.dp),
                        ) {
                            Text(
                                text = "本机：${curStatus.deviceName.ifBlank { curStatus.nodeId.take(12) }}",
                                color = colors.foreground,
                                fontSize = 11.5.sp,
                                fontWeight = FontWeight.Medium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f, fill = false),
                            )
                            TextButton(
                                label = "改名",
                                enabled = busyAction.isEmpty(),
                            ) {
                                renameTarget = null to curStatus.deviceName
                                renameDraft = curStatus.deviceName
                            }
                        }
                        val idLabel = buildString {
                            if (curStatus.meshIp.isNotBlank()) {
                                append("组网 IP：${curStatus.meshIp} · ")
                            }
                            append("节点：${curStatus.nodeId.take(12)}…（点击复制）")
                        }
                        Text(
                            text = idLabel,
                            color = colors.brandBright,
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier
                                .padding(top = 2.dp)
                                .clickable {
                                    if (curStatus.meshIp.isNotBlank()) {
                                        copyText("组网 IP", curStatus.meshIp)
                                    } else {
                                        copyText("节点 ID", curStatus.nodeId)
                                    }
                                },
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

            // Primary action bar: account login is required before joining groups or using Mesh
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                if (reachable && curStatus != null && curStatus.status == "ready" && isAccountBound) {
                    SmallButton(
                        label = if (busyAction == "join") "加入中…" else "加入分组（扫码）",
                        enabled = busyAction.isEmpty(),
                    ) {
                        errorMsg = ""
                        launchGroupCameraScan()
                    }
                    TonalPillButton(
                        label = "相册扫码",
                        enabled = busyAction.isEmpty(),
                    ) {
                        errorMsg = ""
                        launchGroupAlbumScan()
                    }
                    TextButton(
                        label = if (manualJoinOpen) "收起输入" else "输入邀请码",
                        enabled = busyAction.isEmpty(),
                    ) {
                        manualJoinOpen = !manualJoinOpen
                        errorMsg = ""
                    }
                    TextButton(
                        label = if (busyAction == "unbind") "退出中…" else "退出账号",
                        color = colors.destructive,
                        enabled = busyAction.isEmpty(),
                    ) {
                        scope.launch {
                            busyAction = "unbind"
                            errorMsg = ""
                            LocalMeshClient.unbindAccount(localBaseUrl).fold(
                                onSuccess = {
                                    status = it
                                    groups = emptyList()
                                    nodes = emptyList()
                                    manualJoinOpen = false
                                    authOpen = true
                                    if (EmbeddedMeshEngine.isEmbeddedBaseUrl(localBaseUrl) &&
                                        !it.tunActive &&
                                        AstmoraVpnService.stateFlow.value.running
                                    ) {
                                        AstmoraVpnService.stopAndAwait(context)
                                    }
                                    refreshMesh()
                                    onEndpointsChanged()
                                    Toast.makeText(context, "已退出账号并断开组网", Toast.LENGTH_SHORT).show()
                                },
                                onFailure = { err -> errorMsg = err.message ?: "退出账号失败" },
                            )
                            busyAction = ""
                        }
                    }
                } else if (reachable) {
                    SmallButton(
                        label = if (authOpen) "收起登录" else "登录 / 注册账号",
                        enabled = busyAction.isEmpty(),
                    ) {
                        authOpen = !authOpen
                        errorMsg = ""
                    }
                }

                TextButton(
                    label = if (loading) "刷新中" else "刷新",
                    enabled = !loading && busyAction.isEmpty(),
                ) {
                    scope.launch { refreshMesh(resolvePort = true) }
                }
            }

            // Optional Account Login / Register Drawer
            if (authOpen && reachable && !isAccountBound) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.muted.copy(alpha = 0.45f))
                        .padding(10.dp),
                ) {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        TonalPillButton(label = if (!authRegister) "● 登录账号" else "登录账号") {
                            authRegister = false
                        }
                        TonalPillButton(label = if (authRegister) "● 注册新账号" else "注册新账号") {
                            authRegister = true
                        }
                    }
                    BasicTextField(
                        value = authHandle,
                        onValueChange = { authHandle = it; errorMsg = "" },
                        singleLine = true,
                        textStyle = TextStyle(color = colors.foreground, fontSize = 12.sp),
                        cursorBrush = SolidColor(colors.brandBright),
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(36.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                            .padding(horizontal = 10.dp, vertical = 9.dp),
                        decorationBox = { inner ->
                            Box {
                                if (authHandle.isBlank()) {
                                    Text("账号名（如邮箱或用户名）", color = colors.mutedForeground, fontSize = 12.sp)
                                }
                                inner()
                            }
                        },
                    )
                    BasicTextField(
                        value = authPassword,
                        onValueChange = { authPassword = it; errorMsg = "" },
                        singleLine = true,
                        visualTransformation = PasswordVisualTransformation(),
                        textStyle = TextStyle(color = colors.foreground, fontSize = 12.sp),
                        cursorBrush = SolidColor(colors.brandBright),
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(36.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                            .padding(horizontal = 10.dp, vertical = 9.dp),
                        decorationBox = { inner ->
                            Box {
                                if (authPassword.isBlank()) {
                                    Text("密码（至少 6 位）", color = colors.mutedForeground, fontSize = 12.sp)
                                }
                                inner()
                            }
                        },
                    )
                    SmallButton(
                        label = if (busyAction == "auth") "提交中…" else if (authRegister) "注册并绑定本机" else "登录并绑定本机",
                        enabled = busyAction.isEmpty() && authHandle.isNotBlank() && authPassword.length >= 6,
                    ) {
                        scope.launch {
                            busyAction = "auth"
                            errorMsg = ""
                            LocalMeshClient.authAccount(
                                baseUrl = localBaseUrl,
                                register = authRegister,
                                handle = authHandle,
                                password = authPassword,
                                hubUrl = curStatus?.hubUrl.orEmpty(),
                            ).fold(
                                onSuccess = {
                                    status = it
                                    authHandle = ""
                                    authPassword = ""
                                    authOpen = false
                                    // If running with a local root astmora-server, switch the active
                                    // workbench endpoint to the local server so a newly registered or
                                    // switched account doesn't stay pointed at a previous account's host.
                                    val localProbe = runCatching { LocalRootServerController.probeStatus() }.getOrNull()
                                    if (localProbe?.running == true) {
                                        val localPort = localProbe.port.takeIf { p -> p in 1..65535 }
                                            ?: LOCAL_ROOT_DEFAULT_PORT
                                        ServerEndpointStore.upsertLocalRootEndpoint(
                                            context = context,
                                            port = localPort,
                                            activate = true,
                                        )
                                    }
                                    refreshMesh()
                                    onEndpointsChanged()
                                    Toast.makeText(context, "账号绑定成功", Toast.LENGTH_SHORT).show()
                                },
                                onFailure = { err ->
                                    errorMsg = err.message ?: "账号登录/注册失败"
                                    refreshMesh()
                                },
                            )
                            busyAction = ""
                        }
                    }
                }
            }

            // Manual Invite Code Drawer
            if (manualJoinOpen && reachable) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.muted.copy(alpha = 0.45f))
                        .padding(10.dp),
                ) {
                    Text(
                        text = "手动输入分组邀请码（MG-...）或粘贴扫码链接",
                        color = colors.foreground,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    BasicTextField(
                        value = joinDraft,
                        onValueChange = {
                            joinDraft = it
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
                                if (joinDraft.isBlank()) {
                                    Text(
                                        text = "MG-XXXX-XXXX-XXXX 或 astmora://mesh-group?...",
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
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        TextButton(label = "粘贴剪贴板", enabled = busyAction.isEmpty()) {
                            val manager = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                            val clipText = manager?.primaryClip?.takeIf { it.itemCount > 0 }
                                ?.getItemAt(0)
                                ?.coerceToText(context)?.toString().orEmpty().trim()
                            if (clipText.isNotEmpty()) {
                                joinDraft = clipText
                                errorMsg = ""
                            } else {
                                Toast.makeText(context, "剪贴板为空", Toast.LENGTH_SHORT).show()
                            }
                        }
                        SmallButton(
                            label = if (busyAction == "join") "加入中…" else "确认加入",
                            enabled = busyAction.isEmpty() && joinDraft.isNotBlank(),
                        ) {
                            submitJoinInput(joinDraft)
                        }
                    }
                }
            }

            // Mesh Account Groups List (1 registered account = 1 dedicated group)
            if (reachable && curStatus?.status == "ready") {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(1.dp)
                        .background(colors.border.copy(alpha = 0.58f)),
                )
                Text(
                    text = "Mesh 账号分组 (${groups.size})",
                    color = colors.foreground,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Medium,
                )
                if (groups.isEmpty()) {
                    Text(
                        text = "暂未加入任何账号分组。点击上方「加入分组（扫码）」扫描电脑端分组二维码，或登录你的账号自动入组。",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                    )
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                        groups.forEach { group ->
                            val isOwnGroup = group.isAccountDefault &&
                                group.ownerAccountId.isNotBlank() &&
                                curStatus.accountId == group.ownerAccountId
                            val invCode = group.activeInvite?.code.orEmpty()
                            val invUri = group.activeInvite?.inviteUri.orEmpty().ifBlank {
                                if (invCode.isNotBlank()) "astmora://mesh-group?code=$invCode" else ""
                            }

                            Column(
                                verticalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(10.dp))
                                    .border(1.dp, colors.border.copy(alpha = 0.7f), RoundedCornerShape(10.dp))
                                    .background(colors.muted.copy(alpha = 0.3f))
                                    .padding(10.dp),
                            ) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Text(
                                        text = group.name,
                                        color = colors.foreground,
                                        fontSize = 13.sp,
                                        fontWeight = FontWeight.SemiBold,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                        modifier = Modifier.weight(1f),
                                    )
                                    Text(
                                        text = if (isOwnGroup) "我的账号分组" else "已加入",
                                        color = colors.brandBright,
                                        fontSize = 10.5.sp,
                                    )
                                    Text(
                                        text = "在线 ${group.onlineCount}/${group.memberCount}",
                                        color = colors.mutedForeground,
                                        fontSize = 11.sp,
                                    )
                                    if (!isOwnGroup && selfNodeId.isNotBlank()) {
                                        TextButton(
                                            label = "退出",
                                            color = colors.destructive,
                                            enabled = busyAction.isEmpty(),
                                        ) {
                                            scope.launch {
                                                busyAction = "leave:${group.id}"
                                                LocalMeshClient.removeMeshGroupMember(localBaseUrl, group.id, selfNodeId).fold(
                                                    onSuccess = {
                                                        refreshMesh()
                                                        onEndpointsChanged()
                                                        Toast.makeText(context, "已退出分组「${group.name}」", Toast.LENGTH_SHORT).show()
                                                    },
                                                    onFailure = { err -> errorMsg = err.message ?: "退出分组失败" },
                                                )
                                                busyAction = ""
                                            }
                                        }
                                    }
                                }

                                // Fixed Invite Code + Offline Scannable QR Code (for owner/admin)
                                if (invCode.isNotBlank()) {
                                    Column(
                                        verticalArrangement = Arrangement.spacedBy(6.dp),
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(8.dp))
                                            .background(colors.background.copy(alpha = 0.7f))
                                            .padding(horizontal = 9.dp, vertical = 7.dp),
                                    ) {
                                        Text(
                                            text = "固定邀请码：$invCode",
                                            color = colors.foreground,
                                            fontSize = 11.5.sp,
                                            fontFamily = FontFamily.Monospace,
                                        )
                                        FlowRow(
                                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                                            verticalArrangement = Arrangement.spacedBy(4.dp),
                                        ) {
                                            TonalPillButton(
                                                label = if (qrOpenGroupId == group.id) "收起二维码" else "邀请二维码",
                                            ) {
                                                qrOpenGroupId = if (qrOpenGroupId == group.id) null else group.id
                                            }
                                            TextButton(label = "复制") {
                                                copyText("分组邀请码", invCode)
                                            }
                                            TextButton(
                                                label = if (busyAction == "rot:${group.id}") "刷新中…" else "刷新码",
                                                enabled = busyAction.isEmpty(),
                                            ) {
                                                scope.launch {
                                                    busyAction = "rot:${group.id}"
                                                    LocalMeshClient.rotateMeshGroupInvite(localBaseUrl, group.id).fold(
                                                        onSuccess = {
                                                            refreshMesh()
                                                            Toast.makeText(context, "已刷新固定邀请码，旧码失效", Toast.LENGTH_SHORT).show()
                                                        },
                                                        onFailure = { err -> errorMsg = err.message ?: "刷新邀请码失败" },
                                                    )
                                                    busyAction = ""
                                                }
                                            }
                                        }
                                        if (qrOpenGroupId == group.id && invUri.isNotBlank()) {
                                            val qrBitmap = remember(invUri) { generateQrBitmap(invUri, sizePx = 520) }
                                            if (qrBitmap != null) {
                                                Box(
                                                    contentAlignment = Alignment.Center,
                                                    modifier = Modifier
                                                        .fillMaxWidth()
                                                        .padding(top = 4.dp),
                                                ) {
                                                    Image(
                                                        bitmap = qrBitmap,
                                                        contentDescription = "账号分组邀请二维码",
                                                        modifier = Modifier
                                                            .size(180.dp)
                                                            .clip(RoundedCornerShape(8.dp))
                                                            .background(Color.White)
                                                            .padding(6.dp),
                                                    )
                                                }
                                            }
                                        }
                                    }
                                }

                                // Group Members with zero-auth Remote Control / Switch Host / Ping
                                group.members.forEach { member ->
                                    val isSelf = member.nodeId == selfNodeId
                                    val canRenameMember = isSelf || (
                                        curStatus.accountId.isNotBlank() &&
                                            member.accountId == curStatus.accountId
                                        )
                                    val pingInfo = pingResults[member.nodeId]
                                    val isPhone = member.os.equals("android", ignoreCase = true) ||
                                        member.os.equals("harmonyos", ignoreCase = true)
                                    Column(
                                        verticalArrangement = Arrangement.spacedBy(5.dp),
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(8.dp))
                                            .background(colors.background.copy(alpha = 0.65f))
                                            .padding(horizontal = 9.dp, vertical = 8.dp),
                                    ) {
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(7.dp),
                                            modifier = Modifier.fillMaxWidth(),
                                        ) {
                                            Box(
                                                modifier = Modifier
                                                    .size(8.dp)
                                                    .clip(CircleShape)
                                                    .background(
                                                        if (member.online) colors.statusOnline else colors.mutedForeground,
                                                    ),
                                            )
                                            Column(modifier = Modifier.weight(1f)) {
                                                Row(
                                                    verticalAlignment = Alignment.CenterVertically,
                                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                                ) {
                                                    Text(
                                                        text = member.deviceName,
                                                        color = colors.foreground,
                                                        fontSize = 12.5.sp,
                                                        fontWeight = FontWeight.Medium,
                                                        maxLines = 1,
                                                        overflow = TextOverflow.Ellipsis,
                                                    )
                                                    if (member.meshIp.isNotBlank()) {
                                                        Box(
                                                            modifier = Modifier
                                                                .clip(RoundedCornerShape(4.dp))
                                                                .background(colors.brandBright.copy(alpha = 0.14f))
                                                                .clickable { copyText("组网 IP", member.meshIp) }
                                                                .padding(horizontal = 5.dp, vertical = 1.dp),
                                                        ) {
                                                            Text(
                                                                text = member.meshIp,
                                                                color = colors.brandBright,
                                                                fontSize = 10.sp,
                                                                fontFamily = FontFamily.Monospace,
                                                            )
                                                        }
                                                    }
                                                    if (isSelf) {
                                                        Text(
                                                            text = "本机",
                                                            color = colors.brandBright,
                                                            fontSize = 10.sp,
                                                        )
                                                    }
                                                    if (canRenameMember) {
                                                        TextButton(
                                                            label = "改名",
                                                            enabled = busyAction.isEmpty(),
                                                        ) {
                                                            renameTarget = member.nodeId to member.deviceName
                                                            renameDraft = member.deviceName
                                                        }
                                                    }
                                                }
                                                val ipSummary = summarizeAndroidMemberAddrs(member.directAddrs, member.relayUrl)
                                                val meta = buildString {
                                                    append(if (member.online) "在线" else "离线")
                                                    val sys = listOf(member.os, member.arch)
                                                        .filter { it.isNotBlank() }
                                                        .joinToString("/")
                                                    if (sys.isNotBlank()) append(" · $sys")
                                                    if (pingInfo != null) {
                                                        append(" · ${pingInfo.pathLabel} ${pingInfo.rttMs}ms")
                                                    }
                                                }
                                                Text(
                                                    text = meta,
                                                    color = colors.mutedForeground,
                                                    fontSize = 11.sp,
                                                    maxLines = 1,
                                                    overflow = TextOverflow.Ellipsis,
                                                )
                                                if (ipSummary.displayLine.isNotBlank()) {
                                                    Text(
                                                        text = ipSummary.displayLine,
                                                        color = colors.mutedForeground,
                                                        fontSize = 10.5.sp,
                                                        fontFamily = FontFamily.Monospace,
                                                        maxLines = 1,
                                                        overflow = TextOverflow.Ellipsis,
                                                        modifier = Modifier.clickable {
                                                            copyText(
                                                                "设备 IP",
                                                                ipSummary.primaryCopyIp.ifBlank { member.meshIp },
                                                            )
                                                        },
                                                    )
                                                }
                                            }
                                        }
                                        if (!isSelf && member.online) {
                                            FlowRow(
                                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                                verticalArrangement = Arrangement.spacedBy(4.dp),
                                            ) {
                                                TonalPillButton(
                                                    label = if (busyAction == "ctrl:${member.nodeId}") "连接中" else "远程控制",
                                                    enabled = busyAction.isEmpty(),
                                                ) {
                                                    scope.launch {
                                                        busyAction = "ctrl:${member.nodeId}"
                                                        errorMsg = ""
                                                        LocalMeshClient.openTunnel(localBaseUrl, member.nodeId).fold(
                                                            onSuccess = { tunnel ->
                                                                RemoteDesktopActivity.launchDirect(
                                                                    context = context,
                                                                    deviceId = "local",
                                                                    deviceName = member.deviceName,
                                                                    isPhone = isPhone,
                                                                    hostPlatform = member.os,
                                                                    overrideBaseUrl = tunnel.localUrl,
                                                                    linkLabel = "Mesh 分组",
                                                                )
                                                            },
                                                            onFailure = { err ->
                                                                errorMsg = "连接 ${member.deviceName} 远控失败：${err.message ?: "未知错误"}"
                                                            },
                                                        )
                                                        busyAction = ""
                                                    }
                                                }
                                                SmallButton(
                                                    label = "声控",
                                                    enabled = busyAction.isEmpty(),
                                                ) {
                                                    voiceTarget = Triple(
                                                        member.deviceName.ifBlank { member.nodeId },
                                                        member.deviceName,
                                                        isPhone,
                                                    )
                                                }
                                                SmallButton(
                                                    label = if (busyAction == "tunnel:${member.nodeId}") "切换中" else "切换主机",
                                                    enabled = busyAction.isEmpty(),
                                                ) {
                                                    scope.launch {
                                                        busyAction = "tunnel:${member.nodeId}"
                                                        errorMsg = ""
                                                        LocalMeshClient.openTunnel(localBaseUrl, member.nodeId).fold(
                                                            onSuccess = { tunnel ->
                                                                ServerEndpointStore.upsertMeshTunnelEndpoint(
                                                                    context = context,
                                                                    nodeId = tunnel.nodeId,
                                                                    nodeName = member.deviceName,
                                                                    localUrl = tunnel.localUrl,
                                                                    activate = true,
                                                                ).onSuccess {
                                                                    onEndpointsChanged()
                                                                    Toast.makeText(
                                                                        context,
                                                                        "已切换到 ${member.deviceName}",
                                                                        Toast.LENGTH_SHORT,
                                                                    ).show()
                                                                }.onFailure { err ->
                                                                    errorMsg = err.message ?: "保存隧道地址失败"
                                                                }
                                                            },
                                                            onFailure = { err ->
                                                                errorMsg = "开启 ${member.deviceName} 隧道失败：${err.message ?: "未知错误"}"
                                                            },
                                                        )
                                                        busyAction = ""
                                                    }
                                                }
                                                TextButton(
                                                    label = if (busyAction == "ping:${member.nodeId}") "…" else "Ping",
                                                    enabled = busyAction.isEmpty(),
                                                ) {
                                                    scope.launch {
                                                        busyAction = "ping:${member.nodeId}"
                                                        errorMsg = ""
                                                        LocalMeshClient.pingNode(localBaseUrl, member.nodeId).fold(
                                                            onSuccess = { res ->
                                                                pingResults = pingResults + (member.nodeId to res)
                                                                Toast.makeText(
                                                                    context,
                                                                    "${member.deviceName}：${res.pathLabel} ${res.rttMs} ms",
                                                                    Toast.LENGTH_SHORT,
                                                                ).show()
                                                            },
                                                            onFailure = { err ->
                                                                errorMsg = "${member.deviceName} Ping 失败：${err.message ?: "超时"}"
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
            }
        }
    }

    renameTarget?.let { (targetNodeId, _) ->
        AlertDialog(
            onDismissRequest = { renameTarget = null },
            containerColor = colors.card,
            title = {
                Text(
                    text = if (targetNodeId == null || targetNodeId == selfNodeId) "修改本机设备名" else "修改设备名称",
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
                    val nextName = renameDraft.trim()
                    val nodeIdToRename = targetNodeId
                    renameTarget = null
                    scope.launch {
                        busyAction = "rename"
                        errorMsg = ""
                        val res = if (nodeIdToRename == null) {
                            LocalMeshClient.renameSelfDevice(localBaseUrl, nextName)
                        } else {
                            LocalMeshClient.renameMeshNode(localBaseUrl, nodeIdToRename, nextName)
                        }
                        res.fold(
                            onSuccess = { savedName ->
                                refreshMesh()
                                onEndpointsChanged()
                                Toast.makeText(context, "已改名为「$savedName」", Toast.LENGTH_SHORT).show()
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
                TextButton("取消") { renameTarget = null }
            },
        )
    }

    voiceTarget?.let { (devId, devName, isPhone) ->
        MeshLiveControlSheet(
            context = context,
            initialDeviceId = devId,
            initialDeviceName = devName,
            initialIsPhone = isPhone,
            onDismiss = { voiceTarget = null },
        )
    }
}

internal data class AndroidMemberAddrSummary(
    val displayLine: String,
    val primaryCopyIp: String,
)

internal fun summarizeAndroidMemberAddrs(
    directAddrs: List<String>,
    relayUrl: String,
): AndroidMemberAddrSummary {
    val lanIps = LinkedHashSet<String>()
    val wanV4 = LinkedHashSet<String>()
    val wanV6 = LinkedHashSet<String>()

    for (raw in directAddrs) {
        val ip = stripAndroidSocketPort(raw) ?: continue
        val lower = ip.lowercase()
        val parts = lower.split('.')
        if (parts.size == 4 && parts.all { it.toIntOrNull() in 0..255 }) {
            val a = parts[0].toInt()
            val b = parts[1].toInt()
            val c = parts[2].toInt()
            if (a == 0 || a == 127 || (a == 169 && b == 254) || a >= 224) continue
            if ((a == 100 && b == 88) || (a == 10 && b == 123 && c == 45)) continue
            val isLan = a == 10 ||
                (a == 172 && b in 16..31) ||
                (a == 192 && b == 168) ||
                (a == 100 && b in 64..127)
            if (isLan) lanIps.add(ip) else wanV4.add(ip)
        } else if (lower.contains(':')) {
            if (lower == "::" || lower == "::1" || lower.startsWith("fe80:") || lower.startsWith("ff")) continue
            if (lower.startsWith("fc") || lower.startsWith("fd")) lanIps.add(ip) else wanV6.add(ip)
        }
    }

    val relayHost = runCatching {
        val trimmed = relayUrl.trim()
        if (trimmed.isBlank()) "" else java.net.URI(trimmed).host.orEmpty()
    }.getOrDefault("")

    val wanList = wanV4.toList() + wanV6.toList()
    val segs = mutableListOf<String>()
    if (lanIps.isNotEmpty()) segs.add("内网 ${lanIps.first()}")
    if (wanList.isNotEmpty()) segs.add("公网 ${wanList.first()}")
    if (relayHost.isNotBlank()) segs.add("中继 $relayHost")

    return AndroidMemberAddrSummary(
        displayLine = segs.joinToString(" · "),
        primaryCopyIp = lanIps.firstOrNull() ?: wanList.firstOrNull().orEmpty(),
    )
}

private fun stripAndroidSocketPort(raw: String): String? {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return null
    if (trimmed.startsWith('[')) {
        val end = trimmed.indexOf(']')
        return if (end > 1) trimmed.substring(1, end).trim() else null
    }
    val firstColon = trimmed.indexOf(':')
    val lastColon = trimmed.lastIndexOf(':')
    return if (firstColon != -1 && firstColon == lastColon) {
        trimmed.substring(0, lastColon).trim()
    } else {
        trimmed
    }
}
