package ai.astmora.workbench

import android.content.Context
import android.net.Uri
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.annotation.DrawableRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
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
import kotlin.math.abs

private val appsJson = Json {
    ignoreUnknownKeys = true
    isLenient = true
}

private fun JsonObject.aStr(key: String, fallback: String = ""): String =
    (this[key] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty().ifBlank { fallback }

private fun JsonObject.aBool(key: String, fallback: Boolean = false): Boolean =
    (this[key] as? JsonPrimitive)?.booleanOrNull ?: fallback

private fun JsonObject.aInt(key: String, fallback: Int = 0): Int =
    (this[key] as? JsonPrimitive)?.intOrNull ?: fallback

private fun JsonObject.aStrList(key: String): List<String> =
    (this[key] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull?.trim()?.takeIf(String::isNotEmpty) }.orEmpty()

private fun aParseObj(raw: String): JsonObject =
    runCatching { appsJson.parseToJsonElement(raw) as? JsonObject }.getOrNull() ?: JsonObject(emptyMap())

private fun aErr(raw: String, fallback: String): String {
    val obj = aParseObj(raw)
    return obj.aStr("error").ifBlank { obj.aStr("detail") }.ifBlank { fallback }
}

internal data class MobileWorkbenchApp(
    val id: String,
    val name: String,
    val navTitle: String = "",
    val description: String,
    val version: String,
    val category: String,
    val enabled: Boolean,
    val hasManagedRuntime: Boolean,
    val runtimeState: String,
    val hasSkillDoc: Boolean,
    val hasCli: Boolean,
    val hasUi: Boolean,
    val navUrl: String,
    val navLanUrl: String,
    val htmlEntry: String,
    val uiModule: String,
    val accentColorHex: String = "",
    val iconName: String = "",
    val removable: Boolean,
    val summary: String,
    val badges: List<String>,
) {
    val displayTitle: String
        get() = navTitle.ifBlank { name }
}

internal data class MobileAppStoreItem(
    val id: String,
    val sourceId: String,
    val sourceName: String,
    val name: String,
    val version: String,
    val category: String,
    val description: String,
    val tags: List<String>,
    val runtimeKind: String,
    val installed: Boolean,
    val installedVersion: String,
)

internal data class MobileLaunchpadGroup(
    val id: String,
    val name: String,
    val sortOrder: Int,
)

internal data class MobileLaunchpadItem(
    val id: String,
    val groupId: String,
    val title: String,
    val subtitle: String,
    val kind: String,
    val target: String,
    val lanUrl: String,
    val accentColorHex: String = "",
    val iconValue: String = "",
    val pinned: Boolean,
    val launchCount: Int,
)

internal data class MobileLaunchpadState(
    val groups: List<MobileLaunchpadGroup> = emptyList(),
    val items: List<MobileLaunchpadItem> = emptyList(),
    val networkMode: String = "auto",
)

internal object WorkbenchAppsApi {
    suspend fun listWorkbenchApps(): Result<List<MobileWorkbenchApp>> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = WorkbenchApi.request("/api/apps/workbench")
            if (status !in 200..299) error(aErr(raw, "读取工作台应用失败 (HTTP $status)"))
            val arr = (aParseObj(raw)["apps"] as? JsonArray).orEmpty()
            arr.mapNotNull { el ->
                val row = el as? JsonObject ?: return@mapNotNull null
                val m = row["manifest"] as? JsonObject ?: return@mapNotNull null
                val s = row["status"] as? JsonObject ?: JsonObject(emptyMap())
                val nav = s["nav_entry"] as? JsonObject ?: JsonObject(emptyMap())
                val rt = s["runtime"] as? JsonObject ?: JsonObject(emptyMap())
                val id = m.aStr("id")
                if (id.isBlank()) return@mapNotNull null
                val badgeLabels = (s["badges"] as? JsonArray).orEmpty().mapNotNull { b ->
                    (b as? JsonObject)?.aStr("label")?.takeIf { it.isNotBlank() }
                }
                val htmlEntry = nav.aStr("html_entry")
                val uiModule = nav.aStr("ui_module")
                val navUrl = nav.aStr("url")
                MobileWorkbenchApp(
                    id = id,
                    name = m.aStr("name", id),
                    navTitle = nav.aStr("title"),
                    description = m.aStr("description"),
                    version = m.aStr("version"),
                    category = m.aStr("category", "general"),
                    enabled = s.aBool("enabled", true),
                    hasManagedRuntime = m.aBool("has_managed_runtime", false) || rt.aStr("state").isNotBlank(),
                    runtimeState = rt.aStr("state"),
                    hasSkillDoc = m.aBool("has_skill_doc", false),
                    hasCli = m.aBool("has_cli", false),
                    hasUi = navUrl.isNotBlank() || htmlEntry.isNotBlank() || uiModule.isNotBlank() || m.aBool("has_bundled_ui", false),
                    navUrl = navUrl,
                    navLanUrl = nav.aStr("lan_url"),
                    htmlEntry = htmlEntry,
                    uiModule = uiModule,
                    accentColorHex = nav.aStr("accent_color"),
                    iconName = nav.aStr("icon"),
                    removable = m.aBool("removable", true),
                    summary = s.aStr("summary").ifBlank { s.aStr("subtitle") },
                    badges = badgeLabels,
                )
            }
        }
    }

    suspend fun setWorkbenchAppEnabled(id: String, enabled: Boolean): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val body = buildJsonObject {
                put("enabled", enabled)
                put("values", buildJsonObject {})
            }
            val (status, raw) = WorkbenchApi.request(
                "/api/apps/workbench/${Uri.encode(id)}/config",
                "PUT",
                body,
            )
            if (status !in 200..299) error(aErr(raw, "更新应用状态失败"))
        }
    }

    suspend fun restartWorkbenchApp(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = WorkbenchApi.request(
                "/api/apps/workbench/${Uri.encode(id)}/runtime/restart",
                "POST",
                buildJsonObject {},
            )
            if (status !in 200..299) error(aErr(raw, "重启托管服务失败"))
        }
    }

    suspend fun removeWorkbenchApp(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = WorkbenchApi.request(
                "/api/apps/workbench/${Uri.encode(id)}",
                "DELETE",
            )
            if (status !in 200..299) error(aErr(raw, "删除工作台应用失败"))
        }
    }

    suspend fun fetchStore(sync: Boolean = false): Result<List<MobileAppStoreItem>> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = if (sync) {
                WorkbenchApi.request("/api/apps/store/sync", "POST", buildJsonObject {})
            } else {
                WorkbenchApi.request("/api/apps/store")
            }
            if (status !in 200..299) error(aErr(raw, "读取应用商店失败 (HTTP $status)"))
            val arr = (aParseObj(raw)["apps"] as? JsonArray).orEmpty()
            arr.mapNotNull { el ->
                val o = el as? JsonObject ?: return@mapNotNull null
                val id = o.aStr("id")
                if (id.isBlank()) return@mapNotNull null
                MobileAppStoreItem(
                    id = id,
                    sourceId = o.aStr("source_id", "official"),
                    sourceName = o.aStr("source_name", "官方商店"),
                    name = o.aStr("name", id),
                    version = o.aStr("version"),
                    category = o.aStr("category", "general"),
                    description = o.aStr("description"),
                    tags = o.aStrList("tags"),
                    runtimeKind = o.aStr("runtime_kind"),
                    installed = o.aBool("installed", false),
                    installedVersion = o.aStr("installed_version"),
                )
            }
        }
    }

    suspend fun installStoreApp(id: String, sourceId: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val body = buildJsonObject {
                put("id", id)
                if (sourceId.isNotBlank()) put("source_id", sourceId)
            }
            val (status, raw) = WorkbenchApi.request("/api/apps/store/install", "POST", body)
            if (status !in 200..299) error(aErr(raw, "安装应用失败"))
        }
    }

    suspend fun uninstallStoreApp(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val body = buildJsonObject { put("id", id) }
            val (status, raw) = WorkbenchApi.request("/api/apps/store/uninstall", "POST", body)
            if (status !in 200..299) error(aErr(raw, "卸载应用失败"))
        }
    }

    suspend fun fetchLaunchpadState(): Result<MobileLaunchpadState> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = WorkbenchApi.request("/api/apps/state")
            if (status !in 200..299) error(aErr(raw, "读取网址导航失败 (HTTP $status)"))
            val root = aParseObj(raw)
            val groups = (root["groups"] as? JsonArray).orEmpty().mapNotNull { el ->
                val o = el as? JsonObject ?: return@mapNotNull null
                val id = o.aStr("id")
                if (id.isBlank()) return@mapNotNull null
                MobileLaunchpadGroup(
                    id = id,
                    name = o.aStr("name", id),
                    sortOrder = o.aInt("sort_order", 0),
                )
            }.sortedBy { it.sortOrder }
            val items = (root["items"] as? JsonArray).orEmpty().mapNotNull { el ->
                val o = el as? JsonObject ?: return@mapNotNull null
                val id = o.aStr("id")
                if (id.isBlank()) return@mapNotNull null
                MobileLaunchpadItem(
                    id = id,
                    groupId = o.aStr("group_id"),
                    title = o.aStr("title", id),
                    subtitle = o.aStr("subtitle"),
                    kind = o.aStr("kind", "web"),
                    target = o.aStr("target"),
                    lanUrl = o.aStr("lan_url"),
                    accentColorHex = o.aStr("accent_color"),
                    iconValue = o.aStr("icon_value"),
                    pinned = o.aBool("pinned", false),
                    launchCount = o.aInt("launch_count", 0),
                )
            }
            val prefs = root["prefs"] as? JsonObject ?: JsonObject(emptyMap())
            MobileLaunchpadState(
                groups = groups,
                items = items,
                networkMode = prefs.aStr("network_mode", "auto"),
            )
        }
    }

    suspend fun createLaunchpadItem(
        groupId: String,
        title: String,
        subtitle: String,
        target: String,
        lanUrl: String,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val body = buildJsonObject {
                put("group_id", groupId)
                put("title", title.trim())
                if (subtitle.isNotBlank()) put("subtitle", subtitle.trim())
                put("kind", "web")
                put("target", target.trim())
                if (lanUrl.isNotBlank()) put("lan_url", lanUrl.trim())
                put("open_mode", "external")
            }
            val (status, raw) = WorkbenchApi.request("/api/apps/items", "POST", body)
            if (status !in 200..299) error(aErr(raw, "添加网址失败"))
        }
    }

    suspend fun deleteLaunchpadItem(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = WorkbenchApi.request("/api/apps/items/${Uri.encode(id)}", "DELETE")
            if (status !in 200..299) error(aErr(raw, "删除网址失败"))
        }
    }

    suspend fun recordLaunch(id: String) {
        withContext(Dispatchers.IO) {
            runCatching {
                WorkbenchApi.request(
                    "/api/apps/items/${Uri.encode(id)}/launch",
                    "POST",
                    buildJsonObject {},
                )
            }
        }
    }

    suspend fun updateNetworkMode(mode: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val body = buildJsonObject { put("network_mode", mode) }
            val (status, raw) = WorkbenchApi.request("/api/apps/prefs", "PATCH", body)
            if (status !in 200..299) error(aErr(raw, "切换网络模式失败"))
        }
    }
}

private enum class AppsSubOverlay { None, Triggers, Mcp, Vault }

// ── Visual Accent & Icon Identity ──────────────────────────────────────────────────

private val CuratedAppPalette = listOf(
    Color(0xFF1F8A5B), // emerald
    Color(0xFF0EA5E9), // sky
    Color(0xFF8B5CF6), // violet
    Color(0xFF00B894), // mint teal
    Color(0xFFF59E0B), // amber
    Color(0xFFEC4899), // rose
    Color(0xFF3B82F6), // cobalt
    Color(0xFF14B8A6), // cyan teal
)

private fun parseHexColorOrNull(hex: String): Color? {
    val clean = hex.trim().removePrefix("#")
    return when (clean.length) {
        6 -> clean.toLongOrNull(16)?.let { Color(0xFF000000L or it) }
        8 -> clean.toLongOrNull(16)?.let { Color(it) }
        else -> null
    }
}

private fun Color.darken(factor: Float): Color = Color(
    red = (red * (1f - factor)).coerceIn(0f, 1f),
    green = (green * (1f - factor)).coerceIn(0f, 1f),
    blue = (blue * (1f - factor)).coerceIn(0f, 1f),
    alpha = alpha,
)

private fun Color.brighten(factor: Float): Color = Color(
    red = (red + (1f - red) * factor).coerceIn(0f, 1f),
    green = (green + (1f - green) * factor).coerceIn(0f, 1f),
    blue = (blue + (1f - blue) * factor).coerceIn(0f, 1f),
    alpha = alpha,
)

private fun resolveAppAccent(
    id: String,
    accentHex: String = "",
    category: String = "",
): Color {
    val lowerId = id.lowercase()
    // Give each core workbench app a distinct chromatic silhouette when sharing defaults
    when {
        lowerId.contains("backbrain") -> return Color(0xFF3B82F6)
        lowerId.contains("ops-studio") || lowerId == "ops" -> return Color(0xFF0EA5E9)
        lowerId.contains("comfyui") -> return Color(0xFF8B5CF6)
        lowerId.contains("mijia") -> return Color(0xFF00B894)
        lowerId.contains("studio") || lowerId.contains("astmora-pm") -> return Color(0xFF20744A)
    }
    parseHexColorOrNull(accentHex)?.let { return it }
    return when (category.lowercase()) {
        "ops", "infra" -> Color(0xFF0EA5E9)
        "life", "home", "iot" -> Color(0xFF00B894)
        "product", "design" -> Color(0xFF20744A)
        "ai", "creative" -> Color(0xFF8B5CF6)
        "engineering", "dev" -> Color(0xFF3B82F6)
        else -> CuratedAppPalette[abs(id.hashCode()) % CuratedAppPalette.size]
    }
}

@DrawableRes
private fun resolveAppIconRes(id: String, iconName: String = "", category: String = ""): Int {
    val icon = iconName.trim().lowercase()
    val lowerId = id.lowercase()
    return when {
        lowerId.contains("backbrain") -> R.drawable.ic_lucide_brain
        icon.contains("kanban") || lowerId.contains("studio") || lowerId.contains("astmora-pm") -> R.drawable.ic_lucide_kanban
        icon == "home" || lowerId.contains("mijia") || category.equals("life", ignoreCase = true) -> R.drawable.ic_lucide_home
        icon == "server" || lowerId.contains("ops") || category.equals("ops", ignoreCase = true) -> R.drawable.ic_lucide_server
        icon == "terminal" -> R.drawable.ic_lucide_terminal
        icon == "sparkles" || lowerId.contains("comfy") -> R.drawable.ic_lucide_sparkles
        icon == "folder" -> R.drawable.ic_lucide_folder
        icon == "globe" -> R.drawable.ic_lucide_globe
        icon == "brain" -> R.drawable.ic_lucide_brain
        icon == "zap" -> R.drawable.ic_lucide_zap
        icon.contains("message") -> R.drawable.ic_lucide_message_square
        icon.contains("file") || lowerId.contains("hello") -> R.drawable.ic_lucide_file_text
        category.equals("engineering", ignoreCase = true) -> R.drawable.ic_lucide_terminal
        else -> R.drawable.ic_lucide_layout_grid
    }
}

private fun appModeLabel(app: MobileWorkbenchApp): String = when {
    !app.enabled -> "已停用"
    app.runtimeState == "running" -> "运行中"
    app.navUrl.startsWith("http://", ignoreCase = true) || app.navUrl.startsWith("https://", ignoreCase = true) -> "局域网直连"
    app.uiModule.isNotBlank() -> "原生模块"
    app.htmlEntry.isNotBlank() -> "交互工作台"
    app.runtimeState == "on_demand" -> "按需唤醒"
    else -> "工作台应用"
}

private fun categoryDisplayName(raw: String): String = when (raw.lowercase()) {
    "product" -> "产品协作"
    "ops" -> "运维工具"
    "life" -> "智能生活"
    "engineering" -> "工程效率"
    "general" -> "通用工具"
    else -> raw.ifBlank { "应用" }
}

private fun compactUrlDisplay(url: String): String {
    val stripped = url.trim()
        .removePrefix("https://")
        .removePrefix("http://")
        .removePrefix("www.")
        .trimEnd('/')
    return if (stripped.length > 42) stripped.take(42) + "…" else stripped
}

private fun resolveMobileExternalUrl(context: Context, rawUrl: String): String {
    val clean = rawUrl.trim()
    if (clean.isEmpty()) return ""
    if (clean.startsWith("http://", ignoreCase = true) || clean.startsWith("https://", ignoreCase = true)) {
        return clean
    }
    val base = ServerEndpointStore.activeBaseUrl(context).trimEnd('/')
        .ifBlank { ServerEndpointStore.candidateEndpoints(context).firstOrNull()?.baseUrl?.trimEnd('/').orEmpty() }
    if (base.isEmpty()) return clean
    return if (clean.startsWith("/")) "$base$clean" else "$base/$clean"
}

private fun openUrlExternally(context: Context, url: String, toolbarColor: Color = Color(0xFF111414)) {
    MobileAppHostServer.openInCustomTab(context, url, toolbarColor)
}

private suspend fun openWorkbenchAppInRunner(
    context: Context,
    app: MobileWorkbenchApp,
    colors: WorkbenchColors,
    onOpenMiniApp: (MiniAppSession) -> Unit,
) {
    val launchUrl = withContext(Dispatchers.IO) {
        MobileAppHostServer.buildLaunchUrl(app, colors)
    }
    if (launchUrl.isBlank()) {
        Toast.makeText(context, "该应用暂无可打开的可视化界面", Toast.LENGTH_SHORT).show()
        return
    }
    onOpenMiniApp(
        MiniAppSession(
            id = app.id,
            title = app.displayTitle,
            subtitle = app.description.ifBlank { app.id },
            launchUrl = launchUrl,
            accentColor = resolveAppAccent(app.id, app.accentColorHex, app.category),
            iconRes = resolveAppIconRes(app.id, app.iconName, app.category),
            workbenchApp = app,
        ),
    )
}

private fun openBookmarkInRunner(
    context: Context,
    item: MobileLaunchpadItem,
    rawUrl: String,
    onOpenMiniApp: (MiniAppSession) -> Unit,
) {
    val resolved = resolveMobileExternalUrl(context, rawUrl)
    if (resolved.isBlank()) {
        Toast.makeText(context, "未配置可访问的地址", Toast.LENGTH_SHORT).show()
        return
    }
    val accent = parseHexColorOrNull(item.accentColorHex)
        ?: CuratedAppPalette[abs((item.title + item.id).hashCode()) % CuratedAppPalette.size]
    val iconRes = if (item.iconValue.isNotBlank()) {
        resolveAppIconRes(item.id, item.iconValue)
    } else {
        R.drawable.ic_lucide_globe
    }
    onOpenMiniApp(
        MiniAppSession(
            id = "bm:${item.id}",
            title = item.title,
            subtitle = compactUrlDisplay(resolved),
            launchUrl = resolved,
            accentColor = accent,
            iconRes = iconRes,
            workbenchApp = null,
        ),
    )
}

// ── Main Apps Hub Screen ───────────────────────────────────────────────────────────

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
internal fun AppsScreen(
    agents: List<AgentSummary>,
    serverConfigRevision: Int,
    onAskAgent: (agentId: String, prompt: String) -> Unit,
    onOpenRemoteDesktopSettings: () -> Unit,
    onOpenAgent: (String, String) -> Unit,
    onOpenMiniApp: (MiniAppSession) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()

    var activeTab by remember { mutableIntStateOf(0) } // 0 = 工作台, 1 = 常用网址, 2 = 应用商店
    var subOverlay by remember { mutableStateOf(AppsSubOverlay.None) }
    var searchOpen by remember { mutableStateOf(false) }

    var workbenchApps by remember { mutableStateOf<List<MobileWorkbenchApp>>(emptyList()) }
    var storeApps by remember { mutableStateOf<List<MobileAppStoreItem>>(emptyList()) }
    var launchpad by remember { mutableStateOf(MobileLaunchpadState()) }
    var loading by remember { mutableStateOf(true) }
    var refreshing by remember { mutableStateOf(false) }
    var syncingStore by remember { mutableStateOf(false) }
    var query by remember { mutableStateOf("") }
    var selectedGroupId by remember { mutableStateOf("") }
    var selectedStoreCategory by remember { mutableStateOf("") }
    var busyId by remember { mutableStateOf("") }
    var notice by remember { mutableStateOf("") }
    var error by remember { mutableStateOf("") }

    var actionApp by remember { mutableStateOf<MobileWorkbenchApp?>(null) }
    var actionBookmark by remember { mutableStateOf<MobileLaunchpadItem?>(null) }
    var addBookmarkOpen by remember { mutableStateOf(false) }

    suspend fun reloadAll(isRefresh: Boolean = false) {
        if (isRefresh) refreshing = true else if (workbenchApps.isEmpty() && launchpad.items.isEmpty()) loading = true
        error = ""
        val wbRes = WorkbenchAppsApi.listWorkbenchApps()
        val lpRes = WorkbenchAppsApi.fetchLaunchpadState()
        val stRes = WorkbenchAppsApi.fetchStore(sync = false)
        wbRes.onSuccess { workbenchApps = it }.onFailure { if (error.isBlank()) error = it.message.orEmpty() }
        lpRes.onSuccess { launchpad = it }
        stRes.onSuccess { storeApps = it }
        loading = false
        refreshing = false
    }

    LaunchedEffect(serverConfigRevision) { reloadAll() }

    LaunchedEffect(notice) {
        if (notice.isNotBlank()) {
            delay(2600)
            notice = ""
        }
    }

    BackHandler(enabled = subOverlay != AppsSubOverlay.None || searchOpen) {
        haptics.tick()
        if (subOverlay != AppsSubOverlay.None) {
            subOverlay = AppsSubOverlay.None
        } else {
            searchOpen = false
            query = ""
        }
    }

    val runningCount = workbenchApps.count { it.enabled && it.runtimeState == "running" }

    AnimatedContent(
        targetState = subOverlay,
        transitionSpec = {
            if (targetState != AppsSubOverlay.None) {
                (slideInHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { (it * 0.3f).toInt() } + fadeIn(tween(180))) togetherWith
                    (slideOutHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { -(it * 0.15f).toInt() } + fadeOut(tween(140)))
            } else {
                (slideInHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { -(it * 0.15f).toInt() } + fadeIn(tween(180))) togetherWith
                    (slideOutHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { (it * 0.3f).toInt() } + fadeOut(tween(140)))
            }
        },
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background),
        label = "apps-sub-overlay",
    ) { overlay ->
        when (overlay) {
            AppsSubOverlay.Triggers -> TriggersOverlayScreen(
                agents = agents,
                onBack = { subOverlay = AppsSubOverlay.None },
            )
            AppsSubOverlay.Mcp -> McpServersOverlayScreen(
                onBack = { subOverlay = AppsSubOverlay.None },
            )
            AppsSubOverlay.Vault -> CredentialsVaultOverlayScreen(
                onBack = { subOverlay = AppsSubOverlay.None },
            )
            AppsSubOverlay.None -> {
                Column(
                    modifier = Modifier
                        .fillMaxSize()
                        .background(colors.background),
                ) {
                    PhoneBar(
                        largeTitle = true,
                        title = "应用",
                        subtitle = when (activeTab) {
                            0 -> if (runningCount > 0) "$runningCount 个服务运行中 · ${workbenchApps.size} 款工作台应用" else "已安装 ${workbenchApps.size} 款工作台应用"
                            1 -> "${launchpad.items.size} 个网址与快捷入口"
                            else -> "官方与扩展商店 · ${storeApps.size} 款应用"
                        },
                        actions = {
                            WorkbenchBarIconButton(
                                iconRes = R.drawable.ic_lucide_search,
                                contentDescription = "搜索",
                                active = searchOpen || query.isNotBlank(),
                                onClick = {
                                    haptics.tick()
                                    if (searchOpen && query.isNotBlank()) {
                                        query = ""
                                    } else {
                                        searchOpen = !searchOpen
                                        if (!searchOpen) query = ""
                                    }
                                },
                            )
                            when (activeTab) {
                                1 -> {
                                    Box(
                                        contentAlignment = Alignment.Center,
                                        modifier = Modifier
                                            .size(36.dp)
                                            .clip(CircleShape)
                                            .background(colors.brand)
                                            .bouncyClickable(pressedScale = 0.90f) {
                                                haptics.tick()
                                                addBookmarkOpen = true
                                            },
                                    ) {
                                        Icon(
                                            painter = painterResource(R.drawable.ic_lucide_plus),
                                            contentDescription = "添加网址",
                                            tint = colors.onBrand,
                                            modifier = Modifier.size(17.dp),
                                        )
                                    }
                                }
                                2 -> {
                                    Box(
                                        contentAlignment = Alignment.Center,
                                        modifier = Modifier
                                            .size(36.dp)
                                            .clip(CircleShape)
                                            .background(colors.brand.copy(alpha = 0.14f))
                                            .bouncyClickable(enabled = !syncingStore, pressedScale = 0.90f) {
                                                haptics.tick()
                                                syncingStore = true
                                                scope.launch {
                                                    WorkbenchAppsApi.fetchStore(sync = true).fold(
                                                        onSuccess = {
                                                            storeApps = it
                                                            notice = "商店索引已同步 (${it.size} 款)"
                                                        },
                                                        onFailure = { error = it.message ?: "同步失败" },
                                                    )
                                                    syncingStore = false
                                                }
                                            },
                                    ) {
                                        if (syncingStore) {
                                            CircularProgressIndicator(
                                                color = colors.brandBright,
                                                strokeWidth = 1.8.dp,
                                                modifier = Modifier.size(15.dp),
                                            )
                                        } else {
                                            Icon(
                                                painter = painterResource(R.drawable.ic_lucide_refresh_cw),
                                                contentDescription = "同步商店",
                                                tint = colors.brandBright,
                                                modifier = Modifier.size(16.dp),
                                            )
                                        }
                                    }
                                }
                                else -> Unit
                            }
                        },
                    )

                    // Sleek compact 3-segment switcher
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 16.dp, vertical = 4.dp)
                            .clip(RoundedCornerShape(13.dp))
                            .background(colors.muted.copy(alpha = 0.68f))
                            .padding(3.dp),
                        horizontalArrangement = Arrangement.spacedBy(3.dp),
                    ) {
                        val tabItems = listOf(
                            "工作台" to workbenchApps.size.takeIf { it > 0 },
                            "常用网址" to null,
                            "应用商店" to storeApps.count { !it.installed }.takeIf { it > 0 },
                        )
                        tabItems.forEachIndexed { idx, (label, badge) ->
                            val selected = activeTab == idx
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .weight(1f)
                                    .height(34.dp)
                                    .then(
                                        if (selected) {
                                            Modifier.shadow(
                                                2.dp,
                                                RoundedCornerShape(10.dp),
                                                ambientColor = Color.Black.copy(alpha = 0.12f),
                                                spotColor = Color.Black.copy(alpha = 0.12f),
                                            )
                                        } else {
                                            Modifier
                                        },
                                    )
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(if (selected) colors.card else Color.Transparent)
                                    .bouncyClickable(pressedScale = 0.96f) {
                                        if (activeTab != idx) {
                                            haptics.tick()
                                            activeTab = idx
                                        }
                                    },
                            ) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                                ) {
                                    Text(
                                        text = label,
                                        color = if (selected) colors.foreground else colors.mutedForeground,
                                        fontSize = 13.sp,
                                        fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                                        maxLines = 1,
                                    )
                                    if (badge != null) {
                                        Text(
                                            text = "$badge",
                                            color = if (selected) colors.brandBright else colors.extraMuted,
                                            fontSize = 11.sp,
                                            fontWeight = FontWeight.SemiBold,
                                        )
                                    }
                                }
                            }
                        }
                    }

                    // On-demand animated search bar (zero clutter when closed)
                    AnimatedVisibility(
                        visible = searchOpen || query.isNotBlank(),
                        enter = expandVertically(tween(180)) + fadeIn(tween(160)),
                        exit = shrinkVertically(tween(150)) + fadeOut(tween(120)),
                    ) {
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 16.dp, vertical = 6.dp),
                        ) {
                            SearchField(
                                value = query,
                                onValueChange = { query = it },
                                placeholder = when (activeTab) {
                                    0 -> "搜索工作台应用…"
                                    1 -> "搜索网址、标题或域名…"
                                    else -> "搜索应用商店名称、分类或标签…"
                                },
                                bordered = true,
                                modifier = Modifier.fillMaxWidth(),
                            )
                        }
                    }

                    AnimatedVisibility(visible = notice.isNotBlank()) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 16.dp, vertical = 5.dp)
                                .clip(RoundedCornerShape(12.dp))
                                .background(colors.brand.copy(alpha = 0.13f))
                                .border(0.75.dp, colors.brand.copy(alpha = 0.25f), RoundedCornerShape(12.dp))
                                .padding(horizontal = 12.dp, vertical = 8.dp),
                        ) {
                            Box(
                                modifier = Modifier
                                    .size(7.dp)
                                    .clip(CircleShape)
                                    .background(colors.brandBright),
                            )
                            Text(
                                text = notice,
                                color = colors.brandBright,
                                fontSize = 12.5.sp,
                                fontWeight = FontWeight.Medium,
                            )
                        }
                    }

                    PullToRefreshBox(
                        isRefreshing = refreshing,
                        onRefresh = { scope.launch { reloadAll(isRefresh = true) } },
                        modifier = Modifier
                            .fillMaxWidth()
                            .weight(1f),
                    ) {
                        val needle = query.trim().lowercase()
                        LazyColumn(
                            modifier = Modifier.fillMaxSize(),
                            contentPadding = PaddingValues(start = 16.dp, top = 10.dp, end = 16.dp, bottom = 30.dp),
                            verticalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            if (loading) {
                                item(key = "apps-skeleton") { ShimmerSkeletonRows(count = 5, chatMode = false) }
                            } else if (error.isNotBlank() && workbenchApps.isEmpty() && storeApps.isEmpty()) {
                                item(key = "apps-err") { EmptyText(error, colors.destructive) }
                            } else {
                                when (activeTab) {
                                    // ═══════════════════════════════════════════════
                                    // TAB 0: WORKBENCH BENTO LAUNCHER + POWER TOOLS
                                    // ═══════════════════════════════════════════════
                                    0 -> {
                                        val filteredApps = workbenchApps.filter { app ->
                                            needle.isEmpty() ||
                                                app.name.lowercase().contains(needle) ||
                                                app.displayTitle.lowercase().contains(needle) ||
                                                app.id.lowercase().contains(needle) ||
                                                app.description.lowercase().contains(needle)
                                        }
                                        val openApp: (MobileWorkbenchApp) -> Unit = { app ->
                                            haptics.tick()
                                            if (!app.enabled) {
                                                actionApp = app
                                            } else {
                                                scope.launch {
                                                    openWorkbenchAppInRunner(context, app, colors, onOpenMiniApp)
                                                }
                                            }
                                        }

                                        if (filteredApps.isEmpty()) {
                                            item(key = "wb-empty") {
                                                EmptyText(
                                                    if (needle.isNotEmpty()) "没有匹配的工作台应用" else "暂无已安装的工作台应用，可切换到「应用商店」一键获取。",
                                                    colors.mutedForeground,
                                                )
                                            }
                                        } else {
                                            // If odd count, elevate the primary running app to a full-width Hero card
                                            // so the remaining even apps form a crisp, symmetrical 2-column Bento grid.
                                            val heroApp = if (filteredApps.size % 2 == 1) {
                                                filteredApps.firstOrNull { it.enabled && it.runtimeState == "running" }
                                                    ?: filteredApps.first()
                                            } else {
                                                null
                                            }
                                            val gridApps = if (heroApp != null) {
                                                filteredApps.filter { it.id != heroApp.id }
                                            } else {
                                                filteredApps
                                            }

                                            if (heroApp != null) {
                                                item(key = "wb-hero-${heroApp.id}") {
                                                    WorkbenchAppHeroCard(
                                                        app = heroApp,
                                                        busy = busyId == heroApp.id,
                                                        onOpen = { openApp(heroApp) },
                                                        onMore = {
                                                            haptics.tick()
                                                            actionApp = heroApp
                                                        },
                                                    )
                                                }
                                            }

                                            val rows = gridApps.chunked(2)
                                            itemsIndexed(
                                                rows,
                                                key = { idx, pair -> "wb-row-$idx-${pair.first().id}" },
                                            ) { _, pair ->
                                                Row(
                                                    horizontalArrangement = Arrangement.spacedBy(11.dp),
                                                    modifier = Modifier.fillMaxWidth(),
                                                ) {
                                                    pair.forEach { app ->
                                                        WorkbenchAppBentoCard(
                                                            app = app,
                                                            busy = busyId == app.id,
                                                            modifier = Modifier.weight(1f),
                                                            onOpen = { openApp(app) },
                                                            onMore = {
                                                                haptics.tick()
                                                                actionApp = app
                                                            },
                                                        )
                                                    }
                                                    if (pair.size == 1) {
                                                        Spacer(modifier = Modifier.weight(1f))
                                                    }
                                                }
                                            }
                                        }

                                        // Docked Capability Bento (2x2) — clean, readable, scrolls naturally
                                        if (needle.isEmpty()) {
                                            item(key = "wb-tools-header") {
                                                Spacer(modifier = Modifier.height(4.dp))
                                                WorkbenchSectionHeader(title = "工作台能力")
                                            }
                                            item(key = "wb-tools-grid") {
                                                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                                                    Row(
                                                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                                                        modifier = Modifier.fillMaxWidth(),
                                                    ) {
                                                        CapabilityBentoTile(
                                                            iconRes = R.drawable.ic_lucide_zap,
                                                            title = "触发器",
                                                            subtitle = "定时任务与事件流",
                                                            accent = Color(0xFFF59E0B),
                                                            modifier = Modifier.weight(1f),
                                                            onClick = {
                                                                haptics.tick()
                                                                subOverlay = AppsSubOverlay.Triggers
                                                            },
                                                        )
                                                        CapabilityBentoTile(
                                                            iconRes = R.drawable.ic_lucide_terminal,
                                                            title = "MCP 服务",
                                                            subtitle = "模型工具协议管理",
                                                            accent = colors.brandBright,
                                                            modifier = Modifier.weight(1f),
                                                            onClick = {
                                                                haptics.tick()
                                                                subOverlay = AppsSubOverlay.Mcp
                                                            },
                                                        )
                                                    }
                                                    Row(
                                                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                                                        modifier = Modifier.fillMaxWidth(),
                                                    ) {
                                                        CapabilityBentoTile(
                                                            iconRes = R.drawable.ic_lucide_shield_check,
                                                            title = "凭证库",
                                                            subtitle = "SSH / 密钥安全托管",
                                                            accent = Color(0xFF00B894),
                                                            modifier = Modifier.weight(1f),
                                                            onClick = {
                                                                haptics.tick()
                                                                subOverlay = AppsSubOverlay.Vault
                                                            },
                                                        )
                                                        CapabilityBentoTile(
                                                            iconRes = R.drawable.ic_lucide_monitor_smartphone,
                                                            title = "远程控电脑",
                                                            subtitle = "实时桌面直连控制",
                                                            accent = Color(0xFF3B82F6),
                                                            modifier = Modifier.weight(1f),
                                                            onClick = {
                                                                haptics.tick()
                                                                onOpenRemoteDesktopSettings()
                                                            },
                                                        )
                                                    }
                                                }
                                            }
                                        }
                                    }

                                    // ═══════════════════════════════════════════════
                                    // TAB 1: LAUNCHPAD — PINNED RAIL + VIRTUALIZED LIST
                                    // ═══════════════════════════════════════════════
                                    1 -> {
                                        val openBookmark: (MobileLaunchpadItem) -> Unit = { item ->
                                            haptics.tick()
                                            scope.launch { WorkbenchAppsApi.recordLaunch(item.id) }
                                            when (item.kind) {
                                                "agent" -> onOpenAgent(item.target, "")
                                                "local" -> Toast.makeText(
                                                    context,
                                                    "「${item.title}」为桌面端本地程序，请在电脑工作台启动",
                                                    Toast.LENGTH_SHORT,
                                                ).show()
                                                else -> {
                                                    val chosen = if (launchpad.networkMode == "lan" && item.lanUrl.isNotBlank()) {
                                                        item.lanUrl
                                                    } else {
                                                        item.target.ifBlank { item.lanUrl }
                                                    }
                                                    openBookmarkInRunner(context, item, chosen, onOpenMiniApp)
                                                }
                                            }
                                        }

                                        val pinnedItems = launchpad.items.filter { it.pinned && it.kind != "local" }
                                        if (needle.isEmpty() && selectedGroupId.isBlank() && pinnedItems.isNotEmpty()) {
                                            item(key = "lp-pinned-hdr") {
                                                WorkbenchSectionHeader(title = "置顶常用", count = pinnedItems.size)
                                            }
                                            item(key = "lp-pinned-rail") {
                                                LazyRow(
                                                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                                                    modifier = Modifier.fillMaxWidth(),
                                                ) {
                                                    items(pinnedItems, key = { "pin-${it.id}" }) { bm ->
                                                        PinnedBookmarkTile(
                                                            item = bm,
                                                            onOpen = { openBookmark(bm) },
                                                        )
                                                    }
                                                }
                                            }
                                        }

                                        if (launchpad.groups.isNotEmpty() || launchpad.items.isNotEmpty()) {
                                            item(key = "lp-filters") {
                                                Row(
                                                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                                                    verticalAlignment = Alignment.CenterVertically,
                                                    modifier = Modifier
                                                        .fillMaxWidth()
                                                        .horizontalScroll(rememberScrollState()),
                                                ) {
                                                    val netLabel = when (launchpad.networkMode) {
                                                        "lan" -> "内网优先"
                                                        "wan" -> "外网优先"
                                                        else -> "自动选网"
                                                    }
                                                    AnimatedFilterChip(
                                                        label = netLabel,
                                                        selected = launchpad.networkMode != "auto",
                                                        highlightDot = colors.statusOnline,
                                                    ) {
                                                        val next = when (launchpad.networkMode) {
                                                            "auto" -> "lan"
                                                            "lan" -> "wan"
                                                            else -> "auto"
                                                        }
                                                        scope.launch {
                                                            WorkbenchAppsApi.updateNetworkMode(next).onSuccess {
                                                                launchpad = launchpad.copy(networkMode = next)
                                                            }
                                                        }
                                                    }
                                                    AnimatedFilterChip(
                                                        label = "全部",
                                                        count = launchpad.items.size,
                                                        selected = selectedGroupId.isBlank(),
                                                    ) { selectedGroupId = "" }
                                                    launchpad.groups.forEach { grp ->
                                                        val cnt = launchpad.items.count { it.groupId == grp.id }
                                                        if (cnt > 0) {
                                                            AnimatedFilterChip(
                                                                label = grp.name,
                                                                count = cnt,
                                                                selected = selectedGroupId == grp.id,
                                                            ) { selectedGroupId = grp.id }
                                                        }
                                                    }
                                                }
                                            }
                                        }

                                        val filteredItems = launchpad.items.filter { item ->
                                            val matchGroup = selectedGroupId.isBlank() || item.groupId == selectedGroupId
                                            val matchQuery = needle.isEmpty() ||
                                                item.title.lowercase().contains(needle) ||
                                                item.subtitle.lowercase().contains(needle) ||
                                                item.target.lowercase().contains(needle)
                                            matchGroup && matchQuery
                                        }

                                        if (filteredItems.isEmpty()) {
                                            item(key = "lp-empty") {
                                                EmptyText(
                                                    if (needle.isNotEmpty()) "没有匹配的快捷入口" else "暂无快捷网址，点右上角「+」添加常用入口。",
                                                    colors.mutedForeground,
                                                )
                                            }
                                        } else {
                                            // Virtualized rows — butter-smooth even with 300+ bookmarks
                                            itemsIndexed(
                                                filteredItems,
                                                key = { _, item -> "bm-${item.id}" },
                                            ) { _, item ->
                                                LaunchpadBookmarkCard(
                                                    item = item,
                                                    networkMode = launchpad.networkMode,
                                                    onOpen = { openBookmark(item) },
                                                    onMore = {
                                                        haptics.tick()
                                                        actionBookmark = item
                                                    },
                                                )
                                            }
                                        }
                                    }

                                    // ═══════════════════════════════════════════════
                                    // TAB 2: CURATED APP STORE SHOWCASE
                                    // ═══════════════════════════════════════════════
                                    else -> {
                                        val categories = storeApps.map { it.category }.distinct().filter { it.isNotBlank() }
                                        if (categories.isNotEmpty()) {
                                            item(key = "store-cats") {
                                                Row(
                                                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                                                    modifier = Modifier
                                                        .fillMaxWidth()
                                                        .horizontalScroll(rememberScrollState()),
                                                ) {
                                                    AnimatedFilterChip(
                                                        label = "全部",
                                                        count = storeApps.size,
                                                        selected = selectedStoreCategory.isBlank(),
                                                    ) { selectedStoreCategory = "" }
                                                    categories.forEach { cat ->
                                                        val cnt = storeApps.count { it.category == cat }
                                                        AnimatedFilterChip(
                                                            label = categoryDisplayName(cat),
                                                            count = cnt,
                                                            selected = selectedStoreCategory == cat,
                                                        ) { selectedStoreCategory = cat }
                                                    }
                                                }
                                            }
                                        }

                                        val filteredStore = storeApps.filter { item ->
                                            val matchCat = selectedStoreCategory.isBlank() || item.category == selectedStoreCategory
                                            val matchQuery = needle.isEmpty() ||
                                                item.name.lowercase().contains(needle) ||
                                                item.id.lowercase().contains(needle) ||
                                                item.description.lowercase().contains(needle) ||
                                                item.tags.any { it.lowercase().contains(needle) }
                                            matchCat && matchQuery
                                        }

                                        if (filteredStore.isEmpty()) {
                                            item(key = "store-empty") {
                                                EmptyText(
                                                    if (needle.isNotEmpty()) "商店中没有匹配的应用" else "商店索引为空，点右上角刷新同步官方商店。",
                                                    colors.mutedForeground,
                                                )
                                            }
                                        } else {
                                            itemsIndexed(
                                                filteredStore,
                                                key = { _, it -> "store-${it.sourceId}-${it.id}" },
                                            ) { _, item ->
                                                val installedApp = workbenchApps.firstOrNull { it.id == item.id }
                                                AppStoreShowcaseCard(
                                                    item = item,
                                                    busy = busyId == item.id,
                                                    canOpen = installedApp != null && installedApp.enabled,
                                                    onOpen = {
                                                        installedApp?.let { wb ->
                                                            haptics.tick()
                                                            scope.launch {
                                                                openWorkbenchAppInRunner(context, wb, colors, onOpenMiniApp)
                                                            }
                                                        }
                                                    },
                                                    onInstall = {
                                                        haptics.tick()
                                                        busyId = item.id
                                                        scope.launch {
                                                            WorkbenchAppsApi.installStoreApp(item.id, item.sourceId).fold(
                                                                onSuccess = {
                                                                    notice = "已安装「${item.name}」"
                                                                    reloadAll(isRefresh = true)
                                                                },
                                                                onFailure = { error = it.message ?: "安装失败" },
                                                            )
                                                            busyId = ""
                                                        }
                                                    },
                                                    onUninstall = {
                                                        haptics.tick()
                                                        busyId = item.id
                                                        scope.launch {
                                                            WorkbenchAppsApi.uninstallStoreApp(item.id).fold(
                                                                onSuccess = {
                                                                    notice = "已卸载「${item.name}」"
                                                                    reloadAll(isRefresh = true)
                                                                },
                                                                onFailure = { error = it.message ?: "卸载失败" },
                                                            )
                                                            busyId = ""
                                                        }
                                                    },
                                                )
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

    // ── App Management Bottom Sheet ────────────────────────────────────────────────
    actionApp?.let { app ->
        val canOpen = app.hasUi || app.navUrl.isNotBlank() || app.htmlEntry.isNotBlank() || app.uiModule.isNotBlank() || app.hasManagedRuntime
        WorkbenchBottomSheetDialog(
            onDismiss = { actionApp = null },
            title = app.name,
            subtitle = buildString {
                append(app.id)
                if (app.version.isNotBlank()) append(" · v${app.version}")
                append(" · ").append(appModeLabel(app))
            },
        ) {
            if (app.description.isNotBlank()) {
                Text(
                    text = app.description,
                    color = colors.mutedForeground,
                    fontSize = 12.5.sp,
                    lineHeight = 18.sp,
                    modifier = Modifier.padding(bottom = 12.dp),
                )
            }
            WorkbenchGroupedSurface(containerColor = colors.card) {
                if (canOpen && app.enabled) {
                    WorkbenchActionSheetRow(
                        iconRes = R.drawable.ic_lucide_arrow_up_right,
                        title = "立即打开应用",
                        subtitle = "在工作台内全屏直开，无浏览器地址栏",
                        onClick = {
                            actionApp = null
                            scope.launch {
                                openWorkbenchAppInRunner(context, app, colors, onOpenMiniApp)
                            }
                        },
                    )
                    WorkbenchInsetDivider(startIndent = 60.dp)
                }
                WorkbenchActionSheetRow(
                    iconRes = R.drawable.ic_lucide_sparkles,
                    title = "让智能体使用此应用",
                    subtitle = "带入中枢对话直接调用该应用能力",
                    onClick = {
                        actionApp = null
                        val defaultAgent = agents.firstOrNull { it.id == INTELLIGENCE_HUB_AGENT_ID }?.id
                            ?: agents.firstOrNull()?.id
                            ?: INTELLIGENCE_HUB_AGENT_ID
                        onAskAgent(defaultAgent, "请使用工作台应用「${app.name}」(${app.id}) 帮我：")
                    },
                )
                WorkbenchInsetDivider(startIndent = 60.dp)
                WorkbenchActionSheetRow(
                    iconRes = R.drawable.ic_lucide_zap,
                    title = if (app.enabled) "停用应用" else "启用应用",
                    subtitle = if (app.enabled) "当前已启用，点击暂停该应用" else "当前已停用，点击恢复启用",
                    onClick = {
                        actionApp = null
                        busyId = app.id
                        scope.launch {
                            WorkbenchAppsApi.setWorkbenchAppEnabled(app.id, !app.enabled).fold(
                                onSuccess = {
                                    notice = if (!app.enabled) "已启用「${app.name}」" else "已停用「${app.name}」"
                                    reloadAll(isRefresh = true)
                                },
                                onFailure = { error = it.message ?: "切换状态失败" },
                            )
                            busyId = ""
                        }
                    },
                )
                if (app.hasManagedRuntime) {
                    WorkbenchInsetDivider(startIndent = 60.dp)
                    WorkbenchActionSheetRow(
                        iconRes = R.drawable.ic_lucide_refresh_cw,
                        title = "重启托管服务",
                        subtitle = "重新拉起该应用后台运行进程",
                        onClick = {
                            actionApp = null
                            busyId = app.id
                            scope.launch {
                                WorkbenchAppsApi.restartWorkbenchApp(app.id).fold(
                                    onSuccess = {
                                        notice = "已重启「${app.name}」托管服务"
                                        reloadAll(isRefresh = true)
                                    },
                                    onFailure = { error = it.message ?: "重启失败" },
                                )
                                busyId = ""
                            }
                        },
                    )
                }
                if (app.removable) {
                    WorkbenchInsetDivider(startIndent = 60.dp)
                    WorkbenchActionSheetRow(
                        iconRes = R.drawable.ic_lucide_trash_2,
                        title = "卸载应用",
                        subtitle = "从当前主机移除该工作台应用",
                        destructive = true,
                        onClick = {
                            actionApp = null
                            busyId = app.id
                            scope.launch {
                                WorkbenchAppsApi.removeWorkbenchApp(app.id).fold(
                                    onSuccess = {
                                        notice = "已卸载「${app.name}」"
                                        reloadAll(isRefresh = true)
                                    },
                                    onFailure = { error = it.message ?: "卸载失败" },
                                )
                                busyId = ""
                            }
                        },
                    )
                }
            }
        }
    }

    // ── Bookmark Management Bottom Sheet ───────────────────────────────────────────
    actionBookmark?.let { bm ->
        WorkbenchBottomSheetDialog(
            onDismiss = { actionBookmark = null },
            title = bm.title,
            subtitle = compactUrlDisplay(bm.target.ifBlank { bm.lanUrl }),
        ) {
            WorkbenchGroupedSurface(containerColor = colors.card) {
                if (bm.target.isNotBlank() && bm.kind != "local") {
                    WorkbenchActionSheetRow(
                        iconRes = R.drawable.ic_lucide_globe,
                        title = "打开主地址",
                        subtitle = compactUrlDisplay(bm.target),
                        onClick = {
                            actionBookmark = null
                            openBookmarkInRunner(context, bm, bm.target, onOpenMiniApp)
                        },
                    )
                }
                if (bm.lanUrl.isNotBlank()) {
                    if (bm.target.isNotBlank() && bm.kind != "local") WorkbenchInsetDivider(startIndent = 60.dp)
                    WorkbenchActionSheetRow(
                        iconRes = R.drawable.ic_lucide_server,
                        title = "打开内网直连地址",
                        subtitle = compactUrlDisplay(bm.lanUrl),
                        onClick = {
                            actionBookmark = null
                            openBookmarkInRunner(context, bm, bm.lanUrl, onOpenMiniApp)
                        },
                    )
                }
                if (bm.target.isNotBlank() && bm.kind != "local" || bm.lanUrl.isNotBlank()) {
                    WorkbenchInsetDivider(startIndent = 60.dp)
                }
                WorkbenchActionSheetRow(
                    iconRes = R.drawable.ic_lucide_trash_2,
                    title = "删除快捷入口",
                    subtitle = "从工作台常用网址中移除",
                    destructive = true,
                    onClick = {
                        actionBookmark = null
                        scope.launch {
                            WorkbenchAppsApi.deleteLaunchpadItem(bm.id).fold(
                                onSuccess = {
                                    notice = "已删除「${bm.title}」"
                                    reloadAll(isRefresh = true)
                                },
                                onFailure = { error = it.message ?: "删除失败" },
                            )
                        }
                    },
                )
            }
        }
    }

    if (addBookmarkOpen) {
        AddLaunchpadBookmarkSheet(
            groups = launchpad.groups,
            onDismiss = { addBookmarkOpen = false },
            onSave = { groupId, title, subtitle, target, lanUrl ->
                scope.launch {
                    WorkbenchAppsApi.createLaunchpadItem(groupId, title, subtitle, target, lanUrl).fold(
                        onSuccess = {
                            addBookmarkOpen = false
                            notice = "已添加「$title」"
                            reloadAll(isRefresh = true)
                        },
                        onFailure = { Toast.makeText(context, it.message ?: "添加失败", Toast.LENGTH_SHORT).show() },
                    )
                }
            },
        )
    }
}

// ── Jewel-Like App Icon Squircle ───────────────────────────────────────────────────

@Composable
internal fun AppIconBadge(
    @DrawableRes iconRes: Int,
    accent: Color,
    size: Dp = 44.dp,
    iconSize: Dp = 21.dp,
    cornerRadius: Dp = 14.dp,
    showLiveDot: Boolean = false,
) {
    val colors = LocalWorkbenchColors.current
    val shape = RoundedCornerShape(cornerRadius)
    Box {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(size)
                .shadow(
                    elevation = 8.dp,
                    shape = shape,
                    ambientColor = accent.copy(alpha = 0.34f),
                    spotColor = accent.copy(alpha = 0.42f),
                )
                .clip(shape)
                .background(
                    Brush.linearGradient(
                        colors = listOf(
                            accent.brighten(0.12f),
                            accent.darken(0.18f),
                        ),
                    ),
                )
                .border(0.75.dp, Color.White.copy(alpha = 0.24f), shape),
        ) {
            Icon(
                painter = painterResource(iconRes),
                contentDescription = null,
                tint = Color.White,
                modifier = Modifier.size(iconSize),
            )
        }
        if (showLiveDot) {
            Box(
                modifier = Modifier
                    .align(Alignment.BottomEnd)
                    .size(11.dp)
                    .clip(CircleShape)
                    .background(colors.statusOnline)
                    .border(2.dp, colors.card, CircleShape),
            )
        }
    }
}

// ── Tab 0: Hero Spotlight App Card ─────────────────────────────────────────────────

@Composable
private fun WorkbenchAppHeroCard(
    app: MobileWorkbenchApp,
    busy: Boolean,
    onOpen: () -> Unit,
    onMore: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val isDark = colors.background.luminance() < 0.5f
    val accent = resolveAppAccent(app.id, app.accentColorHex, app.category)
    val iconRes = resolveAppIconRes(app.id, app.iconName, app.category)
    val running = app.enabled && app.runtimeState == "running"
    val shape = RoundedCornerShape(22.dp)

    Box(
        modifier = Modifier
            .fillMaxWidth()
            .shadow(
                elevation = if (isDark) 6.dp else 4.dp,
                shape = shape,
                ambientColor = accent.copy(alpha = if (isDark) 0.20f else 0.12f),
                spotColor = accent.copy(alpha = if (isDark) 0.24f else 0.14f),
            )
            .clip(shape)
            .background(colors.card)
            .background(
                Brush.linearGradient(
                    colors = listOf(
                        accent.copy(alpha = if (isDark) 0.20f else 0.10f),
                        accent.copy(alpha = if (isDark) 0.05f else 0.02f),
                        Color.Transparent,
                    ),
                ),
            )
            .border(
                width = 0.85.dp,
                color = accent.copy(alpha = if (isDark) 0.34f else 0.24f),
                shape = shape,
            )
            .bouncyClickable(enabled = !busy, pressedScale = 0.985f, onClick = onOpen)
            .padding(16.dp),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(13.dp),
            ) {
                AppIconBadge(
                    iconRes = iconRes,
                    accent = accent,
                    size = 50.dp,
                    iconSize = 24.dp,
                    cornerRadius = 15.dp,
                    showLiveDot = running,
                )
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(3.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(7.dp),
                    ) {
                        Text(
                            text = app.name,
                            color = colors.foreground,
                            fontSize = 16.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                    }
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        if (running) {
                            Box(
                                modifier = Modifier
                                    .size(6.dp)
                                    .clip(CircleShape)
                                    .background(colors.statusOnline),
                            )
                        }
                        Text(
                            text = buildString {
                                append(appModeLabel(app))
                                if (app.version.isNotBlank()) append(" · v${app.version}")
                            },
                            color = if (running) colors.statusOnline else colors.mutedForeground,
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.Medium,
                        )
                    }
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(30.dp)
                        .clip(CircleShape)
                        .background(colors.muted.copy(alpha = 0.55f))
                        .bouncyClickable(enabled = !busy, pressedScale = 0.9f, onClick = onMore),
                ) {
                    Text("···", color = colors.mutedForeground, fontSize = 13.sp, fontWeight = FontWeight.Bold)
                }
            }

            if (app.description.isNotBlank()) {
                Text(
                    text = app.description,
                    color = colors.mutedForeground,
                    fontSize = 12.5.sp,
                    lineHeight = 18.sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(
                    text = if (app.hasManagedRuntime) "托管服务 · 手机内全屏直开" else "工作台应用 · 点击进入",
                    color = colors.extraMuted,
                    fontSize = 11.5.sp,
                )
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(accent)
                        .bouncyClickable(enabled = !busy, pressedScale = 0.94f, onClick = onOpen)
                        .padding(horizontal = 14.dp, vertical = 6.dp),
                ) {
                    Text(
                        text = if (busy) "处理中…" else "打开",
                        color = Color.White,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_arrow_up_right),
                        contentDescription = null,
                        tint = Color.White,
                        modifier = Modifier.size(13.dp),
                    )
                }
            }
        }
    }
}

// ── Tab 0: Symmetrical 2-Column Bento App Card ─────────────────────────────────────

@Composable
private fun WorkbenchAppBentoCard(
    app: MobileWorkbenchApp,
    busy: Boolean,
    modifier: Modifier = Modifier,
    onOpen: () -> Unit,
    onMore: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val isDark = colors.background.luminance() < 0.5f
    val accent = resolveAppAccent(app.id, app.accentColorHex, app.category)
    val iconRes = resolveAppIconRes(app.id, app.iconName, app.category)
    val running = app.enabled && app.runtimeState == "running"
    val shape = RoundedCornerShape(20.dp)

    Column(
        verticalArrangement = Arrangement.SpaceBetween,
        modifier = modifier
            .height(156.dp)
            .shadow(
                elevation = if (isDark) 3.dp else 2.dp,
                shape = shape,
                ambientColor = Color.Black.copy(alpha = if (isDark) 0.22f else 0.06f),
                spotColor = Color.Black.copy(alpha = if (isDark) 0.22f else 0.06f),
            )
            .clip(shape)
            .background(colors.card)
            .background(
                Brush.verticalGradient(
                    colors = listOf(
                        accent.copy(alpha = if (isDark) 0.14f else 0.07f),
                        Color.Transparent,
                    ),
                ),
            )
            .border(
                width = 0.75.dp,
                color = if (app.enabled) {
                    accent.copy(alpha = if (isDark) 0.22f else 0.16f)
                } else {
                    colors.border.copy(alpha = 0.6f)
                },
                shape = shape,
            )
            .bouncyClickable(enabled = !busy, pressedScale = 0.965f, onClick = onOpen)
            .padding(14.dp),
    ) {
        // Top row: Glowing App Icon + subtle overflow trigger
        Row(
            verticalAlignment = Alignment.Top,
            horizontalArrangement = Arrangement.SpaceBetween,
            modifier = Modifier.fillMaxWidth(),
        ) {
            AppIconBadge(
                iconRes = iconRes,
                accent = if (app.enabled) accent else colors.mutedForeground,
                size = 42.dp,
                iconSize = 20.dp,
                cornerRadius = 13.dp,
                showLiveDot = running,
            )
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .size(28.dp)
                    .clip(CircleShape)
                    .background(colors.muted.copy(alpha = 0.52f))
                    .bouncyClickable(enabled = !busy, pressedScale = 0.88f, onClick = onMore),
            ) {
                Text("···", color = colors.mutedForeground, fontSize = 12.sp, fontWeight = FontWeight.Bold)
            }
        }

        // Middle: Title + Description
        Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(
                text = app.displayTitle,
                color = if (app.enabled) colors.foreground else colors.mutedForeground,
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = app.description.ifBlank { app.summary.ifBlank { app.id } },
                color = colors.mutedForeground,
                fontSize = 11.5.sp,
                lineHeight = 15.5.sp,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }

        // Bottom row: Status cue + Launch arrow badge
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp),
            ) {
                if (running) {
                    Box(
                        modifier = Modifier
                            .size(6.dp)
                            .clip(CircleShape)
                            .background(colors.statusOnline),
                    )
                }
                Text(
                    text = appModeLabel(app),
                    color = when {
                        !app.enabled -> colors.extraMuted
                        running -> colors.statusOnline
                        else -> colors.mutedForeground
                    },
                    fontSize = 11.sp,
                    fontWeight = if (running) FontWeight.SemiBold else FontWeight.Medium,
                    maxLines = 1,
                )
            }
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .size(24.dp)
                    .clip(CircleShape)
                    .background(accent.copy(alpha = if (isDark) 0.18f else 0.12f)),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_arrow_up_right),
                    contentDescription = "打开",
                    tint = if (isDark) accent.brighten(0.2f) else accent,
                    modifier = Modifier.size(13.dp),
                )
            }
        }
    }
}

// ── Tab 0: Docked 2x2 Capability Bento Tile ────────────────────────────────────────

@Composable
private fun CapabilityBentoTile(
    @DrawableRes iconRes: Int,
    title: String,
    subtitle: String,
    accent: Color,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val shape = RoundedCornerShape(16.dp)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = modifier
            .clip(shape)
            .background(colors.card)
            .border(0.75.dp, colors.border.copy(alpha = 0.62f), shape)
            .bouncyClickable(pressedScale = 0.96f, onClick = onClick)
            .padding(horizontal = 12.dp, vertical = 12.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(36.dp)
                .clip(RoundedCornerShape(11.dp))
                .background(accent.copy(alpha = 0.14f)),
        ) {
            Icon(
                painter = painterResource(iconRes),
                contentDescription = title,
                tint = accent,
                modifier = Modifier.size(18.dp),
            )
        }
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(1.dp),
        ) {
            Text(
                text = title,
                color = colors.foreground,
                fontSize = 13.5.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = subtitle,
                color = colors.mutedForeground,
                fontSize = 11.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

// ── Tab 1: Pinned Bookmark Tile & Virtualized Bookmark Card ────────────────────────

@Composable
private fun PinnedBookmarkTile(
    item: MobileLaunchpadItem,
    onOpen: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val accent = parseHexColorOrNull(item.accentColorHex)
        ?: CuratedAppPalette[abs(item.title.hashCode()) % CuratedAppPalette.size]
    val shape = RoundedCornerShape(16.dp)

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier
            .clip(shape)
            .background(colors.card)
            .border(0.75.dp, accent.copy(alpha = 0.24f), shape)
            .bouncyClickable(pressedScale = 0.95f, onClick = onOpen)
            .padding(start = 10.dp, top = 10.dp, end = 14.dp, bottom = 10.dp),
    ) {
        BookmarkIconSquircle(item = item, accent = accent, size = 34.dp)
        Column(verticalArrangement = Arrangement.spacedBy(1.dp)) {
            Text(
                text = item.title,
                color = colors.foreground,
                fontSize = 13.5.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = compactUrlDisplay(item.subtitle.ifBlank { item.target }),
                color = colors.mutedForeground,
                fontSize = 11.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.width(108.dp),
            )
        }
    }
}

@Composable
private fun BookmarkIconSquircle(
    item: MobileLaunchpadItem,
    accent: Color,
    size: Dp = 38.dp,
) {
    val shape = RoundedCornerShape(11.dp)
    val initial = item.title.trim().firstOrNull()?.uppercaseChar()?.toString().orEmpty().ifBlank { "W" }
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(size)
            .clip(shape)
            .background(
                Brush.linearGradient(
                    colors = listOf(
                        accent.copy(alpha = 0.20f),
                        accent.copy(alpha = 0.10f),
                    ),
                ),
            )
            .border(0.6.dp, accent.copy(alpha = 0.28f), shape),
    ) {
        if (item.kind == "agent") {
            Icon(
                painter = painterResource(R.drawable.ic_lucide_sparkles),
                contentDescription = null,
                tint = accent,
                modifier = Modifier.size(17.dp),
            )
        } else if (item.iconValue.isNotBlank()) {
            Icon(
                painter = painterResource(resolveAppIconRes(item.id, item.iconValue)),
                contentDescription = null,
                tint = accent,
                modifier = Modifier.size(17.dp),
            )
        } else {
            Text(
                text = initial,
                color = accent,
                fontSize = 14.sp,
                fontWeight = FontWeight.Bold,
            )
        }
    }
}

@Composable
private fun LaunchpadBookmarkCard(
    item: MobileLaunchpadItem,
    networkMode: String,
    onOpen: () -> Unit,
    onMore: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val effectiveUrl = if (networkMode == "lan" && item.lanUrl.isNotBlank()) item.lanUrl else item.target.ifBlank { item.lanUrl }
    val accent = parseHexColorOrNull(item.accentColorHex)
        ?: CuratedAppPalette[abs((item.title + item.id).hashCode()) % CuratedAppPalette.size]
    val shape = RoundedCornerShape(16.dp)

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(shape)
            .background(colors.card)
            .border(0.75.dp, colors.border.copy(alpha = 0.58f), shape)
            .bouncyClickable(pressedScale = 0.985f, onClick = onOpen)
            .padding(horizontal = 13.dp, vertical = 11.dp),
    ) {
        BookmarkIconSquircle(item = item, accent = accent, size = 38.dp)
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(
                    text = item.title,
                    color = colors.foreground,
                    fontSize = 14.5.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
                if (item.kind == "local") {
                    Text(
                        text = "桌面端",
                        color = colors.mutedForeground,
                        fontSize = 10.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .background(colors.muted)
                            .padding(horizontal = 6.dp, vertical = 1.dp),
                    )
                }
            }
            Text(
                text = item.subtitle.ifBlank { compactUrlDisplay(effectiveUrl) },
                color = colors.mutedForeground,
                fontSize = 12.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(32.dp)
                .clip(CircleShape)
                .bouncyClickable(pressedScale = 0.9f, onClick = onMore),
        ) {
            Text("···", color = colors.mutedForeground, fontSize = 13.sp, fontWeight = FontWeight.Bold)
        }
    }
}

// ── Tab 2: Curated App Store Showcase Card ─────────────────────────────────────────

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AppStoreShowcaseCard(
    item: MobileAppStoreItem,
    busy: Boolean,
    canOpen: Boolean,
    onOpen: () -> Unit,
    onInstall: () -> Unit,
    onUninstall: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val isDark = colors.background.luminance() < 0.5f
    val accent = resolveAppAccent(item.id, category = item.category)
    val iconRes = resolveAppIconRes(item.id, category = item.category)
    val shape = RoundedCornerShape(20.dp)

    Column(
        verticalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(shape)
            .background(colors.card)
            .background(
                Brush.linearGradient(
                    colors = listOf(
                        accent.copy(alpha = if (isDark) 0.12f else 0.06f),
                        Color.Transparent,
                    ),
                ),
            )
            .border(0.75.dp, colors.border.copy(alpha = 0.65f), shape)
            .padding(15.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            AppIconBadge(
                iconRes = iconRes,
                accent = accent,
                size = 46.dp,
                iconSize = 22.dp,
                cornerRadius = 14.dp,
                showLiveDot = item.installed,
            )
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = item.name,
                    color = colors.foreground,
                    fontSize = 15.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = listOfNotNull(
                        categoryDisplayName(item.category),
                        item.version.takeIf { it.isNotBlank() }?.let { "v$it" },
                    ).joinToString(" · "),
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            if (item.installed) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    if (canOpen) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(accent.copy(alpha = 0.15f))
                                .bouncyClickable(enabled = !busy, pressedScale = 0.94f, onClick = onOpen)
                                .padding(horizontal = 13.dp, vertical = 6.dp),
                        ) {
                            Text(
                                text = "打开",
                                color = if (isDark) accent.brighten(0.22f) else accent,
                                fontSize = 12.5.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                    }
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(30.dp)
                            .clip(CircleShape)
                            .background(colors.destructive.copy(alpha = 0.10f))
                            .bouncyClickable(enabled = !busy, pressedScale = 0.90f, onClick = onUninstall),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_trash_2),
                            contentDescription = "卸载",
                            tint = colors.destructive,
                            modifier = Modifier.size(14.dp),
                        )
                    }
                }
            } else {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.brand)
                        .bouncyClickable(enabled = !busy, pressedScale = 0.94f, onClick = onInstall)
                        .padding(horizontal = 14.dp, vertical = 6.dp),
                ) {
                    if (busy) {
                        CircularProgressIndicator(
                            color = colors.onBrand,
                            strokeWidth = 1.6.dp,
                            modifier = Modifier.size(12.dp),
                        )
                    }
                    Text(
                        text = if (busy) "安装中" else "获取",
                        color = colors.onBrand,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }
        }
        if (item.description.isNotBlank()) {
            Text(
                text = item.description,
                color = colors.mutedForeground,
                fontSize = 12.5.sp,
                lineHeight = 18.sp,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (item.tags.isNotEmpty()) {
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalArrangement = Arrangement.spacedBy(5.dp),
            ) {
                item.tags.take(4).forEach { tag ->
                    Text(
                        text = "#$tag",
                        color = colors.mutedForeground,
                        fontSize = 11.sp,
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(colors.muted.copy(alpha = 0.65f))
                            .padding(horizontal = 8.dp, vertical = 2.5.dp),
                    )
                }
            }
        }
    }
}

// ── Add Bookmark Sheet & Shared MobileFormField ────────────────────────────────────

@Composable
private fun AddLaunchpadBookmarkSheet(
    groups: List<MobileLaunchpadGroup>,
    onDismiss: () -> Unit,
    onSave: (groupId: String, title: String, subtitle: String, target: String, lanUrl: String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var title by remember { mutableStateOf("") }
    var target by remember { mutableStateOf("") }
    var lanUrl by remember { mutableStateOf("") }
    var subtitle by remember { mutableStateOf("") }
    var groupId by remember { mutableStateOf(groups.firstOrNull()?.id ?: "grp_web") }

    WorkbenchBottomSheetDialog(
        onDismiss = onDismiss,
        title = "添加常用网址",
        subtitle = "支持同时配置外网和局域网直连地址",
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            if (groups.isNotEmpty()) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState()),
                ) {
                    groups.forEach { g ->
                        AnimatedFilterChip(
                            label = g.name,
                            selected = groupId == g.id,
                        ) { groupId = g.id }
                    }
                }
            }
            MobileFormField(value = title, onValueChange = { title = it }, placeholder = "名称（必填，如 Grafana / 内部看板）")
            MobileFormField(value = target, onValueChange = { target = it }, placeholder = "访问地址（如 https://example.com）")
            MobileFormField(value = lanUrl, onValueChange = { lanUrl = it }, placeholder = "内网地址（可选，如 http://192.168.1.10:8080）")
            MobileFormField(value = subtitle, onValueChange = { subtitle = it }, placeholder = "简介说明（可选）")
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 4.dp),
            ) {
                Box(modifier = Modifier.weight(1f)) {
                    TextButton(label = "取消", onClick = onDismiss)
                }
                TonalPillButton(
                    label = "保存添加",
                    enabled = title.isNotBlank() && (target.isNotBlank() || lanUrl.isNotBlank()),
                    container = colors.brand,
                    content = colors.onBrand,
                    modifier = Modifier.weight(1f),
                    onClick = { onSave(groupId, title, subtitle, target, lanUrl) },
                )
            }
        }
    }
}

@Composable
internal fun MobileFormField(
    value: String,
    onValueChange: (String) -> Unit,
    placeholder: String,
    singleLine: Boolean = true,
    monospace: Boolean = false,
    minHeightDp: Int = 42,
) {
    val colors = LocalWorkbenchColors.current
    Box(
        contentAlignment = if (singleLine) Alignment.CenterStart else Alignment.TopStart,
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = minHeightDp.dp)
            .clip(RoundedCornerShape(12.dp))
            .background(colors.muted.copy(alpha = 0.72f))
            .border(0.75.dp, colors.border.copy(alpha = 0.55f), RoundedCornerShape(12.dp))
            .padding(horizontal = 12.dp, vertical = 10.dp),
    ) {
        if (value.isEmpty()) {
            Text(
                text = placeholder,
                color = colors.mutedForeground.copy(alpha = 0.8f),
                fontSize = 13.5.sp,
                fontFamily = if (monospace) FontFamily.Monospace else FontFamily.Default,
            )
        }
        BasicTextField(
            value = value,
            onValueChange = onValueChange,
            singleLine = singleLine,
            textStyle = TextStyle(
                color = colors.foreground,
                fontSize = 14.sp,
                fontFamily = if (monospace) FontFamily.Monospace else FontFamily.Default,
                lineHeight = 20.sp,
            ),
            cursorBrush = SolidColor(colors.brandBright),
            modifier = Modifier.fillMaxWidth(),
        )
    }
}
