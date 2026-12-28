package ai.astmora.workbench

import android.content.Context
import android.net.Uri
import android.widget.Toast
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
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
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.put

private val remoteVaultJson = Json { ignoreUnknownKeys = true; isLenient = true }

private fun rvParseObj(raw: String): JsonObject =
    runCatching { remoteVaultJson.parseToJsonElement(raw) as? JsonObject }.getOrNull() ?: JsonObject(emptyMap())

private fun JsonObject.rvStr(key: String): String =
    (this[key] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty()

private fun JsonObject.rvBool(key: String, default: Boolean = false): Boolean =
    (this[key] as? JsonPrimitive)?.booleanOrNull ?: default

private fun JsonObject.rvInt(key: String): Int =
    (this[key] as? JsonPrimitive)?.intOrNull ?: 0

private fun JsonObject.rvStrMap(key: String): Map<String, String> {
    val obj = this[key] as? JsonObject ?: return emptyMap()
    return obj.entries.mapNotNull { (k, v) ->
        val s = (v as? JsonPrimitive)?.contentOrNull ?: return@mapNotNull null
        k to s
    }.toMap()
}

private fun JsonObject.rvStrList(key: String): List<String> =
    (this[key] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull?.trim()?.takeIf { s -> s.isNotEmpty() } }
        ?: emptyList()

private fun rvErr(raw: String, fallback: String): String {
    val o = rvParseObj(raw)
    return o.rvStr("error").ifBlank { o.rvStr("message") }.ifBlank { fallback }
}

internal data class StandaloneInviteItem(
    val kind: String,
    val code: String,
    val enabled: Boolean,
)

internal data class StandaloneSessionItem(
    val sessionId: String,
    val hostName: String,
    val hostOs: String,
    val inviteKind: String,
)

internal data class MobileCredentialItem(
    val id: String,
    val name: String,
    val kind: String,
    val system: String,
    val baseUrl: String,
    val description: String,
    val scope: String,
    val enabled: Boolean,
    val useCount: Int,
    val lastUsedAt: String,
    val tags: List<String>,
    val publicFields: Map<String, String>,
    val secretPreviews: Map<String, String>,
    val fieldKeys: List<String>,
)

private object StandaloneRemoteApi {
    suspend fun fetchInvites(): Result<Pair<StandaloneInviteItem?, StandaloneInviteItem?>> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = WorkbenchApi.request("/api/control/invites")
                if (status !in 200..299) error(rvErr(body, "读取远控邀请码失败"))
                val root = rvParseObj(body)
                fun parse(key: String): StandaloneInviteItem? {
                    val o = root[key] as? JsonObject ?: return null
                    val code = o.rvStr("code")
                    if (code.isBlank()) return null
                    return StandaloneInviteItem(
                        kind = o.rvStr("kind").ifBlank { key },
                        code = code,
                        enabled = o.rvBool("enabled", true),
                    )
                }
                parse("one_time") to parse("permanent")
            }
        }

    suspend fun refreshInvite(kind: String): Result<StandaloneInviteItem> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = WorkbenchApi.request(
                    "/api/control/invites/refresh",
                    "POST",
                    buildJsonObject { put("kind", kind) },
                )
                if (status !in 200..299) error(rvErr(body, "刷新远控邀请码失败"))
                val o = rvParseObj(body)
                StandaloneInviteItem(
                    kind = o.rvStr("kind").ifBlank { kind },
                    code = o.rvStr("code"),
                    enabled = o.rvBool("enabled", true),
                )
            }
        }

    suspend fun connectByCode(code: String): Result<StandaloneSessionItem> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = WorkbenchApi.request(
                    "/api/control/connect-code",
                    "POST",
                    buildJsonObject { put("code", code.trim()) },
                    readTimeoutMs = 25_000L,
                )
                if (status !in 200..299) error(rvErr(body, "邀请码连接失败"))
                val s = rvParseObj(body)["session"] as? JsonObject ?: rvParseObj(body)
                val sid = s.rvStr("session_id")
                if (sid.isBlank()) error("服务端未返回有效远控会话 ID")
                StandaloneSessionItem(
                    sessionId = sid,
                    hostName = s.rvStr("host_name").ifBlank { "远端主机" },
                    hostOs = s.rvStr("host_os"),
                    inviteKind = s.rvStr("invite_kind"),
                )
            }
        }

    suspend fun listOutboundSessions(): Result<List<StandaloneSessionItem>> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = WorkbenchApi.request("/api/control/sessions")
                if (status !in 200..299) error(rvErr(body, "读取远控会话失败"))
                val arr = (rvParseObj(body)["outbound"] as? JsonArray).orEmpty()
                arr.mapNotNull { el ->
                    val s = el as? JsonObject ?: return@mapNotNull null
                    val sid = s.rvStr("session_id")
                    if (sid.isBlank()) return@mapNotNull null
                    StandaloneSessionItem(
                        sessionId = sid,
                        hostName = s.rvStr("host_name").ifBlank { "远端主机" },
                        hostOs = s.rvStr("host_os"),
                        inviteKind = s.rvStr("invite_kind"),
                    )
                }
            }
        }

    suspend fun closeSession(sessionId: String): Result<Unit> =
        withContext(Dispatchers.IO) {
            runCatching {
                val (status, body) = WorkbenchApi.request(
                    "/api/control/sessions/${Uri.encode(sessionId)}",
                    "DELETE",
                )
                if (status !in 200..299) error(rvErr(body, "断开远控失败"))
            }
        }
}

private object CredentialsVaultApi {
    suspend fun list(): Result<List<MobileCredentialItem>> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = WorkbenchApi.request("/api/credentials")
            if (status !in 200..299) error(rvErr(body, "读取凭证库失败 (HTTP $status)"))
            val arr = (rvParseObj(body)["items"] as? JsonArray).orEmpty()
            arr.mapNotNull { el ->
                val o = el as? JsonObject ?: return@mapNotNull null
                val id = o.rvStr("id")
                if (id.isBlank()) return@mapNotNull null
                MobileCredentialItem(
                    id = id,
                    name = o.rvStr("name").ifBlank { id },
                    kind = o.rvStr("kind").ifBlank { "custom" },
                    system = o.rvStr("system"),
                    baseUrl = o.rvStr("base_url").ifBlank { o.rvStr("baseUrl") },
                    description = o.rvStr("description"),
                    scope = o.rvStr("scope").ifBlank { "global" },
                    enabled = o.rvBool("enabled", true),
                    useCount = o.rvInt("use_count").takeIf { it > 0 } ?: o.rvInt("useCount"),
                    lastUsedAt = o.rvStr("last_used_at").ifBlank { o.rvStr("lastUsedAt") },
                    tags = o.rvStrList("tags"),
                    publicFields = o.rvStrMap("public_fields").ifEmpty { o.rvStrMap("publicFields") },
                    secretPreviews = o.rvStrMap("secret_previews").ifEmpty { o.rvStrMap("secretPreviews") },
                    fieldKeys = o.rvStrList("field_keys").ifEmpty { o.rvStrList("fieldKeys") },
                )
            }
        }
    }

    suspend fun reveal(id: String): Result<Map<String, String>> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = WorkbenchApi.request(
                "/api/credentials/${Uri.encode(id)}/reveal",
                "POST",
                buildJsonObject {},
            )
            if (status !in 200..299) error(rvErr(body, "解密读取凭证失败"))
            rvParseObj(body).rvStrMap("secrets")
        }
    }

    suspend fun upsert(
        editingId: String?,
        name: String,
        kind: String,
        system: String,
        baseUrl: String,
        description: String,
        secretKey: String,
        secretValue: String,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val payload = buildJsonObject {
                if (!editingId.isNullOrBlank()) put("id", editingId)
                put("name", name.trim())
                put("kind", kind)
                if (system.isNotBlank()) put("system", system.trim())
                if (baseUrl.isNotBlank()) put("base_url", baseUrl.trim())
                if (description.isNotBlank()) put("description", description.trim())
                put("scope", "global")
                put("merge_secrets", true)
                if (secretKey.isNotBlank() && secretValue.isNotBlank()) {
                    put(
                        "secrets",
                        buildJsonObject {
                            put(secretKey.trim(), secretValue.trim())
                        },
                    )
                }
            }
            val path = if (editingId.isNullOrBlank()) {
                "/api/credentials"
            } else {
                "/api/credentials/${Uri.encode(editingId)}"
            }
            val method = if (editingId.isNullOrBlank()) "POST" else "PUT"
            val (status, body) = WorkbenchApi.request(path, method, payload)
            if (status !in 200..299) error(rvErr(body, "保存凭证失败 (HTTP $status)"))
        }
    }

    suspend fun delete(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, body) = WorkbenchApi.request(
                "/api/credentials/${Uri.encode(id)}",
                "DELETE",
            )
            if (status !in 200..299 && status != 404) error(rvErr(body, "删除凭证失败"))
        }
    }
}

@Composable
internal fun StandaloneRemoteControlCard(
    context: Context,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()
    val scope = rememberCoroutineScope()

    var loading by remember { mutableStateOf(true) }
    var oneTime by remember { mutableStateOf<StandaloneInviteItem?>(null) }
    var permanent by remember { mutableStateOf<StandaloneInviteItem?>(null) }
    var sessions by remember { mutableStateOf<List<StandaloneSessionItem>>(emptyList()) }
    var codeInput by remember { mutableStateOf("") }
    var connecting by remember { mutableStateOf(false) }
    var refreshingKind by remember { mutableStateOf("") }
    var revealPerm by remember { mutableStateOf(false) }
    var notice by remember { mutableStateOf("") }
    var error by remember { mutableStateOf("") }

    suspend fun reload() {
        loading = true
        StandaloneRemoteApi.fetchInvites().onSuccess { (ot, perm) ->
            oneTime = ot
            permanent = perm
        }
        StandaloneRemoteApi.listOutboundSessions().onSuccess { sessions = it }
        loading = false
    }

    LaunchedEffect(Unit) { reload() }

    LaunchedEffect(notice) {
        if (notice.isNotBlank()) {
            delay(2400)
            notice = ""
        }
    }

    fun launchSession(s: StandaloneSessionItem) {
        val os = s.hostOs.lowercase()
        val isPhone = os == "android" || os == "harmonyos" || os == "ohos"
        RemoteDesktopActivity.launchDirect(
            context = context,
            deviceId = "session:${s.sessionId}",
            deviceName = s.hostName,
            isPhone = isPhone,
            hostPlatform = s.hostOs,
            h264Supported = true,
            linkLabel = "独立远控码",
        )
    }

    CardShell {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(14.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(2.dp), modifier = Modifier.weight(1f)) {
                    Text(
                        text = "独立远程控制（邀请码直连）",
                        color = colors.foreground,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "无需加入同一 Mesh 分组，凭一次性或永久码零暴露直控对方屏幕",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                        lineHeight = 16.sp,
                    )
                }
            }

            // Connect to remote host by invite code
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                BasicTextField(
                    value = codeInput,
                    onValueChange = { codeInput = it.uppercase() },
                    singleLine = true,
                    textStyle = TextStyle(
                        color = colors.foreground,
                        fontFamily = FontFamily.Monospace,
                        fontSize = 13.sp,
                    ),
                    cursorBrush = SolidColor(colors.brandBright),
                    modifier = Modifier
                        .weight(1f)
                        .height(38.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.background)
                        .border(1.dp, colors.borderAccent, RoundedCornerShape(10.dp))
                        .padding(horizontal = 10.dp, vertical = 9.dp),
                    decorationBox = { inner ->
                        if (codeInput.isEmpty()) {
                            Text("输入 RC1-... 或 RCP-...", color = colors.mutedForeground, fontSize = 12.5.sp)
                        }
                        inner()
                    },
                )
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(38.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(if (codeInput.isNotBlank() && !connecting) colors.brand else colors.muted)
                        .bouncyClickable(enabled = codeInput.isNotBlank() && !connecting, pressedScale = 0.94f) {
                            haptics.tap()
                            scope.launch {
                                connecting = true
                                error = ""
                                StandaloneRemoteApi.connectByCode(codeInput).fold(
                                    onSuccess = { session ->
                                        codeInput = ""
                                        reload()
                                        launchSession(session)
                                    },
                                    onFailure = { error = it.message ?: "连接失败" },
                                )
                                connecting = false
                            }
                        }
                        .padding(horizontal = 14.dp),
                ) {
                    if (connecting) {
                        CircularProgressIndicator(color = colors.onBrand, strokeWidth = 2.dp, modifier = Modifier.size(16.dp))
                    } else {
                        Text(
                            text = "立即远控",
                            color = if (codeInput.isNotBlank()) colors.onBrand else colors.mutedForeground,
                            fontSize = 12.5.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                }
            }

            // Local host invite codes (one-time & permanent)
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                InviteCodeChip(
                    title = "一次性邀请码",
                    code = oneTime?.code.orEmpty(),
                    masked = false,
                    busy = refreshingKind == "one_time",
                    onGenerate = {
                        haptics.tick()
                        scope.launch {
                            refreshingKind = "one_time"
                            error = ""
                            StandaloneRemoteApi.refreshInvite("one_time").fold(
                                onSuccess = {
                                    oneTime = it
                                    copyText(it.code)
                                    notice = "已生成并复制一次性远控码"
                                },
                                onFailure = { error = it.message ?: "生成失败" },
                            )
                            refreshingKind = ""
                        }
                    },
                    onCopy = {
                        oneTime?.code?.takeIf { it.isNotBlank() }?.let {
                            haptics.tick()
                            copyText(it)
                            notice = "已复制一次性远控码"
                        }
                    },
                    modifier = Modifier.weight(1f),
                )
                InviteCodeChip(
                    title = if (revealPerm) "永久码(已显示)" else "永久邀请码",
                    code = permanent?.code.orEmpty(),
                    masked = !revealPerm,
                    busy = refreshingKind == "permanent",
                    onGenerate = {
                        haptics.tick()
                        if (permanent != null && !revealPerm) {
                            revealPerm = true
                            return@InviteCodeChip
                        }
                        scope.launch {
                            refreshingKind = "permanent"
                            error = ""
                            StandaloneRemoteApi.refreshInvite("permanent").fold(
                                onSuccess = {
                                    permanent = it
                                    revealPerm = true
                                    copyText(it.code)
                                    notice = "已刷新并复制永久远控码"
                                },
                                onFailure = { error = it.message ?: "生成失败" },
                            )
                            refreshingKind = ""
                        }
                    },
                    onCopy = {
                        permanent?.code?.takeIf { it.isNotBlank() }?.let {
                            haptics.tick()
                            copyText(it)
                            notice = "已复制永久远控码"
                        }
                    },
                    modifier = Modifier.weight(1f),
                )
            }

            if (sessions.isNotEmpty()) {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text("已建立的独立远控会话", color = colors.mutedForeground, fontSize = 11.5.sp)
                    sessions.forEach { s ->
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(colors.background)
                                .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                                .padding(horizontal = 10.dp, vertical = 8.dp),
                        ) {
                            Text(
                                text = s.hostName,
                                color = colors.foreground,
                                fontSize = 13.sp,
                                fontWeight = FontWeight.Medium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f),
                            )
                            Text(
                                text = "打开画面",
                                color = colors.onBrand,
                                fontSize = 11.5.sp,
                                fontWeight = FontWeight.SemiBold,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(colors.brand)
                                    .clickable { launchSession(s) }
                                    .padding(horizontal = 9.dp, vertical = 4.dp),
                            )
                            Text(
                                text = "断开",
                                color = colors.destructive,
                                fontSize = 11.5.sp,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(colors.destructive.copy(alpha = 0.1f))
                                    .clickable {
                                        scope.launch {
                                            StandaloneRemoteApi.closeSession(s.sessionId)
                                            reload()
                                        }
                                    }
                                    .padding(horizontal = 8.dp, vertical = 4.dp),
                            )
                        }
                    }
                }
            }

            if (notice.isNotBlank()) {
                Text(notice, color = colors.brandBright, fontSize = 12.sp)
            }
            if (error.isNotBlank()) {
                Text(error, color = colors.destructive, fontSize = 12.sp)
            }
            if (loading) {
                Text("正在同步远控通道状态…", color = colors.extraMuted, fontSize = 11.sp)
            }
        }
    }
}

@Composable
private fun InviteCodeChip(
    title: String,
    code: String,
    masked: Boolean,
    busy: Boolean,
    onGenerate: () -> Unit,
    onCopy: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    val shown = when {
        code.isBlank() -> "未生成"
        masked -> code.substringBefore('-') + "-••••-••••"
        else -> code
    }
    Column(
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = modifier
            .clip(RoundedCornerShape(12.dp))
            .background(colors.background)
            .border(1.dp, colors.border, RoundedCornerShape(12.dp))
            .padding(10.dp),
    ) {
        Text(title, color = colors.mutedForeground, fontSize = 11.sp)
        Text(
            text = shown,
            color = if (code.isBlank()) colors.extraMuted else colors.foreground,
            fontFamily = FontFamily.Monospace,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(
                text = if (busy) "处理中…" else if (code.isBlank()) "生成" else if (masked) "显示" else "刷新",
                color = colors.brandBright,
                fontSize = 11.sp,
                fontWeight = FontWeight.Medium,
                modifier = Modifier
                    .clip(RoundedCornerShape(6.dp))
                    .background(colors.brand.copy(alpha = 0.14f))
                    .clickable(enabled = !busy, onClick = onGenerate)
                    .padding(horizontal = 8.dp, vertical = 3.dp),
            )
            if (code.isNotBlank()) {
                Text(
                    text = "复制",
                    color = colors.foreground,
                    fontSize = 11.sp,
                    modifier = Modifier
                        .clip(RoundedCornerShape(6.dp))
                        .background(colors.muted)
                        .clickable(onClick = onCopy)
                        .padding(horizontal = 8.dp, vertical = 3.dp),
                )
            }
        }
    }
}

@Composable
internal fun CredentialsVaultOverlayScreen(
    onBack: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background),
    ) {
        PhoneBar(
            bottomBorder = true,
            navigation = {
                WorkbenchBarIconButton(
                    iconRes = R.drawable.ic_lucide_chevron_left,
                    contentDescription = "返回",
                    size = 36.dp,
                    iconSize = 18.dp,
                    modifier = Modifier.padding(end = 6.dp),
                    onClick = onBack,
                )
            },
            title = "外部系统凭证 (Vault)",
            subtitle = "AES-256-GCM 静态加密托管 · 增删改与解密复制",
        )
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f)
                .verticalScroll(rememberScrollState())
                .padding(start = 14.dp, top = 12.dp, end = 14.dp, bottom = 28.dp),
        ) {
            CredentialsVaultPanel()
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun CredentialsVaultPanel() {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()
    val scope = rememberCoroutineScope()

    var loading by remember { mutableStateOf(true) }
    var items by remember { mutableStateOf<List<MobileCredentialItem>>(emptyList()) }
    var query by remember { mutableStateOf("") }
    var error by remember { mutableStateOf("") }
    var notice by remember { mutableStateOf("") }
    var revealedById by remember { mutableStateOf<Map<String, Map<String, String>>>(emptyMap()) }
    var revealingId by remember { mutableStateOf("") }
    var busyId by remember { mutableStateOf("") }
    var createOpen by remember { mutableStateOf(false) }
    var editingCred by remember { mutableStateOf<MobileCredentialItem?>(null) }

    suspend fun reload() {
        loading = true
        error = ""
        CredentialsVaultApi.list().fold(
            onSuccess = { items = it },
            onFailure = { error = it.message ?: "读取凭证库失败" },
        )
        loading = false
    }

    LaunchedEffect(Unit) { reload() }

    LaunchedEffect(notice) {
        if (notice.isNotBlank()) {
            delay(2200)
            notice = ""
        }
    }

    val filtered = remember(items, query) {
        val q = query.trim().lowercase()
        if (q.isEmpty()) items
        else items.filter {
            it.name.lowercase().contains(q) ||
                it.id.lowercase().contains(q) ||
                it.system.lowercase().contains(q) ||
                it.baseUrl.lowercase().contains(q) ||
                it.tags.any { t -> t.lowercase().contains(q) }
        }
    }

    Column(verticalArrangement = Arrangement.spacedBy(10.dp), modifier = Modifier.fillMaxWidth()) {
        CardShell {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(14.dp),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_shield_check),
                    contentDescription = null,
                    tint = colors.brandBright,
                    modifier = Modifier.size(18.dp),
                )
                Column(modifier = Modifier.weight(1f)) {
                    Text("AES-256-GCM 静态加密托管", color = colors.foreground, fontSize = 13.5.sp, fontWeight = FontWeight.Medium)
                    Text(
                        text = "共 ${items.size} 项凭证 · ${items.count { it.enabled }} 项已启用",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                    )
                }
                SmallButton(label = "+ 新建", enabled = true) {
                    haptics.tick()
                    editingCred = null
                    createOpen = true
                }
            }
        }

        SearchField(
            value = query,
            placeholder = "搜索凭证名称、ID、域名或标签…",
            onValueChange = { query = it },
        )

        if (notice.isNotBlank()) {
            Text(
                text = notice,
                color = colors.brandBright,
                fontSize = 12.sp,
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.brand.copy(alpha = 0.12f))
                    .padding(horizontal = 10.dp, vertical = 6.dp),
            )
        }

        when {
            loading -> ShimmerSkeletonRows(count = 4, chatMode = false)
            error.isNotBlank() -> Text(error, color = colors.destructive, fontSize = 13.sp)
            filtered.isEmpty() -> Text("暂无托管凭证。", color = colors.mutedForeground, fontSize = 13.sp)
            else -> filtered.forEach { cred ->
                val revealed = revealedById[cred.id]
                val busyReveal = revealingId == cred.id
                CardShell {
                    Column(
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(14.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text(
                                text = cred.name,
                                color = colors.foreground,
                                fontSize = 14.5.sp,
                                fontWeight = FontWeight.SemiBold,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f),
                            )
                            Text(
                                text = if (cred.enabled) "启用" else "停用",
                                color = if (cred.enabled) colors.brandBright else colors.mutedForeground,
                                fontSize = 10.5.sp,
                                fontWeight = FontWeight.Medium,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(999.dp))
                                    .background(if (cred.enabled) colors.brand.copy(alpha = 0.14f) else colors.muted)
                                    .padding(horizontal = 7.dp, vertical = 2.dp),
                            )
                        }
                        if (cred.description.isNotBlank()) {
                            Text(cred.description, color = colors.mutedForeground, fontSize = 12.sp, lineHeight = 17.sp)
                        }
                        if (cred.baseUrl.isNotBlank()) {
                            Text(
                                text = cred.baseUrl,
                                color = colors.brandBright,
                                fontFamily = FontFamily.Monospace,
                                fontSize = 11.5.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        if (cred.publicFields.isNotEmpty()) {
                            FlowRow(
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                cred.publicFields.forEach { (k, v) ->
                                    Text(
                                        text = "$k: $v",
                                        color = colors.mutedForeground,
                                        fontFamily = FontFamily.Monospace,
                                        fontSize = 11.sp,
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(6.dp))
                                            .background(colors.background)
                                            .border(1.dp, colors.border, RoundedCornerShape(6.dp))
                                            .clickable {
                                                haptics.tick()
                                                copyText(v)
                                                notice = "已复制 $k"
                                            }
                                            .padding(horizontal = 7.dp, vertical = 3.dp),
                                    )
                                }
                            }
                        }

                        // Secret fields box
                        val keys = (cred.secretPreviews.keys + cred.fieldKeys + (revealed?.keys ?: emptySet())).distinct()
                        if (keys.isNotEmpty()) {
                            Column(
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(colors.background)
                                    .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                                    .padding(10.dp),
                            ) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Text("加密密钥字段 (${keys.size})", color = colors.mutedForeground, fontSize = 11.sp)
                                    Text(
                                        text = when {
                                            busyReveal -> "解密中…"
                                            revealed != null -> "隐藏明文"
                                            else -> "查看明文"
                                        },
                                        color = colors.brandBright,
                                        fontSize = 11.5.sp,
                                        fontWeight = FontWeight.Medium,
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(6.dp))
                                            .background(colors.brand.copy(alpha = 0.14f))
                                            .clickable(enabled = !busyReveal) {
                                                haptics.tick()
                                                if (revealed != null) {
                                                    revealedById = revealedById - cred.id
                                                } else {
                                                    scope.launch {
                                                        revealingId = cred.id
                                                        CredentialsVaultApi.reveal(cred.id).fold(
                                                            onSuccess = { secrets ->
                                                                revealedById = revealedById + (cred.id to secrets)
                                                            },
                                                            onFailure = { error = it.message ?: "解密失败" },
                                                        )
                                                        revealingId = ""
                                                    }
                                                }
                                            }
                                            .padding(horizontal = 8.dp, vertical = 3.dp),
                                    )
                                }
                                keys.forEach { k ->
                                    val value = revealed?.get(k)
                                    val preview = cred.secretPreviews[k] ?: "••••••••"
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                        modifier = Modifier.fillMaxWidth(),
                                    ) {
                                        Text(
                                            text = k,
                                            color = colors.mutedForeground,
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 11.5.sp,
                                        )
                                        Text(
                                            text = value ?: preview,
                                            color = colors.foreground,
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 11.5.sp,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.weight(1f),
                                        )
                                        if (value != null) {
                                            Text(
                                                text = "复制",
                                                color = colors.brandBright,
                                                fontSize = 11.sp,
                                                fontWeight = FontWeight.Medium,
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(6.dp))
                                                    .background(colors.muted)
                                                    .clickable {
                                                        haptics.tick()
                                                        copyText(value)
                                                        notice = "已复制 $k 明文"
                                                    }
                                                    .padding(horizontal = 7.dp, vertical = 2.dp),
                                            )
                                        }
                                    }
                                }
                            }
                        }

                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text(
                                text = "调用 ${cred.useCount} 次" + if (cred.lastUsedAt.isNotBlank()) " · ${shortUpdatedAt(cred.lastUsedAt)}" else "",
                                color = colors.extraMuted,
                                fontSize = 11.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f),
                            )
                            TextButton(
                                label = "编辑",
                                enabled = busyId != cred.id,
                            ) {
                                haptics.tick()
                                editingCred = cred
                                createOpen = true
                            }
                            TextButton(
                                label = if (busyId == cred.id) "删除中…" else "删除",
                                color = colors.destructive,
                                enabled = busyId != cred.id,
                            ) {
                                busyId = cred.id
                                scope.launch {
                                    CredentialsVaultApi.delete(cred.id).fold(
                                        onSuccess = {
                                            notice = "已删除凭证「${cred.name}」"
                                            reload()
                                        },
                                        onFailure = { error = it.message ?: "删除失败" },
                                    )
                                    busyId = ""
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if (createOpen) {
        UpsertCredentialSheet(
            editing = editingCred,
            onDismiss = {
                createOpen = false
                editingCred = null
            },
            onSave = { name, kind, system, baseUrl, desc, secretKey, secretValue ->
                scope.launch {
                    CredentialsVaultApi.upsert(
                        editingId = editingCred?.id,
                        name = name,
                        kind = kind,
                        system = system,
                        baseUrl = baseUrl,
                        description = desc,
                        secretKey = secretKey,
                        secretValue = secretValue,
                    ).fold(
                        onSuccess = {
                            createOpen = false
                            editingCred = null
                            notice = "已保存凭证「$name」"
                            reload()
                        },
                        onFailure = {
                            Toast.makeText(context, it.message ?: "保存凭证失败", Toast.LENGTH_SHORT).show()
                        },
                    )
                }
            },
        )
    }
}

@Composable
private fun UpsertCredentialSheet(
    editing: MobileCredentialItem?,
    onDismiss: () -> Unit,
    onSave: (
        name: String,
        kind: String,
        system: String,
        baseUrl: String,
        desc: String,
        secretKey: String,
        secretValue: String,
    ) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var name by remember(editing) { mutableStateOf(editing?.name.orEmpty()) }
    var kind by remember(editing) { mutableStateOf(editing?.kind?.ifBlank { "api_key" } ?: "api_key") }
    var system by remember(editing) { mutableStateOf(editing?.system.orEmpty()) }
    var baseUrl by remember(editing) { mutableStateOf(editing?.baseUrl.orEmpty()) }
    var desc by remember(editing) { mutableStateOf(editing?.description.orEmpty()) }
    var secretKey by remember(editing) { mutableStateOf("api_key") }
    var secretValue by remember(editing) { mutableStateOf("") }

    WorkbenchBottomSheetDialog(
        onDismiss = onDismiss,
        title = if (editing != null) "编辑凭证" else "新建加密凭证",
        subtitle = "密钥字段将使用 AES-256-GCM 加密写入主机保险库",
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.horizontalScroll(rememberScrollState()),
            ) {
                listOf(
                    "api_key" to "API Key",
                    "bearer_token" to "Bearer",
                    "basic_auth" to "账号密码",
                    "database" to "数据库",
                    "custom" to "自定义",
                ).forEach { (k, label) ->
                    AnimatedFilterChip(label, selected = kind == k) { kind = k }
                }
            }
            MobileFormField(value = name, onValueChange = { name = it }, placeholder = "凭证名称（如 GitHub Token / 生产库）")
            MobileFormField(value = system, onValueChange = { system = it }, placeholder = "所属系统标识（可选，如 github / aliyun）")
            MobileFormField(value = baseUrl, onValueChange = { baseUrl = it }, placeholder = "服务地址（可选，如 https://api.github.com）", monospace = true)
            MobileFormField(value = desc, onValueChange = { desc = it }, placeholder = "用途说明（可选）")
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Box(modifier = Modifier.weight(0.42f)) {
                    MobileFormField(value = secretKey, onValueChange = { secretKey = it }, placeholder = "密钥键名", monospace = true)
                }
                Box(modifier = Modifier.weight(0.58f)) {
                    MobileFormField(
                        value = secretValue,
                        onValueChange = { secretValue = it },
                        placeholder = if (editing != null) "留空保留原密钥" else "密钥明文值",
                        monospace = true,
                    )
                }
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 4.dp),
            ) {
                Box(modifier = Modifier.weight(1f)) { TextButton(label = "取消", onClick = onDismiss) }
                TonalPillButton(
                    label = "加密保存",
                    enabled = name.isNotBlank() && (editing != null || secretValue.isNotBlank()),
                    container = colors.brand,
                    content = colors.onBrand,
                    modifier = Modifier.weight(1f),
                    onClick = { onSave(name, kind, system, baseUrl, desc, secretKey, secretValue) },
                )
            }
        }
    }
}
