package ai.astmora.workbench

import android.net.Uri
import android.widget.Toast
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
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
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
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
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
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
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.put

private val mcpJson = Json {
    ignoreUnknownKeys = true
    isLenient = true
}

private fun JsonObject.mStr(key: String, fallback: String = ""): String =
    (this[key] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty().ifBlank { fallback }

private fun JsonObject.mBool(key: String, fallback: Boolean = false): Boolean =
    (this[key] as? JsonPrimitive)?.booleanOrNull ?: fallback

private fun JsonObject.mStrList(key: String): List<String> =
    (this[key] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull?.trim()?.takeIf(String::isNotEmpty) }.orEmpty()

private fun mParseObj(raw: String): JsonObject =
    runCatching { mcpJson.parseToJsonElement(raw) as? JsonObject }.getOrNull() ?: JsonObject(emptyMap())

private fun mErr(raw: String, fallback: String): String {
    val o = mParseObj(raw)
    return o.mStr("error").ifBlank { o.mStr("detail") }.ifBlank { fallback }
}

internal data class MobileMcpServer(
    val id: String,
    val transport: String,
    val description: String,
    val url: String,
    val command: String,
    val args: List<String>,
    val pluginId: String,
    val enabled: Boolean,
)

internal data class MobileMcpProbeOutcome(
    val ok: Boolean,
    val tools: List<String> = emptyList(),
    val error: String = "",
)

private object McpServersApi {
    suspend fun list(): Result<List<MobileMcpServer>> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = WorkbenchApi.request("/api/capabilities/mcp")
            if (status !in 200..299) error(mErr(raw, "读取 MCP 服务列表失败 (HTTP $status)"))
            val arr = (mParseObj(raw)["mcp_servers"] as? JsonArray).orEmpty()
            arr.mapNotNull { el ->
                val o = el as? JsonObject ?: return@mapNotNull null
                val id = o.mStr("id")
                if (id.isBlank()) return@mapNotNull null
                MobileMcpServer(
                    id = id,
                    transport = o.mStr("transport", "http"),
                    description = o.mStr("description"),
                    url = o.mStr("url"),
                    command = o.mStr("command"),
                    args = o.mStrList("args"),
                    pluginId = o.mStr("plugin_id"),
                    enabled = o.mBool("enabled", true),
                )
            }
        }
    }

    suspend fun upsert(
        id: String,
        transport: String,
        url: String,
        command: String,
        args: List<String>,
        description: String,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val body = buildJsonObject {
                put("id", id.trim())
                put("transport", transport)
                if (url.isNotBlank()) put("url", url.trim())
                if (command.isNotBlank()) put("command", command.trim())
                if (args.isNotEmpty()) {
                    put("args", buildJsonArray { args.forEach { add(JsonPrimitive(it)) } })
                }
                if (description.isNotBlank()) put("description", description.trim())
                put("enabled", true)
            }
            val (status, raw) = WorkbenchApi.request("/api/capabilities/mcp", "POST", body)
            if (status !in 200..299) error(mErr(raw, "保存 MCP 服务失败"))
        }
    }

    suspend fun toggle(id: String, enabled: Boolean): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = WorkbenchApi.request(
                "/api/capabilities/mcp/${Uri.encode(id)}",
                "PATCH",
                buildJsonObject { put("enabled", enabled) },
            )
            if (status !in 200..299) error(mErr(raw, "切换 MCP 状态失败"))
        }
    }

    suspend fun delete(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = WorkbenchApi.request("/api/capabilities/mcp/${Uri.encode(id)}", "DELETE")
            if (status !in 200..299) error(mErr(raw, "删除 MCP 服务失败"))
        }
    }

    suspend fun probe(id: String): Result<MobileMcpProbeOutcome> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = WorkbenchApi.request(
                "/api/capabilities/mcp/${Uri.encode(id)}/probe",
                "POST",
                buildJsonObject {},
            )
            if (status !in 200..299) {
                return@runCatching MobileMcpProbeOutcome(ok = false, error = mErr(raw, "连通测试失败"))
            }
            val root = mParseObj(raw)
            val probeObj = root["probe"] as? JsonObject ?: root
            val tools = (probeObj["tools"] as? JsonArray).orEmpty().mapNotNull { el ->
                (el as? JsonObject)?.mStr("name")?.takeIf { it.isNotBlank() }
                    ?: (el as? JsonPrimitive)?.contentOrNull?.takeIf { it.isNotBlank() }
            }
            MobileMcpProbeOutcome(ok = true, tools = tools)
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
internal fun McpServersOverlayScreen(
    onBack: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()

    var servers by remember { mutableStateOf<List<MobileMcpServer>>(emptyList()) }
    var loading by remember { mutableStateOf(true) }
    var refreshing by remember { mutableStateOf(false) }
    var busyId by remember { mutableStateOf("") }
    var probeById by remember { mutableStateOf<Map<String, MobileMcpProbeOutcome>>(emptyMap()) }
    var expandedToolsId by remember { mutableStateOf("") }
    var notice by remember { mutableStateOf("") }
    var error by remember { mutableStateOf("") }
    var addSheetOpen by remember { mutableStateOf(false) }

    suspend fun reload(isRefresh: Boolean = false) {
        if (isRefresh) refreshing = true else loading = true
        error = ""
        McpServersApi.list().fold(
            onSuccess = { servers = it },
            onFailure = { error = it.message ?: "读取失败" },
        )
        loading = false
        refreshing = false
    }

    LaunchedEffect(Unit) { reload() }

    LaunchedEffect(notice) {
        if (notice.isNotBlank()) {
            delay(2600)
            notice = ""
        }
    }

    val standalone = remember(servers) { servers.filter { it.pluginId.isBlank() } }
    val managed = remember(servers) { servers.filter { it.pluginId.isNotBlank() } }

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
            title = "MCP 服务管理",
            subtitle = "独立 ${standalone.size} 项 · 应用托管 ${managed.size} 项",
            actions = {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    modifier = Modifier
                        .height(34.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.brand)
                        .bouncyClickable(pressedScale = 0.94f) {
                            haptics.tick()
                            addSheetOpen = true
                        }
                        .padding(horizontal = 12.dp),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_plus),
                        contentDescription = "新增 MCP",
                        tint = colors.onBrand,
                        modifier = Modifier.size(14.dp),
                    )
                    Text("新增", color = colors.onBrand, fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold)
                }
            },
        )

        AnimatedVisibility(visible = notice.isNotBlank()) {
            Text(
                text = notice,
                color = colors.brandBright,
                fontSize = 12.sp,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 6.dp)
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.brand.copy(alpha = 0.12f))
                    .padding(horizontal = 12.dp, vertical = 7.dp),
            )
        }

        PullToRefreshBox(
            isRefreshing = refreshing,
            onRefresh = { scope.launch { reload(isRefresh = true) } },
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
        ) {
            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(start = 14.dp, top = 8.dp, end = 14.dp, bottom = 28.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                if (loading) {
                    item { ShimmerSkeletonRows(count = 4, chatMode = false) }
                } else if (error.isNotBlank()) {
                    item { EmptyText(error, colors.destructive) }
                } else if (servers.isEmpty()) {
                    item { EmptyText("当前暂无 MCP 服务，点右上角「+ 新增」手动添加或粘贴 mcpServers JSON。", colors.mutedForeground) }
                } else {
                    if (standalone.isNotEmpty()) {
                        item { WorkbenchSectionHeader("独立 MCP 服务", standalone.size) }
                        items(standalone, key = { "st-${it.id}" }) { srv ->
                            McpServerCard(
                                srv = srv,
                                busy = busyId == srv.id,
                                probe = probeById[srv.id],
                                toolsExpanded = expandedToolsId == srv.id,
                                onToggleExpandTools = {
                                    expandedToolsId = if (expandedToolsId == srv.id) "" else srv.id
                                },
                                onToggleEnabled = { next ->
                                    busyId = srv.id
                                    scope.launch {
                                        McpServersApi.toggle(srv.id, next).onSuccess { reload(isRefresh = true) }
                                        busyId = ""
                                    }
                                },
                                onProbe = {
                                    busyId = srv.id
                                    scope.launch {
                                        McpServersApi.probe(srv.id).onSuccess { res ->
                                            probeById = probeById + (srv.id to res)
                                            if (res.ok) expandedToolsId = srv.id
                                        }
                                        busyId = ""
                                    }
                                },
                                onDelete = {
                                    busyId = srv.id
                                    scope.launch {
                                        McpServersApi.delete(srv.id).fold(
                                            onSuccess = {
                                                notice = "已删除 MCP「${srv.id}」"
                                                reload(isRefresh = true)
                                            },
                                            onFailure = { error = it.message ?: "删除失败" },
                                        )
                                        busyId = ""
                                    }
                                },
                            )
                        }
                    }
                    if (managed.isNotEmpty()) {
                        item {
                            WorkbenchSectionHeader(
                                title = "应用 / 插件托管 MCP",
                                count = managed.size,
                                modifier = Modifier.padding(top = if (standalone.isNotEmpty()) 6.dp else 0.dp),
                            )
                        }
                        items(managed, key = { "mg-${it.id}" }) { srv ->
                            McpServerCard(
                                srv = srv,
                                busy = busyId == srv.id,
                                probe = probeById[srv.id],
                                toolsExpanded = expandedToolsId == srv.id,
                                onToggleExpandTools = {
                                    expandedToolsId = if (expandedToolsId == srv.id) "" else srv.id
                                },
                                onToggleEnabled = null,
                                onProbe = {
                                    busyId = srv.id
                                    scope.launch {
                                        McpServersApi.probe(srv.id).onSuccess { res ->
                                            probeById = probeById + (srv.id to res)
                                            if (res.ok) expandedToolsId = srv.id
                                        }
                                        busyId = ""
                                    }
                                },
                                onDelete = null,
                            )
                        }
                    }
                }
            }
        }
    }

    if (addSheetOpen) {
        AddMcpServerSheet(
            onDismiss = { addSheetOpen = false },
            onSaveSingle = { id, transport, url, command, args, desc ->
                scope.launch {
                    McpServersApi.upsert(id, transport, url, command, args, desc).fold(
                        onSuccess = {
                            addSheetOpen = false
                            notice = "已添加 MCP「$id」"
                            reload(isRefresh = true)
                        },
                        onFailure = { Toast.makeText(context, it.message ?: "保存失败", Toast.LENGTH_SHORT).show() },
                    )
                }
            },
            onImportJson = { rawJson ->
                scope.launch {
                    val parsed = runCatching {
                        val root = mParseObj(rawJson)
                        val mapObj = (root["mcpServers"] as? JsonObject) ?: root
                        val entries = mutableListOf<Pair<String, JsonObject>>()
                        mapObj.forEach { (k, v) ->
                            val o = v as? JsonObject ?: return@forEach
                            entries += k to o
                        }
                        entries
                    }.getOrNull()
                    if (parsed.isNullOrEmpty()) {
                        Toast.makeText(context, "未识别到有效的 mcpServers JSON", Toast.LENGTH_SHORT).show()
                        return@launch
                    }
                    var okCount = 0
                    for ((id, cfg) in parsed) {
                        val url = cfg.mStr("url")
                        val cmd = cfg.mStr("command")
                        val args = cfg.mStrList("args")
                        val transport = cfg.mStr("transport").ifBlank { if (url.isNotBlank()) "http" else "stdio" }
                        val desc = cfg.mStr("description")
                        McpServersApi.upsert(id, transport, url, cmd, args, desc).onSuccess { okCount += 1 }
                    }
                    addSheetOpen = false
                    notice = "已导入 $okCount / ${parsed.size} 个 MCP 服务"
                    reload(isRefresh = true)
                }
            },
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun McpServerCard(
    srv: MobileMcpServer,
    busy: Boolean,
    probe: MobileMcpProbeOutcome?,
    toolsExpanded: Boolean,
    onToggleExpandTools: () -> Unit,
    onToggleEnabled: ((Boolean) -> Unit)?,
    onProbe: () -> Unit,
    onDelete: (() -> Unit)?,
) {
    val colors = LocalWorkbenchColors.current
    CardShell {
        Column(
            verticalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(14.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(modifier = Modifier.weight(1f)) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            text = srv.id,
                            color = colors.foreground,
                            fontSize = 14.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                        Text(
                            text = srv.transport.uppercase(),
                            color = colors.brandBright,
                            fontSize = 10.sp,
                            fontFamily = FontFamily.Monospace,
                            fontWeight = FontWeight.SemiBold,
                            modifier = Modifier
                                .clip(RoundedCornerShape(6.dp))
                                .background(colors.brand.copy(alpha = 0.13f))
                                .padding(horizontal = 6.dp, vertical = 1.5.dp),
                        )
                    }
                    val targetLine = srv.url.ifBlank {
                        listOf(srv.command).plus(srv.args).filter { it.isNotBlank() }.joinToString(" ")
                    }
                    if (targetLine.isNotBlank()) {
                        Text(
                            text = targetLine,
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                            fontFamily = FontFamily.Monospace,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                if (onToggleEnabled != null) {
                    WorkbenchSwitch(
                        checked = srv.enabled,
                        enabled = !busy,
                        onCheckedChange = onToggleEnabled,
                    )
                }
            }
            if (srv.description.isNotBlank()) {
                Text(
                    text = srv.description,
                    color = colors.mutedForeground,
                    fontSize = 12.5.sp,
                    lineHeight = 18.sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            if (probe != null) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(
                            if (probe.ok) colors.statusOnline.copy(alpha = 0.10f)
                            else colors.destructive.copy(alpha = 0.10f),
                        )
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            text = if (probe.ok) "连通正常 · 发现 ${probe.tools.size} 个工具" else "连通失败：${probe.error}",
                            color = if (probe.ok) colors.statusOnline else colors.destructive,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier.weight(1f),
                        )
                        if (probe.ok && probe.tools.isNotEmpty()) {
                            Text(
                                text = if (toolsExpanded) "收起" else "展开工具",
                                color = colors.brandBright,
                                fontSize = 11.5.sp,
                                fontWeight = FontWeight.Medium,
                                modifier = Modifier.bouncyClickable(onClick = onToggleExpandTools),
                            )
                        }
                    }
                    if (probe.ok && toolsExpanded && probe.tools.isNotEmpty()) {
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            probe.tools.forEach { t ->
                                Text(
                                    text = t,
                                    color = colors.foreground,
                                    fontSize = 11.sp,
                                    fontFamily = FontFamily.Monospace,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(6.dp))
                                        .background(colors.card)
                                        .padding(horizontal = 7.dp, vertical = 2.dp),
                                )
                            }
                        }
                    }
                }
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                TonalPillButton(
                    label = if (busy) "测试中…" else "测试连通",
                    enabled = !busy,
                    onClick = onProbe,
                )
                Spacer(modifier = Modifier.weight(1f))
                if (onDelete != null) {
                    TextButton(
                        label = "删除",
                        color = colors.destructive,
                        enabled = !busy,
                        onClick = onDelete,
                    )
                } else if (srv.pluginId.isNotBlank()) {
                    Text(
                        text = "由 ${srv.pluginId} 托管",
                        color = colors.extraMuted,
                        fontSize = 11.5.sp,
                    )
                }
            }
        }
    }
}

@Composable
private fun AddMcpServerSheet(
    onDismiss: () -> Unit,
    onSaveSingle: (id: String, transport: String, url: String, command: String, args: List<String>, desc: String) -> Unit,
    onImportJson: (String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var mode by remember { mutableStateOf(0) } // 0=表单, 1=JSON 导入
    var id by remember { mutableStateOf("") }
    var transport by remember { mutableStateOf("http") }
    var url by remember { mutableStateOf("") }
    var command by remember { mutableStateOf("") }
    var argsLine by remember { mutableStateOf("") }
    var desc by remember { mutableStateOf("") }
    var jsonText by remember { mutableStateOf("") }

    WorkbenchBottomSheetDialog(
        onDismiss = onDismiss,
        title = "新增 MCP 服务",
        subtitle = "支持手动配置或直接粘贴标准 mcpServers JSON",
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                AnimatedFilterChip("表单配置", selected = mode == 0) { mode = 0 }
                AnimatedFilterChip("JSON 批量导入", selected = mode == 1) { mode = 1 }
            }
            if (mode == 0) {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    AnimatedFilterChip("HTTP / SSE", selected = transport == "http") { transport = "http" }
                    AnimatedFilterChip("STDIO 命令", selected = transport == "stdio") { transport = "stdio" }
                }
                MobileFormField(value = id, onValueChange = { id = it }, placeholder = "服务 ID（如 context7 / github）", monospace = true)
                if (transport == "http") {
                    MobileFormField(value = url, onValueChange = { url = it }, placeholder = "服务 URL（如 http://127.0.0.1:8080/mcp）", monospace = true)
                } else {
                    MobileFormField(value = command, onValueChange = { command = it }, placeholder = "启动命令（如 npx / uvx）", monospace = true)
                    MobileFormField(value = argsLine, onValueChange = { argsLine = it }, placeholder = "参数（空格分隔）", monospace = true)
                }
                MobileFormField(value = desc, onValueChange = { desc = it }, placeholder = "服务说明（可选）")
            } else {
                MobileFormField(
                    value = jsonText,
                    onValueChange = { jsonText = it },
                    placeholder = """{"mcpServers": {"demo": {"url": "http://..."}}}""",
                    singleLine = false,
                    monospace = true,
                    minHeightDp = 120,
                )
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 4.dp),
            ) {
                Box(modifier = Modifier.weight(1f)) { TextButton(label = "取消", onClick = onDismiss) }
                TonalPillButton(
                    label = if (mode == 0) "保存服务" else "导入 JSON",
                    enabled = if (mode == 0) {
                        id.isNotBlank() && (if (transport == "http") url.isNotBlank() else command.isNotBlank())
                    } else {
                        jsonText.isNotBlank()
                    },
                    container = colors.brand,
                    content = colors.onBrand,
                    modifier = Modifier.weight(1f),
                    onClick = {
                        if (mode == 0) {
                            val args = argsLine.trim().split(Regex("\\s+")).filter { it.isNotBlank() }
                            onSaveSingle(id, transport, url, command, args, desc)
                        } else {
                            onImportJson(jsonText)
                        }
                    },
                )
            }
        }
    }
}
