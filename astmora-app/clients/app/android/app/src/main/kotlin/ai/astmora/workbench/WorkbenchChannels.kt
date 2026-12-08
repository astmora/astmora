package ai.astmora.workbench

import android.content.Context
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
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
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
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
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
import java.net.URLEncoder

internal data class ChannelItem(
    val id: String,
    val kind: String,
    val kindLabel: String,
    val name: String,
    val enabled: Boolean,
    val defaultAgentId: String,
    val requireBinding: Boolean,
    val allowedPeers: List<String>,
    val sessionMode: String,
    val configStrings: Map<String, String>,
    val secretFlags: Map<String, Boolean>,
    val webhookPath: String,
    val state: String,
    val connectedAccount: String,
    val lastError: String,
    val inboundCount: Long,
    val outboundCount: Long,
) {
    fun hasSecret(field: String): Boolean = secretFlags["has_$field"] == true
}

internal data class ChannelBindingItem(
    val id: String,
    val channelId: String,
    val externalUserId: String,
    val agentId: String,
    val userAlias: String,
)

internal data class LegacyOpeniLinkBindingItem(
    val openId: String,
    val agentId: String,
    val userAlias: String,
)

internal data class ChannelBindingsBundle(
    val bindings: List<ChannelBindingItem>,
    val legacyOpeniLinkBindings: List<LegacyOpeniLinkBindingItem>,
)

internal data class WechatQrStatus(
    val status: String,
    val qrcodeToken: String,
    val qrContent: String,
    val ilinkBotId: String,
    val ilinkUserId: String,
    val message: String,
)

internal data class WeComAiBotStatusItem(
    val enabled: Boolean,
    val configured: Boolean,
    val credentialSaved: Boolean,
    val connected: Boolean,
    val authenticated: Boolean,
    val state: String,
    val botId: String,
    val wsUrl: String,
    val defaultAgentId: String,
    val welcomeText: String,
    val lastError: String,
    val messagesReceived: Long,
    val messagesReplied: Long,
)

private data class ChannelKindMeta(
    val kind: String,
    val label: String,
    val badge: String,
    val summary: String,
)

private val ANDROID_CHANNEL_KINDS = listOf(
    ChannelKindMeta(
        kind = "wechat_ilink",
        label = "个人微信",
        badge = "OpeniLink 扫码",
        summary = "手机微信扫码即连，支持正在输入显示，无需公网 IP",
    ),
    ChannelKindMeta(
        kind = "wecom",
        label = "企业微信应用",
        badge = "自建应用回调",
        summary = "企微加密回调 + 主动推送 / 群机器人 Webhook",
    ),
    ChannelKindMeta(
        kind = "feishu",
        label = "飞书 / Lark",
        badge = "事件订阅 v2",
        summary = "支持挑战校验、可选事件加密与回复原消息",
    ),
    ChannelKindMeta(
        kind = "telegram",
        label = "Telegram Bot",
        badge = "长轮询",
        summary = "填写 Bot Token 自动长轮询收发，无需公网 IP",
    ),
    ChannelKindMeta(
        kind = "webhook",
        label = "通用 Webhook",
        badge = "钉钉 / QQ / 自定义",
        summary = "HMAC-SHA256 / Bearer 鉴权，同步或异步回调",
    ),
)

private fun channelKindMeta(kind: String): ChannelKindMeta =
    ANDROID_CHANNEL_KINDS.firstOrNull { it.kind == kind } ?: ANDROID_CHANNEL_KINDS.last()

private fun JsonObject.jStr(key: String, default: String = ""): String =
    (this[key] as? JsonPrimitive)?.takeUnless { it is JsonNull }?.contentOrNull ?: default

private fun JsonObject.jBool(key: String, default: Boolean = false): Boolean =
    (this[key] as? JsonPrimitive)?.booleanOrNull ?: default

private fun JsonObject.jLong(key: String, default: Long = 0L): Long =
    (this[key] as? JsonPrimitive)?.longOrNull ?: default

private fun JsonObject.jObj(key: String): JsonObject? = this[key] as? JsonObject

private fun JsonObject.jArr(key: String): JsonArray? = this[key] as? JsonArray

private fun parseChannelObj(obj: JsonObject): ChannelItem? {
    val id = obj.jStr("id").trim()
    if (id.isBlank()) return null
    val cfgObj = obj.jObj("config")
    val cfgStrings = linkedMapOf<String, String>()
    val secretFlags = linkedMapOf<String, Boolean>()
    if (cfgObj != null) {
        for ((k, v) in cfgObj) {
            val prim = v as? JsonPrimitive ?: continue
            if (prim is JsonNull) continue
            if (k.startsWith("has_")) {
                secretFlags[k] = prim.booleanOrNull == true
            } else if (prim.isString) {
                cfgStrings[k] = prim.content
            } else {
                cfgStrings[k] = prim.content
            }
        }
    }
    val statusObj = obj.jObj("status")
    val peers = obj.jArr("allowed_peers")
        .orEmpty()
        .mapNotNull { (it as? JsonPrimitive)?.contentOrNull?.trim() }
        .filter { it.isNotEmpty() }

    val kind = obj.jStr("kind", "webhook")
    return ChannelItem(
        id = id,
        kind = kind,
        kindLabel = obj.jStr("kind_label").ifBlank { channelKindMeta(kind).label },
        name = obj.jStr("name").ifBlank { channelKindMeta(kind).label },
        enabled = obj.jBool("enabled", true),
        defaultAgentId = obj.jStr("default_agent_id", "intelligence-hub"),
        requireBinding = obj.jBool("require_binding", false),
        allowedPeers = peers,
        sessionMode = obj.jStr("session_mode", "per_peer"),
        configStrings = cfgStrings,
        secretFlags = secretFlags,
        webhookPath = obj.jStr("webhook_path"),
        state = statusObj?.jStr("state", "stopped") ?: "stopped",
        connectedAccount = statusObj?.jStr("connected_account") ?: "",
        lastError = statusObj?.jStr("last_error") ?: "",
        inboundCount = statusObj?.jLong("inbound_count", 0L) ?: 0L,
        outboundCount = statusObj?.jLong("outbound_count", 0L) ?: 0L,
    )
}

internal fun parseChannelsListJson(raw: String): List<ChannelItem> {
    val root = parseApiJsonObject(raw) ?: return emptyList()
    val arr = root.jArr("channels") ?: return emptyList()
    return arr.mapNotNull { el -> (el as? JsonObject)?.let(::parseChannelObj) }
}

internal fun parseChannelSingleJson(raw: String): ChannelItem? {
    val root = parseApiJsonObject(raw) ?: return null
    val chObj = root.jObj("channel") ?: root
    return parseChannelObj(chObj)
}

internal fun parseChannelBindingsJson(raw: String): ChannelBindingsBundle {
    val root = parseApiJsonObject(raw) ?: return ChannelBindingsBundle(emptyList(), emptyList())
    val bindings = root.jArr("bindings").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val id = row.jStr("id").trim()
        val extId = row.jStr("external_user_id").trim()
        if (id.isBlank() || extId.isBlank()) return@mapNotNull null
        ChannelBindingItem(
            id = id,
            channelId = row.jStr("channel_id", "*"),
            externalUserId = extId,
            agentId = row.jStr("agent_id", "intelligence-hub"),
            userAlias = row.jStr("user_alias"),
        )
    }
    val legacy = root.jArr("legacy_openilink_bindings").orEmpty().mapNotNull { el ->
        val row = el as? JsonObject ?: return@mapNotNull null
        val openId = row.jStr("open_id").trim()
        if (openId.isBlank()) return@mapNotNull null
        LegacyOpeniLinkBindingItem(
            openId = openId,
            agentId = row.jStr("agent_id"),
            userAlias = row.jStr("user_alias"),
        )
    }
    return ChannelBindingsBundle(bindings, legacy)
}

internal fun parseWechatQrJson(raw: String): WechatQrStatus? {
    val root = parseApiJsonObject(raw) ?: return null
    val qrObj = root.jObj("qr") ?: root
    return WechatQrStatus(
        status = qrObj.jStr("status", "idle"),
        qrcodeToken = qrObj.jStr("qrcode_token"),
        qrContent = qrObj.jStr("qr_content"),
        ilinkBotId = qrObj.jStr("ilink_bot_id"),
        ilinkUserId = qrObj.jStr("ilink_user_id"),
        message = qrObj.jStr("message"),
    )
}

internal fun parseWeComAiBotStatusJson(raw: String): WeComAiBotStatusItem? {
    val root = parseApiJsonObject(raw) ?: return null
    val obj = root.jObj("status") ?: root
    return WeComAiBotStatusItem(
        enabled = obj.jBool("enabled", false),
        configured = obj.jBool("configured", false),
        credentialSaved = obj.jBool("credential_saved", false),
        connected = obj.jBool("connected", false),
        authenticated = obj.jBool("authenticated", false),
        state = obj.jStr("state", "stopped"),
        botId = obj.jStr("bot_id"),
        wsUrl = obj.jStr("ws_url"),
        defaultAgentId = obj.jStr("default_agent_id", "intelligence-hub"),
        welcomeText = obj.jStr("welcome_text"),
        lastError = obj.jStr("last_error"),
        messagesReceived = obj.jLong("messages_received", 0L),
        messagesReplied = obj.jLong("messages_replied", 0L),
    )
}

private fun extractApiErrorMessage(rawBody: String, fallback: String): String {
    val obj = parseApiJsonObject(rawBody)
    val msg = obj?.jStr("message")?.trim().orEmpty()
    if (msg.isNotEmpty()) return msg
    val err = obj?.jStr("error")?.trim().orEmpty()
    if (err.isNotEmpty()) return err
    return fallback
}

private object ChannelsApi {
    private fun enc(raw: String): String =
        URLEncoder.encode(raw, "UTF-8").replace("+", "%20")

    suspend fun listChannels(): Result<List<ChannelItem>> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = WorkbenchApi.request("/api/channels")
            if (code !in 200..299) error(extractApiErrorMessage(body, "读取消息通道列表失败 ($code)"))
            parseChannelsListJson(body)
        }
    }

    suspend fun createChannel(
        kind: String,
        name: String,
        defaultAgentId: String,
        sessionMode: String,
        requireBinding: Boolean,
        allowedPeers: List<String>,
        settings: Map<String, String>,
    ): Result<ChannelItem> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("kind", kind)
                put("name", name)
                put("enabled", true)
                put("default_agent_id", defaultAgentId)
                put("session_mode", sessionMode)
                put("require_binding", requireBinding)
                put("allowed_peers", buildJsonArray { allowedPeers.forEach { add(JsonPrimitive(it)) } })
                put("config", buildJsonObject {
                    settings.forEach { (k, v) -> put(k, v) }
                })
            }
            val (code, body) = WorkbenchApi.request("/api/channels", "POST", payload)
            if (code !in 200..299) error(extractApiErrorMessage(body, "创建消息通道失败 ($code)"))
            parseChannelSingleJson(body) ?: error("返回数据解析失败")
        }
    }

    suspend fun updateChannel(
        id: String,
        name: String,
        defaultAgentId: String,
        sessionMode: String,
        requireBinding: Boolean,
        allowedPeers: List<String>,
        settings: Map<String, String>,
    ): Result<ChannelItem> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("name", name)
                put("default_agent_id", defaultAgentId)
                put("session_mode", sessionMode)
                put("require_binding", requireBinding)
                put("allowed_peers", buildJsonArray { allowedPeers.forEach { add(JsonPrimitive(it)) } })
                put("config", buildJsonObject {
                    settings.forEach { (k, v) -> put(k, v) }
                })
            }
            val (code, body) = WorkbenchApi.request("/api/channels/${enc(id)}", "PUT", payload)
            if (code !in 200..299) error(extractApiErrorMessage(body, "保存通道配置失败 ($code)"))
            parseChannelSingleJson(body) ?: error("返回数据解析失败")
        }
    }

    suspend fun deleteChannel(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = WorkbenchApi.request("/api/channels/${enc(id)}", "DELETE")
            if (code !in 200..299) error(extractApiErrorMessage(body, "删除通道失败 ($code)"))
        }
    }

    suspend fun toggleChannel(id: String, enabled: Boolean): Result<ChannelItem> =
        withContext(Dispatchers.IO) {
            runCatching {
                val payload = buildJsonObject { put("enabled", enabled) }
                val (code, body) = WorkbenchApi.request("/api/channels/${enc(id)}/toggle", "POST", payload)
                if (code !in 200..299) error(extractApiErrorMessage(body, "切换通道状态失败 ($code)"))
                parseChannelSingleJson(body) ?: error("返回数据解析失败")
            }
        }

    suspend fun restartChannel(id: String): Result<ChannelItem> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = WorkbenchApi.request("/api/channels/${enc(id)}/restart", "POST", JsonObject(emptyMap()))
            if (code !in 200..299) error(extractApiErrorMessage(body, "重启通道失败 ($code)"))
            parseChannelSingleJson(body) ?: error("返回数据解析失败")
        }
    }

    suspend fun testChannel(id: String, to: String, text: String): Result<Unit> =
        withContext(Dispatchers.IO) {
            runCatching {
                val payload = buildJsonObject {
                    put("to", to)
                    put("text", text)
                }
                val (code, body) = WorkbenchApi.request("/api/channels/${enc(id)}/test", "POST", payload)
                if (code !in 200..299) error(extractApiErrorMessage(body, "测试发送失败 ($code)"))
            }
        }

    suspend fun startWechatQr(id: String): Result<WechatQrStatus> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = WorkbenchApi.request(
                "/api/channels/${enc(id)}/wechat/qr",
                "POST",
                JsonObject(emptyMap()),
                readTimeoutMs = 20_000L,
            )
            if (code !in 200..299) error(extractApiErrorMessage(body, "获取微信二维码失败 ($code)"))
            parseWechatQrJson(body) ?: error("二维码返回数据无效")
        }
    }

    suspend fun pollWechatQr(id: String): Result<WechatQrStatus> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = WorkbenchApi.request("/api/channels/${enc(id)}/wechat/qr")
            if (code !in 200..299) error(extractApiErrorMessage(body, "查询扫码状态失败 ($code)"))
            parseWechatQrJson(body) ?: error("扫码状态解析失败")
        }
    }

    suspend fun logoutWechat(id: String): Result<ChannelItem> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = WorkbenchApi.request("/api/channels/${enc(id)}/wechat/logout", "POST", JsonObject(emptyMap()))
            if (code !in 200..299) error(extractApiErrorMessage(body, "退出微信登录失败 ($code)"))
            parseChannelSingleJson(body) ?: error("返回数据解析失败")
        }
    }

    suspend fun listBindings(): Result<ChannelBindingsBundle> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = WorkbenchApi.request("/api/channels/bindings")
            if (code !in 200..299) error(extractApiErrorMessage(body, "读取路由绑定失败 ($code)"))
            parseChannelBindingsJson(body)
        }
    }

    suspend fun upsertBinding(
        channelId: String,
        externalUserId: String,
        agentId: String,
        userAlias: String,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("channel_id", channelId)
                put("external_user_id", externalUserId)
                put("agent_id", agentId)
                put("user_alias", userAlias)
            }
            val (code, body) = WorkbenchApi.request("/api/channels/bindings", "POST", payload)
            if (code !in 200..299) error(extractApiErrorMessage(body, "保存绑定失败 ($code)"))
        }
    }

    suspend fun deleteBinding(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = WorkbenchApi.request("/api/channels/bindings/${enc(id)}", "DELETE")
            if (code !in 200..299) error(extractApiErrorMessage(body, "删除绑定失败 ($code)"))
        }
    }

    suspend fun getWeComAiBotStatus(): Result<WeComAiBotStatusItem> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = WorkbenchApi.request("/api/wecom/status")
            if (code !in 200..299) error(extractApiErrorMessage(body, "读取企微智能机器人状态失败 ($code)"))
            parseWeComAiBotStatusJson(body) ?: error("企微状态解析失败")
        }
    }

    suspend fun updateWeComAiBotConfig(
        enabled: Boolean,
        botId: String,
        secret: String,
        defaultAgentId: String,
        welcomeText: String,
    ): Result<WeComAiBotStatusItem> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                put("enabled", enabled)
                put("bot_id", botId)
                if (secret.isNotBlank()) put("secret", secret)
                put("default_agent_id", defaultAgentId)
                put("welcome_text", welcomeText)
            }
            val (code, body) = WorkbenchApi.request("/api/wecom/config", "PUT", payload)
            if (code !in 200..299) error(extractApiErrorMessage(body, "保存企微机器人配置失败 ($code)"))
            parseWeComAiBotStatusJson(body) ?: error("企微状态解析失败")
        }
    }

    suspend fun reconnectWeComAiBot(): Result<WeComAiBotStatusItem> = withContext(Dispatchers.IO) {
        runCatching {
            val (code, body) = WorkbenchApi.request("/api/wecom/reconnect", "POST", JsonObject(emptyMap()))
            if (code !in 200..299) error(extractApiErrorMessage(body, "重连企微机器人失败 ($code)"))
            parseWeComAiBotStatusJson(body) ?: error("企微状态解析失败")
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ChannelsManagerPanel(
    context: Context,
    serverConfigRevision: Int,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()

    var loading by remember { mutableStateOf(true) }
    var busyId by remember { mutableStateOf("") }
    var errorText by remember { mutableStateOf("") }
    var noticeText by remember { mutableStateOf("") }

    var channels by remember { mutableStateOf<List<ChannelItem>>(emptyList()) }
    var bindingsBundle by remember {
        mutableStateOf(ChannelBindingsBundle(emptyList(), emptyList()))
    }
    var agents by remember { mutableStateOf<List<AgentSummary>>(emptyList()) }
    var wecomBot by remember { mutableStateOf<WeComAiBotStatusItem?>(null) }
    var qrMap by remember { mutableStateOf<Map<String, WechatQrStatus>>(emptyMap()) }

    // Dialog states
    var editorOpen by remember { mutableStateOf(false) }
    var editingChannel by remember { mutableStateOf<ChannelItem?>(null) }
    var editorKind by remember { mutableStateOf("wechat_ilink") }

    var testTarget by remember { mutableStateOf<ChannelItem?>(null) }
    var bindingOpen by remember { mutableStateOf(false) }
    var wecomModalOpen by remember { mutableStateOf(false) }

    suspend fun reloadAll() {
        loading = true
        val chRes = ChannelsApi.listChannels()
        val bindRes = ChannelsApi.listBindings()
        val botRes = ChannelsApi.getWeComAiBotStatus()
        val agentsRes = WorkbenchApi.agents()
        chRes.onSuccess { channels = it }.onFailure { errorText = it.message ?: "读取通道失败" }
        bindRes.onSuccess { bindingsBundle = it }
        botRes.onSuccess { wecomBot = it }
        agentsRes.onSuccess { agents = it }
        loading = false
    }

    LaunchedEffect(serverConfigRevision) {
        errorText = ""
        reloadAll()
    }

    // Poll active WeChat QR login states every 2 seconds until confirmed/expired
    val activeQrIds = qrMap.entries
        .filter { (_, q) -> q.status == "wait" || q.status == "scanned" }
        .map { it.key }
        .sorted()
        .joinToString(",")

    LaunchedEffect(activeQrIds) {
        if (activeQrIds.isBlank()) return@LaunchedEffect
        val ids = activeQrIds.split(",").filter { it.isNotBlank() }
        while (true) {
            delay(2_000L)
            var confirmedAny = false
            for (cid in ids) {
                ChannelsApi.pollWechatQr(cid).onSuccess { qr ->
                    qrMap = qrMap + (cid to qr)
                    if (qr.status == "confirmed") {
                        confirmedAny = true
                        noticeText = "个人微信扫码登录成功，通道已启用。"
                    }
                }
            }
            if (confirmedAny) {
                reloadAll()
                break
            }
        }
    }

    val activeBaseUrl = remember(serverConfigRevision) {
        ServerEndpointStore.activeBaseUrl(context).trimEnd('/')
    }

    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        if (errorText.isNotBlank() || noticeText.isNotBlank()) {
            val isErr = errorText.isNotBlank()
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(
                        if (isErr) colors.destructive.copy(alpha = 0.12f)
                        else colors.brand.copy(alpha = 0.12f),
                    )
                    .border(
                        1.dp,
                        if (isErr) colors.destructive.copy(alpha = 0.35f)
                        else colors.brand.copy(alpha = 0.35f),
                        RoundedCornerShape(10.dp),
                    )
                    .padding(horizontal = 12.dp, vertical = 8.dp),
            ) {
                Text(
                    text = if (isErr) errorText else noticeText,
                    color = if (isErr) colors.destructive else colors.brand,
                    fontSize = 12.sp,
                )
            }
        }

        // 1. WeCom AI Bot Long-Connection Card
        Text(
            text = "企业微信智能机器人（长连接）",
            color = colors.foreground,
            fontSize = 13.sp,
            fontWeight = FontWeight.Medium,
        )
        CardShell {
            Column(
                verticalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(14.dp),
            ) {
                val bot = wecomBot
                val (badgeLabel, badgeColor) = when {
                    bot?.authenticated == true -> "已连接" to colors.statusOnline
                    bot?.enabled == true && (bot.state == "auth_failed" || bot.state == "disconnected") ->
                        "异常" to colors.destructive
                    bot?.enabled == true -> "连接中" to colors.statusWarning
                    else -> "未启用" to colors.mutedForeground
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.weight(1f),
                    ) {
                        Text(
                            text = "WeCom AI Bot",
                            color = colors.foreground,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        StatusPill(label = badgeLabel, color = badgeColor)
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        TextButton(label = "配置", enabled = busyId.isBlank()) {
                            haptics.tick()
                            wecomModalOpen = true
                        }
                        if (bot?.configured == true) {
                            TextButton(
                                label = if (busyId == "wecom-aibot") "重连中" else "重连",
                                enabled = busyId.isBlank(),
                            ) {
                                haptics.tick()
                                scope.launch {
                                    busyId = "wecom-aibot"
                                    errorText = ""
                                    ChannelsApi.reconnectWeComAiBot().fold(
                                        onSuccess = {
                                            wecomBot = it
                                            noticeText = "已触发企业微信智能机器人重新连接"
                                        },
                                        onFailure = { errorText = it.message ?: "重连失败" },
                                    )
                                    busyId = ""
                                }
                            }
                        }
                    }
                }
                Text(
                    text = if (bot == null) {
                        "正在读取状态..."
                    } else {
                        "Bot ID：${bot.botId.ifBlank { "未配置" }} · 智能体：${bot.defaultAgentId} · 收/发：${bot.messagesReceived}/${bot.messagesReplied}"
                    },
                    color = colors.mutedForeground,
                    fontSize = 11.5.sp,
                )
                if (bot != null && bot.lastError.isNotBlank()) {
                    Text(
                        text = "错误：${bot.lastError}",
                        color = colors.destructive,
                        fontSize = 11.5.sp,
                    )
                }
            }
        }

        // 2. Quick Create Multi-Channel Section
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
            modifier = Modifier
                .fillMaxWidth()
                .padding(top = 4.dp),
        ) {
            Text(
                text = "接入新消息通道",
                color = colors.foreground,
                fontSize = 13.sp,
                fontWeight = FontWeight.Medium,
            )
            TextButton(label = if (loading) "刷新中" else "刷新", enabled = !loading) {
                haptics.tick()
                scope.launch {
                    errorText = ""
                    reloadAll()
                }
            }
        }
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            ANDROID_CHANNEL_KINDS.forEach { meta ->
                Column(
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.card)
                        .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                        .clickable {
                            haptics.tick()
                            editingChannel = null
                            editorKind = meta.kind
                            errorText = ""
                            editorOpen = true
                        }
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Text(
                                text = meta.label,
                                color = colors.foreground,
                                fontSize = 13.5.sp,
                                fontWeight = FontWeight.Medium,
                            )
                            Text(
                                text = meta.badge,
                                color = colors.brand,
                                fontSize = 10.5.sp,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(6.dp))
                                    .background(colors.brand.copy(alpha = 0.12f))
                                    .padding(horizontal = 6.dp, vertical = 2.dp),
                            )
                        }
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_plus),
                            contentDescription = "新增 ${meta.label}",
                            tint = colors.mutedForeground,
                            modifier = Modifier.size(15.dp),
                        )
                    }
                    Text(
                        text = meta.summary,
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                    )
                }
            }
        }

        // 3. Configured Channels List
        Text(
            text = "已配置通道 (${channels.size})",
            color = colors.foreground,
            fontSize = 13.sp,
            fontWeight = FontWeight.Medium,
            modifier = Modifier.padding(top = 4.dp),
        )
        if (channels.isEmpty() && !loading) {
            CardShell {
                Text(
                    text = "还没有配置通道。点击上方「个人微信」创建后，在手机上即可生成二维码并保存到相册用微信扫一扫登录。",
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    modifier = Modifier.padding(14.dp),
                )
            }
        } else {
            channels.forEach { ch ->
                val isBusy = busyId == ch.id
                val meta = channelKindMeta(ch.kind)
                val (stLabel, stColor) = when (ch.state) {
                    "connected" -> "已连接" to colors.statusOnline
                    "waiting_qr" -> "等待扫码" to colors.statusWarning
                    "starting" -> "连接中" to colors.brand
                    "error" -> "异常" to colors.destructive
                    else -> "已停用" to colors.mutedForeground
                }
                val qr = qrMap[ch.id]
                CardShell {
                    Column(
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(14.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                modifier = Modifier.weight(1f),
                            ) {
                                Text(
                                    text = ch.name,
                                    color = colors.foreground,
                                    fontSize = 14.sp,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    text = meta.label,
                                    color = colors.mutedForeground,
                                    fontSize = 10.5.sp,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(6.dp))
                                        .background(colors.muted)
                                        .padding(horizontal = 6.dp, vertical = 2.dp),
                                )
                            }
                            StatusPill(label = stLabel, color = stColor)
                        }

                        Text(
                            text = buildString {
                                append("智能体: ${ch.defaultAgentId}")
                                append(" · 会话: ${if (ch.sessionMode == "main") "共享主会话" else "按用户隔离"}")
                                if (ch.connectedAccount.isNotBlank()) {
                                    append(" · 账号: ${ch.connectedAccount}")
                                }
                                append(" · 收/发: ${ch.inboundCount}/${ch.outboundCount}")
                            },
                            color = colors.mutedForeground,
                            fontSize = 11.5.sp,
                        )

                        if (ch.lastError.isNotBlank()) {
                            Text(
                                text = "最近错误：${ch.lastError}",
                                color = colors.destructive,
                                fontSize = 11.5.sp,
                            )
                        }

                        if (ch.webhookPath.isNotBlank()) {
                            val fullUrl = "$activeBaseUrl${ch.webhookPath}"
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(colors.muted.copy(alpha = 0.65f))
                                    .padding(horizontal = 10.dp, vertical = 6.dp),
                            ) {
                                Text(
                                    text = fullUrl,
                                    color = colors.foreground,
                                    fontFamily = FontFamily.Monospace,
                                    fontSize = 10.5.sp,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier
                                        .weight(1f)
                                        .padding(end = 8.dp),
                                )
                                TextButton(label = "复制") {
                                    copyText(fullUrl)
                                }
                            }
                        }

                        // Action row
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            if (ch.enabled) {
                                TextButton(label = "停用", enabled = !isBusy) {
                                    scope.launch {
                                        busyId = ch.id
                                        errorText = ""
                                        ChannelsApi.toggleChannel(ch.id, false).fold(
                                            onSuccess = { reloadAll() },
                                            onFailure = { errorText = it.message ?: "停用失败" },
                                        )
                                        busyId = ""
                                    }
                                }
                            } else {
                                SmallButton(label = "启用", enabled = !isBusy) {
                                    scope.launch {
                                        busyId = ch.id
                                        errorText = ""
                                        ChannelsApi.toggleChannel(ch.id, true).fold(
                                            onSuccess = { reloadAll() },
                                            onFailure = { errorText = it.message ?: "启用失败" },
                                        )
                                        busyId = ""
                                    }
                                }
                            }

                            if (ch.kind == "wechat_ilink") {
                                SmallButton(
                                    label = if (ch.hasSecret("bot_token")) "重新扫码" else "扫码登录",
                                    enabled = !isBusy,
                                ) {
                                    haptics.tick()
                                    scope.launch {
                                        busyId = ch.id
                                        errorText = ""
                                        ChannelsApi.startWechatQr(ch.id).fold(
                                            onSuccess = { qr -> qrMap = qrMap + (ch.id to qr) },
                                            onFailure = { errorText = it.message ?: "获取二维码失败" },
                                        )
                                        busyId = ""
                                    }
                                }
                                if (ch.hasSecret("bot_token")) {
                                    TextButton(label = "退出登录", enabled = !isBusy) {
                                        scope.launch {
                                            busyId = ch.id
                                            errorText = ""
                                            ChannelsApi.logoutWechat(ch.id).fold(
                                                onSuccess = {
                                                    qrMap = qrMap - ch.id
                                                    noticeText = "已退出微信登录"
                                                    reloadAll()
                                                },
                                                onFailure = { errorText = it.message ?: "退出失败" },
                                            )
                                            busyId = ""
                                        }
                                    }
                                }
                            }

                            TextButton(label = "测试", enabled = !isBusy) {
                                testTarget = ch
                                errorText = ""
                            }

                            TextButton(label = "编辑", enabled = !isBusy) {
                                editingChannel = ch
                                editorKind = ch.kind
                                errorText = ""
                                editorOpen = true
                            }

                            TextButton(label = "重启", enabled = !isBusy) {
                                scope.launch {
                                    busyId = ch.id
                                    errorText = ""
                                    ChannelsApi.restartChannel(ch.id).fold(
                                        onSuccess = {
                                            noticeText = "已重启「${ch.name}」"
                                            reloadAll()
                                        },
                                        onFailure = { errorText = it.message ?: "重启失败" },
                                    )
                                    busyId = ""
                                }
                            }

                            TextButton(label = "删除", color = colors.destructive, enabled = !isBusy) {
                                scope.launch {
                                    busyId = ch.id
                                    errorText = ""
                                    ChannelsApi.deleteChannel(ch.id).fold(
                                        onSuccess = {
                                            qrMap = qrMap - ch.id
                                            noticeText = "已删除「${ch.name}」"
                                            reloadAll()
                                        },
                                        onFailure = { errorText = it.message ?: "删除失败" },
                                    )
                                    busyId = ""
                                }
                            }
                        }

                        // Native QR login box for WeChat OpeniLink
                        if (ch.kind == "wechat_ilink" && qr != null && qr.status != "idle") {
                            val qrBmp = remember(qr.qrContent) { generateQrBitmap(qr.qrContent, 520) }
                            Column(
                                horizontalAlignment = Alignment.CenterHorizontally,
                                verticalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(colors.muted.copy(alpha = 0.5f))
                                    .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                                    .padding(12.dp),
                            ) {
                                if (qrBmp != null && qr.status != "confirmed") {
                                    Box(
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(10.dp))
                                            .background(Color.White)
                                            .padding(8.dp),
                                    ) {
                                        Image(
                                            bitmap = qrBmp,
                                            contentDescription = "个人微信登录二维码",
                                            modifier = Modifier.size(180.dp),
                                        )
                                    }
                                }
                                Text(
                                    text = when (qr.status) {
                                        "confirmed" -> "微信登录成功"
                                        "scanned" -> "已扫码，请在微信点击确认"
                                        "expired" -> "二维码已过期，请重新获取"
                                        else -> "请使用微信扫一扫登录"
                                    },
                                    color = colors.foreground,
                                    fontSize = 13.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                                if (qr.message.isNotBlank()) {
                                    Text(
                                        text = qr.message,
                                        color = colors.mutedForeground,
                                        fontSize = 11.5.sp,
                                    )
                                }
                                if (qr.qrContent.isNotBlank() && qr.status != "confirmed") {
                                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                        SmallButton(label = "保存二维码到相册", enabled = true) {
                                            scope.launch {
                                                saveQrCodeToGallery(context, qr.qrContent).fold(
                                                    onSuccess = { msg ->
                                                        noticeText = msg
                                                        Toast.makeText(context, "已保存到相册，请在微信「扫一扫 -> 相册」选择识别", Toast.LENGTH_LONG).show()
                                                    },
                                                    onFailure = { err ->
                                                        errorText = err.message ?: "保存失败"
                                                    },
                                                )
                                            }
                                        }
                                        TextButton(label = "复制链接") {
                                            copyText(qr.qrContent)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // 4. User <-> Agent Routing Bindings
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
            modifier = Modifier
                .fillMaxWidth()
                .padding(top = 6.dp),
        ) {
            Text(
                text = "用户路由绑定 (${bindingsBundle.bindings.size})",
                color = colors.foreground,
                fontSize = 13.sp,
                fontWeight = FontWeight.Medium,
            )
            TextButton(label = "添加绑定", enabled = !loading) {
                haptics.tick()
                errorText = ""
                bindingOpen = true
            }
        }
        CardShell {
            Column(modifier = Modifier.fillMaxWidth()) {
                if (bindingsBundle.bindings.isEmpty()) {
                    Text(
                        text = "暂无自定义用户绑定。未绑定用户发消息时将由通道默认智能体处理。",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                        modifier = Modifier.padding(14.dp),
                    )
                } else {
                    bindingsBundle.bindings.forEachIndexed { idx, b ->
                        if (idx > 0) ChannelDivider(colors)
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 14.dp, vertical = 10.dp),
                        ) {
                            Column(
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                                modifier = Modifier
                                    .weight(1f)
                                    .padding(end = 8.dp),
                            ) {
                                Text(
                                    text = if (b.userAlias.isNotBlank()) "${b.externalUserId} (${b.userAlias})" else b.externalUserId,
                                    color = colors.foreground,
                                    fontFamily = FontFamily.Monospace,
                                    fontSize = 12.sp,
                                )
                                Text(
                                    text = "通道：${if (b.channelId == "*") "全部通道" else b.channelId} → ${b.agentId}",
                                    color = colors.mutedForeground,
                                    fontSize = 11.5.sp,
                                )
                            }
                            TextButton(label = "删除", color = colors.destructive) {
                                scope.launch {
                                    ChannelsApi.deleteBinding(b.id).fold(
                                        onSuccess = { reloadAll() },
                                        onFailure = { errorText = it.message ?: "删除失败" },
                                    )
                                }
                            }
                        }
                    }
                }
                if (bindingsBundle.legacyOpeniLinkBindings.isNotEmpty()) {
                    ChannelDivider(colors)
                    val summary = bindingsBundle.legacyOpeniLinkBindings
                        .joinToString("，") { "${it.openId}→${it.agentId}" }
                    Text(
                        text = "兼容历史 OpeniLink 绑定：$summary",
                        color = colors.mutedForeground,
                        fontSize = 11.sp,
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                    )
                }
            }
        }
    }

    if (editorOpen) {
        ChannelEditDialog(
            existing = editingChannel,
            kind = editorKind,
            agents = agents,
            busy = busyId == "__save__",
            onDismiss = { editorOpen = false },
            onSave = { name, agentId, sessionMode, requireBinding, peers, settings ->
                scope.launch {
                    busyId = "__save__"
                    errorText = ""
                    val res = if (editingChannel != null) {
                        ChannelsApi.updateChannel(
                            editingChannel!!.id,
                            name,
                            agentId,
                            sessionMode,
                            requireBinding,
                            peers,
                            settings,
                        )
                    } else {
                        ChannelsApi.createChannel(
                            editorKind,
                            name,
                            agentId,
                            sessionMode,
                            requireBinding,
                            peers,
                            settings,
                        )
                    }
                    res.fold(
                        onSuccess = { saved ->
                            editorOpen = false
                            noticeText = if (editingChannel != null) "已保存「${saved.name}」" else "已创建「${saved.name}」"
                            reloadAll()
                        },
                        onFailure = { errorText = it.message ?: "保存失败" },
                    )
                    busyId = ""
                }
            },
        )
    }

    testTarget?.let { target ->
        ChannelTestSendDialog(
            channel = target,
            busy = busyId == "__test__",
            onDismiss = { testTarget = null },
            onSend = { to, text ->
                scope.launch {
                    busyId = "__test__"
                    errorText = ""
                    ChannelsApi.testChannel(target.id, to, text).fold(
                        onSuccess = {
                            testTarget = null
                            noticeText = "测试消息已发出"
                            reloadAll()
                        },
                        onFailure = { errorText = it.message ?: "测试发送失败" },
                    )
                    busyId = ""
                }
            },
        )
    }

    if (bindingOpen) {
        ChannelBindingDialog(
            channels = channels,
            agents = agents,
            busy = busyId == "__bind__",
            onDismiss = { bindingOpen = false },
            onSave = { channelId, externalId, agentId, alias ->
                scope.launch {
                    busyId = "__bind__"
                    errorText = ""
                    ChannelsApi.upsertBinding(channelId, externalId, agentId, alias).fold(
                        onSuccess = {
                            bindingOpen = false
                            noticeText = "路由绑定已保存"
                            reloadAll()
                        },
                        onFailure = { errorText = it.message ?: "保存绑定失败" },
                    )
                    busyId = ""
                }
            },
        )
    }

    if (wecomModalOpen) {
        WeComAiBotEditDialog(
            initial = wecomBot,
            agents = agents,
            busy = busyId == "__wecom__",
            onDismiss = { wecomModalOpen = false },
            onSave = { enabled, botId, secret, agentId, welcome ->
                scope.launch {
                    busyId = "__wecom__"
                    errorText = ""
                    ChannelsApi.updateWeComAiBotConfig(enabled, botId, secret, agentId, welcome).fold(
                        onSuccess = { st ->
                            wecomBot = st
                            wecomModalOpen = false
                            noticeText = "企业微信智能机器人配置已保存"
                        },
                        onFailure = { errorText = it.message ?: "保存失败" },
                    )
                    busyId = ""
                }
            },
        )
    }
}

@Composable
private fun ChannelDivider(colors: WorkbenchColors) {
    Box(
        modifier = Modifier
            .padding(horizontal = 14.dp)
            .fillMaxWidth()
            .height(1.dp)
            .background(colors.border),
    )
}

@Composable
private fun StatusPill(label: String, color: Color) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(5.dp),
        modifier = Modifier
            .clip(RoundedCornerShape(999.dp))
            .background(color.copy(alpha = 0.14f))
            .border(1.dp, color.copy(alpha = 0.35f), RoundedCornerShape(999.dp))
            .padding(horizontal = 8.dp, vertical = 2.dp),
    ) {
        Box(
            modifier = Modifier
                .size(6.dp)
                .clip(CircleShape)
                .background(color),
        )
        Text(
            text = label,
            color = color,
            fontSize = 10.5.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ChannelChipSelector(
    label: String,
    options: List<Pair<String, String>>,
    selected: String,
    onSelect: (String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
        Text(label, color = colors.mutedForeground, fontSize = 11.5.sp, fontWeight = FontWeight.Medium)
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            options.forEach { (value, title) ->
                val active = selected == value
                Text(
                    text = title,
                    color = if (active) colors.brand else colors.foreground,
                    fontSize = 11.5.sp,
                    fontWeight = if (active) FontWeight.Medium else FontWeight.Normal,
                    modifier = Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .background(if (active) colors.brand.copy(alpha = 0.14f) else colors.muted)
                        .border(
                            1.dp,
                            if (active) colors.brand else colors.border,
                            RoundedCornerShape(8.dp),
                        )
                        .clickable { onSelect(value) }
                        .padding(horizontal = 9.dp, vertical = 5.dp),
                )
            }
        }
    }
}

@Composable
private fun ChannelTextField(
    label: String,
    value: String,
    onValueChange: (String) -> Unit,
    placeholder: String,
    secret: Boolean = false,
) {
    val colors = LocalWorkbenchColors.current
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(label, color = colors.mutedForeground, fontSize = 11.5.sp, fontWeight = FontWeight.Medium)
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(8.dp))
                .background(colors.background)
                .border(1.dp, colors.borderAccent, RoundedCornerShape(8.dp))
                .padding(horizontal = 10.dp, vertical = 8.dp),
        ) {
            if (value.isEmpty()) {
                Text(placeholder, color = colors.mutedForeground, fontSize = 12.5.sp)
            }
            BasicTextField(
                value = value,
                onValueChange = onValueChange,
                singleLine = true,
                textStyle = TextStyle(color = colors.foreground, fontSize = 12.5.sp),
                cursorBrush = SolidColor(colors.brand),
                visualTransformation = if (secret) PasswordVisualTransformation() else VisualTransformation.None,
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

@Composable
private fun ChannelEditDialog(
    existing: ChannelItem?,
    kind: String,
    agents: List<AgentSummary>,
    busy: Boolean,
    onDismiss: () -> Unit,
    onSave: (
        name: String,
        agentId: String,
        sessionMode: String,
        requireBinding: Boolean,
        allowedPeers: List<String>,
        settings: Map<String, String>,
    ) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val meta = channelKindMeta(kind)
    var name by remember(existing, kind) { mutableStateOf(existing?.name ?: meta.label) }
    var agentId by remember(existing) { mutableStateOf(existing?.defaultAgentId ?: "intelligence-hub") }
    var sessionMode by remember(existing) { mutableStateOf(existing?.sessionMode ?: "per_peer") }
    var requireBinding by remember(existing) { mutableStateOf(existing?.requireBinding ?: false) }
    var allowedPeers by remember(existing) {
        mutableStateOf(existing?.allowedPeers?.joinToString(", ") ?: "")
    }

    // Kind-specific settings fields
    var baseUrl by remember(existing) { mutableStateOf(existing?.configStrings?.get("base_url") ?: "") }
    var corpId by remember(existing) { mutableStateOf(existing?.configStrings?.get("corp_id") ?: "") }
    var wecomAgentId by remember(existing) { mutableStateOf(existing?.configStrings?.get("agent_id") ?: "") }
    var corpSecret by remember(existing) { mutableStateOf("") }
    var callbackToken by remember(existing) { mutableStateOf("") }
    var encodingAesKey by remember(existing) { mutableStateOf("") }
    var groupWebhookUrl by remember(existing) { mutableStateOf("") }

    var appId by remember(existing) { mutableStateOf(existing?.configStrings?.get("app_id") ?: "") }
    var appSecret by remember(existing) { mutableStateOf("") }
    var verifyToken by remember(existing) { mutableStateOf("") }
    var encryptKey by remember(existing) { mutableStateOf("") }

    var tgToken by remember(existing) { mutableStateOf("") }
    var apiBaseUrl by remember(existing) { mutableStateOf(existing?.configStrings?.get("api_base_url") ?: "") }

    var inboundSecret by remember(existing) { mutableStateOf("") }
    var outboundUrl by remember(existing) { mutableStateOf(existing?.configStrings?.get("outbound_url") ?: "") }
    var outboundBearer by remember(existing) { mutableStateOf("") }

    fun secretPh(field: String, hint: String): String =
        if (existing?.hasSecret(field) == true) "已保存，留空保持不变" else hint

    val agentOptions = remember(agents) {
        if (agents.isEmpty()) listOf("intelligence-hub" to "intelligence-hub")
        else agents.map { it.id to "${it.name.ifBlank { it.id }} (${it.id})" }
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth(0.92f)
                .heightIn(max = 620.dp)
                .clip(RoundedCornerShape(14.dp))
                .background(colors.card)
                .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
        ) {
            Text(
                text = if (existing == null) "接入 ${meta.label}" else "编辑 · ${existing.name}",
                color = colors.foreground,
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
            )

            ChannelTextField(
                label = "通道名称",
                value = name,
                onValueChange = { name = it },
                placeholder = meta.label,
            )

            ChannelChipSelector(
                label = "默认智能体",
                options = agentOptions,
                selected = agentId,
                onSelect = { agentId = it },
            )

            ChannelChipSelector(
                label = "会话模式",
                options = listOf("per_peer" to "按用户隔离", "main" to "共享主会话"),
                selected = sessionMode,
                onSelect = { sessionMode = it },
            )

            when (kind) {
                "wechat_ilink" -> {
                    ChannelTextField(
                        label = "OpeniLink Base URL（可选）",
                        value = baseUrl,
                        onValueChange = { baseUrl = it },
                        placeholder = "默认 https://ilinkai.weixin.qq.com",
                    )
                }
                "wecom" -> {
                    ChannelTextField("CorpID", corpId, { corpId = it }, "ww...")
                    ChannelTextField("应用 AgentID", wecomAgentId, { wecomAgentId = it }, "1000002")
                    ChannelTextField(
                        "应用 Secret",
                        corpSecret,
                        { corpSecret = it },
                        secretPh("corp_secret", "应用凭证密钥"),
                        secret = true,
                    )
                    ChannelTextField(
                        "回调 Token",
                        callbackToken,
                        { callbackToken = it },
                        secretPh("callback_token", "回调 Token"),
                        secret = true,
                    )
                    ChannelTextField(
                        "EncodingAESKey",
                        encodingAesKey,
                        { encodingAesKey = it },
                        secretPh("encoding_aes_key", "43 位 Base64 密钥"),
                        secret = true,
                    )
                    ChannelTextField(
                        "群机器人 Webhook（可选）",
                        groupWebhookUrl,
                        { groupWebhookUrl = it },
                        secretPh("group_webhook_url", "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=..."),
                        secret = true,
                    )
                }
                "feishu" -> {
                    ChannelTextField("App ID", appId, { appId = it }, "cli_...")
                    ChannelTextField(
                        "App Secret",
                        appSecret,
                        { appSecret = it },
                        secretPh("app_secret", "飞书应用 App Secret"),
                        secret = true,
                    )
                    ChannelTextField(
                        "Verification Token",
                        verifyToken,
                        { verifyToken = it },
                        secretPh("verification_token", "可选"),
                        secret = true,
                    )
                    ChannelTextField(
                        "Encrypt Key",
                        encryptKey,
                        { encryptKey = it },
                        secretPh("encrypt_key", "可选事件加密密钥"),
                        secret = true,
                    )
                }
                "telegram" -> {
                    ChannelTextField(
                        "Bot Token",
                        tgToken,
                        { tgToken = it },
                        secretPh("bot_token", "123456:ABC-DEF..."),
                        secret = true,
                    )
                    ChannelTextField(
                        "API Base URL（可选代理）",
                        apiBaseUrl,
                        { apiBaseUrl = it },
                        "默认 https://api.telegram.org",
                    )
                }
                else -> {
                    ChannelTextField(
                        "入站签名密钥 / Bearer Token（可选）",
                        inboundSecret,
                        { inboundSecret = it },
                        secretPh("inbound_secret", "用于校验 X-Signature-256 或 Authorization"),
                        secret = true,
                    )
                    ChannelTextField(
                        "异步出站回调 URL（可选）",
                        outboundUrl,
                        { outboundUrl = it },
                        "https://your-bridge.example.com/reply",
                    )
                    ChannelTextField(
                        "出站 Bearer Token（可选）",
                        outboundBearer,
                        { outboundBearer = it },
                        secretPh("outbound_bearer_token", "请求 outbound_url 时携带"),
                        secret = true,
                    )
                }
            }

            ChannelTextField(
                label = "白名单（可选，逗号分隔）",
                value = allowedPeers,
                onValueChange = { allowedPeers = it },
                placeholder = "留空表示允许所有人",
            )

            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("仅允许已绑定用户对话", color = colors.foreground, fontSize = 12.5.sp)
                WorkbenchSwitch(checked = requireBinding, onCheckedChange = { requireBinding = it })
            }

            Row(
                horizontalArrangement = Arrangement.End,
                modifier = Modifier.fillMaxWidth(),
            ) {
                TextButton(label = "取消", enabled = !busy, onClick = onDismiss)
                Spacer(modifier = Modifier.size(8.dp))
                SmallButton(label = if (busy) "保存中" else "保存", enabled = !busy) {
                    val peers = allowedPeers.split(",", "，", "\n").map { it.trim() }.filter { it.isNotEmpty() }
                    val map = linkedMapOf<String, String>()
                    when (kind) {
                        "wechat_ilink" -> map["base_url"] = baseUrl.trim()
                        "wecom" -> {
                            map["corp_id"] = corpId.trim()
                            map["agent_id"] = wecomAgentId.trim()
                            map["corp_secret"] = corpSecret.trim()
                            map["callback_token"] = callbackToken.trim()
                            map["encoding_aes_key"] = encodingAesKey.trim()
                            map["group_webhook_url"] = groupWebhookUrl.trim()
                        }
                        "feishu" -> {
                            map["app_id"] = appId.trim()
                            map["app_secret"] = appSecret.trim()
                            map["verification_token"] = verifyToken.trim()
                            map["encrypt_key"] = encryptKey.trim()
                        }
                        "telegram" -> {
                            map["bot_token"] = tgToken.trim()
                            map["api_base_url"] = apiBaseUrl.trim()
                        }
                        else -> {
                            map["inbound_secret"] = inboundSecret.trim()
                            map["outbound_url"] = outboundUrl.trim()
                            map["outbound_bearer_token"] = outboundBearer.trim()
                        }
                    }
                    onSave(
                        name.trim().ifBlank { meta.label },
                        agentId,
                        sessionMode,
                        requireBinding,
                        peers,
                        map,
                    )
                }
            }
        }
    }
}

@Composable
private fun ChannelTestSendDialog(
    channel: ChannelItem,
    busy: Boolean,
    onDismiss: () -> Unit,
    onSend: (to: String, text: String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var to by remember { mutableStateOf("") }
    var text by remember { mutableStateOf("你好，这是一条来自 Astmora 的测试消息。") }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth(0.9f)
                .clip(RoundedCornerShape(14.dp))
                .background(colors.card)
                .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                .padding(16.dp),
        ) {
            Text(
                text = "测试发送 · ${channel.name}",
                color = colors.foreground,
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
            )
            ChannelTextField(
                label = "目标用户 / 会话 ID",
                value = to,
                onValueChange = { to = it },
                placeholder = "open_id / userid / chat_id（企微群机器人可留空）",
            )
            ChannelTextField(
                label = "消息内容",
                value = text,
                onValueChange = { text = it },
                placeholder = "输入测试文本",
            )
            Row(
                horizontalArrangement = Arrangement.End,
                modifier = Modifier.fillMaxWidth(),
            ) {
                TextButton(label = "取消", enabled = !busy, onClick = onDismiss)
                Spacer(modifier = Modifier.size(8.dp))
                SmallButton(label = if (busy) "发送中" else "发送", enabled = !busy) {
                    onSend(to.trim(), text.trim())
                }
            }
        }
    }
}

@Composable
private fun ChannelBindingDialog(
    channels: List<ChannelItem>,
    agents: List<AgentSummary>,
    busy: Boolean,
    onDismiss: () -> Unit,
    onSave: (channelId: String, externalUserId: String, agentId: String, alias: String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var channelId by remember { mutableStateOf(channels.firstOrNull()?.id ?: "*") }
    var externalId by remember { mutableStateOf("") }
    var agentId by remember { mutableStateOf("intelligence-hub") }
    var alias by remember { mutableStateOf("") }

    val channelOptions = remember(channels) {
        listOf("*" to "全部通道 (*)") + channels.map { it.id to it.name }
    }
    val agentOptions = remember(agents) {
        if (agents.isEmpty()) listOf("intelligence-hub" to "intelligence-hub")
        else agents.map { it.id to "${it.name.ifBlank { it.id }} (${it.id})" }
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth(0.92f)
                .heightIn(max = 560.dp)
                .clip(RoundedCornerShape(14.dp))
                .background(colors.card)
                .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
        ) {
            Text(
                text = "添加用户路由绑定",
                color = colors.foreground,
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
            )
            ChannelChipSelector(
                label = "适用通道",
                options = channelOptions,
                selected = channelId,
                onSelect = { channelId = it },
            )
            ChannelTextField(
                label = "外部用户 ID",
                value = externalId,
                onValueChange = { externalId = it },
                placeholder = "例如 o9cq...@im.wechat / ou_xxx / 123456",
            )
            ChannelChipSelector(
                label = "目标智能体",
                options = agentOptions,
                selected = agentId,
                onSelect = { agentId = it },
            )
            ChannelTextField(
                label = "备注名（可选）",
                value = alias,
                onValueChange = { alias = it },
                placeholder = "例如 Max",
            )
            Row(
                horizontalArrangement = Arrangement.End,
                modifier = Modifier.fillMaxWidth(),
            ) {
                TextButton(label = "取消", enabled = !busy, onClick = onDismiss)
                Spacer(modifier = Modifier.size(8.dp))
                SmallButton(
                    label = if (busy) "保存中" else "保存",
                    enabled = !busy && externalId.isNotBlank(),
                ) {
                    onSave(channelId, externalId.trim(), agentId, alias.trim())
                }
            }
        }
    }
}

@Composable
private fun WeComAiBotEditDialog(
    initial: WeComAiBotStatusItem?,
    agents: List<AgentSummary>,
    busy: Boolean,
    onDismiss: () -> Unit,
    onSave: (enabled: Boolean, botId: String, secret: String, agentId: String, welcome: String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var botId by remember(initial) { mutableStateOf(initial?.botId ?: "") }
    var secret by remember(initial) { mutableStateOf("") }
    var agentId by remember(initial) { mutableStateOf(initial?.defaultAgentId ?: "intelligence-hub") }
    var welcome by remember(initial) { mutableStateOf(initial?.welcomeText ?: "") }
    var enabled by remember(initial) { mutableStateOf(initial?.enabled ?: true) }

    val agentOptions = remember(agents) {
        if (agents.isEmpty()) listOf("intelligence-hub" to "intelligence-hub")
        else agents.map { it.id to "${it.name.ifBlank { it.id }} (${it.id})" }
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth(0.92f)
                .heightIn(max = 560.dp)
                .clip(RoundedCornerShape(14.dp))
                .background(colors.card)
                .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
        ) {
            Text(
                text = "配置企业微信智能机器人",
                color = colors.foreground,
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
            )
            ChannelTextField("Bot ID", botId, { botId = it }, "aibot_...")
            ChannelTextField(
                "Secret",
                secret,
                { secret = it },
                if (initial?.credentialSaved == true) "已保存，留空保持不变" else "填写 Bot Secret",
                secret = true,
            )
            ChannelChipSelector(
                label = "默认智能体",
                options = agentOptions,
                selected = agentId,
                onSelect = { agentId = it },
            )
            ChannelTextField("欢迎语（可选）", welcome, { welcome = it }, "进入会话时的欢迎消息")
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("启用长连接", color = colors.foreground, fontSize = 12.5.sp)
                WorkbenchSwitch(checked = enabled, onCheckedChange = { enabled = it })
            }
            Row(
                horizontalArrangement = Arrangement.End,
                modifier = Modifier.fillMaxWidth(),
            ) {
                TextButton(label = "取消", enabled = !busy, onClick = onDismiss)
                Spacer(modifier = Modifier.size(8.dp))
                SmallButton(label = if (busy) "保存中" else "保存并连接", enabled = !busy) {
                    onSave(enabled, botId.trim(), secret.trim(), agentId, welcome.trim())
                }
            }
        }
    }
}
