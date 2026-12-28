package ai.astmora.workbench

import android.net.Uri
import android.widget.Toast
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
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
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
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
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.json.put

private val trigJson = Json {
    ignoreUnknownKeys = true
    isLenient = true
}

private fun JsonObject.tStr(key: String, fallback: String = ""): String =
    (this[key] as? JsonPrimitive)?.contentOrNull?.trim().orEmpty().ifBlank { fallback }

private fun JsonObject.tBool(key: String, fallback: Boolean = false): Boolean =
    (this[key] as? JsonPrimitive)?.booleanOrNull ?: fallback

private fun JsonObject.tLong(key: String, fallback: Long = 0L): Long =
    (this[key] as? JsonPrimitive)?.longOrNull ?: fallback

private fun tParseObj(raw: String): JsonObject =
    runCatching { trigJson.parseToJsonElement(raw) as? JsonObject }.getOrNull() ?: JsonObject(emptyMap())

private fun tErr(raw: String, fallback: String): String {
    val o = tParseObj(raw)
    return o.tStr("error").ifBlank { o.tStr("detail") }.ifBlank { fallback }
}

internal data class MobileTriggerItem(
    val id: String,
    val name: String,
    val description: String,
    val enabled: Boolean,
    val sourceKind: String,
    val cron: String,
    val intervalSecs: Long,
    val webhookPath: String,
    val actionKind: String,
    val targetAgentId: String,
    val messageTemplate: String,
    val nextFireAt: String,
    val lastFiredAt: String,
    val lastStatus: String,
    val lastError: String,
    val fireCount: Long,
)

internal data class MobileAgentScheduleItem(
    val id: String,
    val agentId: String,
    val kind: String,
    val cron: String,
    val content: String,
    val nextFireAt: String,
    val lastFiredAt: String,
    val fireCount: Long,
    val status: String,
)

internal data class MobileSystemBuiltinTrigger(
    val id: String,
    val name: String,
    val description: String,
    val scheduleText: String,
    val enabled: Boolean,
    val lastStatus: String,
)

internal data class MobileTriggerRunItem(
    val id: String,
    val triggerName: String,
    val firedBy: String,
    val status: String,
    val summary: String,
    val error: String,
    val durationMs: Long,
    val startedAt: String,
)

internal data class MobileTriggersSnapshot(
    val triggers: List<MobileTriggerItem> = emptyList(),
    val agentSchedules: List<MobileAgentScheduleItem> = emptyList(),
    val systemBuiltins: List<MobileSystemBuiltinTrigger> = emptyList(),
)

private object TriggersApi {
    suspend fun fetchAll(): Result<MobileTriggersSnapshot> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = WorkbenchApi.request("/api/triggers")
            if (status !in 200..299) error(tErr(raw, "读取触发器失败 (HTTP $status)"))
            val root = tParseObj(raw)
            val triggers = (root["triggers"] as? JsonArray).orEmpty().mapNotNull { el ->
                val o = el as? JsonObject ?: return@mapNotNull null
                val id = o.tStr("id")
                if (id.isBlank()) return@mapNotNull null
                val sc = o["source_config"] as? JsonObject ?: JsonObject(emptyMap())
                val ac = o["action_config"] as? JsonObject ?: JsonObject(emptyMap())
                MobileTriggerItem(
                    id = id,
                    name = o.tStr("name", id),
                    description = o.tStr("description"),
                    enabled = o.tBool("enabled", true),
                    sourceKind = o.tStr("source_kind", "schedule"),
                    cron = sc.tStr("cron"),
                    intervalSecs = sc.tLong("interval_secs"),
                    webhookPath = o.tStr("webhook_path"),
                    actionKind = o.tStr("action_kind", "agent_message"),
                    targetAgentId = ac.tStr("agent_id"),
                    messageTemplate = ac.tStr("message_template"),
                    nextFireAt = o.tStr("next_fire_at"),
                    lastFiredAt = o.tStr("last_fired_at"),
                    lastStatus = o.tStr("last_status"),
                    lastError = o.tStr("last_error"),
                    fireCount = o.tLong("fire_count"),
                )
            }
            val schedules = (root["agent_schedules"] as? JsonArray).orEmpty().mapNotNull { el ->
                val o = el as? JsonObject ?: return@mapNotNull null
                val id = o.tStr("id")
                if (id.isBlank()) return@mapNotNull null
                MobileAgentScheduleItem(
                    id = id,
                    agentId = o.tStr("agent_id"),
                    kind = o.tStr("kind", "cron"),
                    cron = o.tStr("cron").ifBlank { o.tStr("run_at") },
                    content = o.tStr("content"),
                    nextFireAt = o.tStr("next_fire_at"),
                    lastFiredAt = o.tStr("last_fired_at"),
                    fireCount = o.tLong("fire_count"),
                    status = o.tStr("status", "active"),
                )
            }
            val builtins = (root["system_builtins"] as? JsonArray).orEmpty().mapNotNull { el ->
                val o = el as? JsonObject ?: return@mapNotNull null
                val id = o.tStr("id")
                if (id.isBlank()) return@mapNotNull null
                MobileSystemBuiltinTrigger(
                    id = id,
                    name = o.tStr("name", id),
                    description = o.tStr("description"),
                    scheduleText = o.tStr("schedule").ifBlank { o.tStr("interval") },
                    enabled = o.tBool("enabled", true),
                    lastStatus = o.tStr("last_status"),
                )
            }
            MobileTriggersSnapshot(triggers, schedules, builtins)
        }
    }

    suspend fun fetchRuns(): Result<List<MobileTriggerRunItem>> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = WorkbenchApi.request("/api/triggers/runs?limit=40")
            if (status !in 200..299) error(tErr(raw, "读取执行记录失败"))
            val arr = (tParseObj(raw)["runs"] as? JsonArray).orEmpty()
            arr.mapNotNull { el ->
                val o = el as? JsonObject ?: return@mapNotNull null
                MobileTriggerRunItem(
                    id = o.tStr("id"),
                    triggerName = o.tStr("trigger_name").ifBlank { o.tStr("trigger_id") },
                    firedBy = o.tStr("fired_by"),
                    status = o.tStr("status"),
                    summary = o.tStr("output_summary").ifBlank { o.tStr("input_summary") },
                    error = o.tStr("error"),
                    durationMs = o.tLong("duration_ms"),
                    startedAt = o.tStr("started_at"),
                )
            }
        }
    }

    suspend fun createTrigger(
        name: String,
        sourceKind: String,
        cronExpr: String,
        agentId: String,
        messageTemplate: String,
    ): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val sourceCfg = if (sourceKind == "external") {
                buildJsonObject { put("auth_mode", "secret") }
            } else {
                buildJsonObject {
                    put("mode", "cron")
                    put("cron", cronExpr.trim())
                }
            }
            val actionCfg = buildJsonObject {
                put("agent_id", agentId.trim().ifBlank { INTELLIGENCE_HUB_AGENT_ID })
                put("message_template", messageTemplate.trim())
                put("session_target", "main")
            }
            val body = buildJsonObject {
                put("name", name.trim())
                put("enabled", true)
                put("source_kind", sourceKind)
                put("source_config", sourceCfg)
                put("action_kind", "agent_message")
                put("action_config", actionCfg)
                put("created_by", "android")
            }
            val (status, raw) = WorkbenchApi.request("/api/triggers", "POST", body)
            if (status !in 200..299) error(tErr(raw, "创建触发器失败"))
        }
    }

    suspend fun toggleTrigger(id: String, enabled: Boolean): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = WorkbenchApi.request(
                "/api/triggers/${Uri.encode(id)}/toggle",
                "POST",
                buildJsonObject { put("enabled", enabled) },
            )
            if (status !in 200..299) error(tErr(raw, "切换状态失败"))
        }
    }

    suspend fun fireTrigger(id: String, isSystem: Boolean = false): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val path = if (isSystem) {
                "/api/triggers/system/${Uri.encode(id)}/fire"
            } else {
                "/api/triggers/${Uri.encode(id)}/fire"
            }
            val (status, raw) = WorkbenchApi.request(path, "POST", buildJsonObject {})
            if (status !in 200..299) error(tErr(raw, "手动触发失败"))
        }
    }

    suspend fun deleteTrigger(id: String): Result<Unit> = withContext(Dispatchers.IO) {
        runCatching {
            val (status, raw) = WorkbenchApi.request("/api/triggers/${Uri.encode(id)}", "DELETE")
            if (status !in 200..299) error(tErr(raw, "删除触发器失败"))
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun TriggersOverlayScreen(
    agents: List<AgentSummary>,
    onBack: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()

    var tab by remember { mutableIntStateOf(0) } // 0=自定义, 1=智能体日程, 2=系统内置, 3=记录
    var snapshot by remember { mutableStateOf(MobileTriggersSnapshot()) }
    var runs by remember { mutableStateOf<List<MobileTriggerRunItem>>(emptyList()) }
    var loading by remember { mutableStateOf(true) }
    var refreshing by remember { mutableStateOf(false) }
    var busyId by remember { mutableStateOf("") }
    var notice by remember { mutableStateOf("") }
    var error by remember { mutableStateOf("") }
    var createOpen by remember { mutableStateOf(false) }

    suspend fun reload(isRefresh: Boolean = false) {
        if (isRefresh) refreshing = true else loading = true
        error = ""
        TriggersApi.fetchAll().fold(
            onSuccess = { snapshot = it },
            onFailure = { error = it.message ?: "读取失败" },
        )
        TriggersApi.fetchRuns().onSuccess { runs = it }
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
            title = "触发器与自动化",
            subtitle = "定时 Cron · Webhook · 智能体日程",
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
                            createOpen = true
                        }
                        .padding(horizontal = 12.dp),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_plus),
                        contentDescription = "新建触发器",
                        tint = colors.onBrand,
                        modifier = Modifier.size(14.dp),
                    )
                    Text("新建", color = colors.onBrand, fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold)
                }
            },
        )

        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = 14.dp, vertical = 8.dp),
        ) {
            AnimatedFilterChip("自定义", snapshot.triggers.size, tab == 0) { tab = 0 }
            AnimatedFilterChip("智能体日程", snapshot.agentSchedules.size, tab == 1) { tab = 1 }
            AnimatedFilterChip("系统内置", snapshot.systemBuiltins.size, tab == 2) { tab = 2 }
            AnimatedFilterChip("执行记录", runs.size, tab == 3) { tab = 3 }
        }

        AnimatedVisibility(visible = notice.isNotBlank()) {
            Text(
                text = notice,
                color = colors.brandBright,
                fontSize = 12.sp,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 4.dp)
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
                contentPadding = PaddingValues(start = 14.dp, top = 4.dp, end = 14.dp, bottom = 28.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                if (loading) {
                    item { ShimmerSkeletonRows(count = 4, chatMode = false) }
                } else if (error.isNotBlank()) {
                    item { EmptyText(error, colors.destructive) }
                } else {
                    when (tab) {
                        0 -> {
                            if (snapshot.triggers.isEmpty()) {
                                item { EmptyText("还没有自定义触发器，点右上角「+ 新建」创建定时任务或 Webhook。", colors.mutedForeground) }
                            } else {
                                items(snapshot.triggers, key = { it.id }) { item ->
                                    CardShell {
                                        Column(
                                            verticalArrangement = Arrangement.spacedBy(8.dp),
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .padding(14.dp),
                                        ) {
                                            Row(verticalAlignment = Alignment.CenterVertically) {
                                                Column(modifier = Modifier.weight(1f)) {
                                                    Text(
                                                        text = item.name,
                                                        color = colors.foreground,
                                                        fontSize = 15.sp,
                                                        fontWeight = FontWeight.SemiBold,
                                                        maxLines = 1,
                                                        overflow = TextOverflow.Ellipsis,
                                                    )
                                                    val meta = buildString {
                                                        append(if (item.sourceKind == "external") "Webhook" else "定时")
                                                        if (item.cron.isNotBlank()) append(" · ${item.cron}")
                                                        if (item.targetAgentId.isNotBlank()) append(" → ${item.targetAgentId}")
                                                    }
                                                    Text(
                                                        text = meta,
                                                        color = colors.mutedForeground,
                                                        fontSize = 12.sp,
                                                        fontFamily = FontFamily.Monospace,
                                                        maxLines = 1,
                                                        overflow = TextOverflow.Ellipsis,
                                                    )
                                                }
                                                WorkbenchSwitch(
                                                    checked = item.enabled,
                                                    enabled = busyId != item.id,
                                                    onCheckedChange = { next ->
                                                        busyId = item.id
                                                        scope.launch {
                                                            TriggersApi.toggleTrigger(item.id, next).onSuccess {
                                                                reload(isRefresh = true)
                                                            }
                                                            busyId = ""
                                                        }
                                                    },
                                                )
                                            }
                                            if (item.messageTemplate.isNotBlank()) {
                                                Text(
                                                    text = item.messageTemplate,
                                                    color = colors.mutedForeground,
                                                    fontSize = 12.5.sp,
                                                    lineHeight = 18.sp,
                                                    maxLines = 2,
                                                    overflow = TextOverflow.Ellipsis,
                                                )
                                            }
                                            Row(
                                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                                verticalAlignment = Alignment.CenterVertically,
                                            ) {
                                                TonalPillButton(
                                                    label = "立即执行",
                                                    enabled = busyId != item.id,
                                                ) {
                                                    busyId = item.id
                                                    scope.launch {
                                                        TriggersApi.fireTrigger(item.id).fold(
                                                            onSuccess = {
                                                                notice = "已触发「${item.name}」"
                                                                reload(isRefresh = true)
                                                            },
                                                            onFailure = { error = it.message ?: "触发失败" },
                                                        )
                                                        busyId = ""
                                                    }
                                                }
                                                if (item.webhookPath.isNotBlank()) {
                                                    TextButton(label = "复制 Hook") {
                                                        copyText(item.webhookPath)
                                                        notice = "已复制 Webhook 路径"
                                                    }
                                                }
                                                Spacer(modifier = Modifier.weight(1f))
                                                TextButton(
                                                    label = "删除",
                                                    color = colors.destructive,
                                                    enabled = busyId != item.id,
                                                ) {
                                                    busyId = item.id
                                                    scope.launch {
                                                        TriggersApi.deleteTrigger(item.id).onSuccess {
                                                            notice = "已删除「${item.name}」"
                                                            reload(isRefresh = true)
                                                        }
                                                        busyId = ""
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        1 -> {
                            if (snapshot.agentSchedules.isEmpty()) {
                                item { EmptyText("当前没有智能体定时日程。", colors.mutedForeground) }
                            } else {
                                items(snapshot.agentSchedules, key = { it.id }) { s ->
                                    CardShell {
                                        Column(
                                            verticalArrangement = Arrangement.spacedBy(6.dp),
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .padding(14.dp),
                                        ) {
                                            Row(
                                                verticalAlignment = Alignment.CenterVertically,
                                                horizontalArrangement = Arrangement.SpaceBetween,
                                                modifier = Modifier.fillMaxWidth(),
                                            ) {
                                                Text(
                                                    text = "${s.agentId} · ${s.cron}",
                                                    color = colors.brandBright,
                                                    fontSize = 12.5.sp,
                                                    fontFamily = FontFamily.Monospace,
                                                    fontWeight = FontWeight.Medium,
                                                )
                                                TextButton(
                                                    label = "取消",
                                                    color = colors.destructive,
                                                    enabled = busyId != s.id,
                                                ) {
                                                    busyId = s.id
                                                    scope.launch {
                                                        WorkbenchApi.cancelSchedule(s.id).onSuccess {
                                                            notice = "已取消日程"
                                                            reload(isRefresh = true)
                                                        }
                                                        busyId = ""
                                                    }
                                                }
                                            }
                                            Text(
                                                text = s.content,
                                                color = colors.foreground,
                                                fontSize = 13.sp,
                                                lineHeight = 19.sp,
                                                maxLines = 4,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                            if (s.nextFireAt.isNotBlank()) {
                                                Text(
                                                    text = "下次执行：${shortUpdatedAt(s.nextFireAt)} · 已执行 ${s.fireCount} 次",
                                                    color = colors.mutedForeground,
                                                    fontSize = 11.5.sp,
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        2 -> {
                            if (snapshot.systemBuiltins.isEmpty()) {
                                item { EmptyText("暂无系统内置任务。", colors.mutedForeground) }
                            } else {
                                items(snapshot.systemBuiltins, key = { it.id }) { b ->
                                    CardShell {
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .padding(14.dp),
                                        ) {
                                            Column(
                                                modifier = Modifier.weight(1f),
                                                verticalArrangement = Arrangement.spacedBy(3.dp),
                                            ) {
                                                Text(b.name, color = colors.foreground, fontSize = 14.5.sp, fontWeight = FontWeight.Medium)
                                                if (b.description.isNotBlank()) {
                                                    Text(
                                                        b.description,
                                                        color = colors.mutedForeground,
                                                        fontSize = 12.sp,
                                                        maxLines = 2,
                                                        overflow = TextOverflow.Ellipsis,
                                                    )
                                                }
                                            }
                                            TonalPillButton(
                                                label = "立即运行",
                                                enabled = busyId != b.id,
                                            ) {
                                                busyId = b.id
                                                scope.launch {
                                                    TriggersApi.fireTrigger(b.id, isSystem = true).fold(
                                                        onSuccess = { notice = "已触发系统任务「${b.name}」" },
                                                        onFailure = { error = it.message ?: "触发失败" },
                                                    )
                                                    busyId = ""
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        else -> {
                            if (runs.isEmpty()) {
                                item { EmptyText("暂无触发器运行记录。", colors.mutedForeground) }
                            } else {
                                items(runs, key = { it.id.ifBlank { "${it.triggerName}-${it.startedAt}" } }) { run ->
                                    val ok = run.status == "succeeded" || run.status == "ok" || run.status == "completed"
                                    CardShell {
                                        Column(
                                            verticalArrangement = Arrangement.spacedBy(4.dp),
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .padding(14.dp),
                                        ) {
                                            Row(
                                                verticalAlignment = Alignment.CenterVertically,
                                                horizontalArrangement = Arrangement.SpaceBetween,
                                                modifier = Modifier.fillMaxWidth(),
                                            ) {
                                                Text(
                                                    text = run.triggerName,
                                                    color = colors.foreground,
                                                    fontSize = 14.sp,
                                                    fontWeight = FontWeight.Medium,
                                                    maxLines = 1,
                                                    overflow = TextOverflow.Ellipsis,
                                                    modifier = Modifier.weight(1f),
                                                )
                                                Text(
                                                    text = if (ok) "成功" else run.status.ifBlank { "失败" },
                                                    color = if (ok) colors.statusOnline else colors.destructive,
                                                    fontSize = 11.5.sp,
                                                    fontWeight = FontWeight.SemiBold,
                                                )
                                            }
                                            val detail = run.error.ifBlank { run.summary }
                                            if (detail.isNotBlank()) {
                                                Text(
                                                    text = detail,
                                                    color = if (run.error.isNotBlank()) colors.destructive else colors.mutedForeground,
                                                    fontSize = 12.sp,
                                                    maxLines = 2,
                                                    overflow = TextOverflow.Ellipsis,
                                                )
                                            }
                                            Text(
                                                text = "${shortUpdatedAt(run.startedAt)} · ${run.durationMs}ms",
                                                color = colors.extraMuted,
                                                fontSize = 11.sp,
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

    if (createOpen) {
        CreateTriggerSheet(
            agents = agents,
            onDismiss = { createOpen = false },
            onCreate = { name, sourceKind, cronExpr, agentId, message ->
                scope.launch {
                    TriggersApi.createTrigger(name, sourceKind, cronExpr, agentId, message).fold(
                        onSuccess = {
                            createOpen = false
                            notice = "已创建触发器「$name」"
                            reload(isRefresh = true)
                        },
                        onFailure = { Toast.makeText(context, it.message ?: "创建失败", Toast.LENGTH_SHORT).show() },
                    )
                }
            },
        )
    }
}

@Composable
private fun CreateTriggerSheet(
    agents: List<AgentSummary>,
    onDismiss: () -> Unit,
    onCreate: (name: String, sourceKind: String, cronExpr: String, agentId: String, message: String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var name by remember { mutableStateOf("") }
    var sourceKind by remember { mutableStateOf("schedule") }
    var cronExpr by remember { mutableStateOf("0 9 * * *") }
    var agentId by remember {
        mutableStateOf(
            agents.firstOrNull { it.id == INTELLIGENCE_HUB_AGENT_ID }?.id
                ?: agents.firstOrNull()?.id
                ?: INTELLIGENCE_HUB_AGENT_ID,
        )
    }
    var message by remember { mutableStateOf("") }

    WorkbenchBottomSheetDialog(
        onDismiss = onDismiss,
        title = "新建触发器",
        subtitle = "按 Cron 定时或外部 Webhook 自动唤醒智能体",
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                AnimatedFilterChip("定时 Cron", selected = sourceKind == "schedule") { sourceKind = "schedule" }
                AnimatedFilterChip("Webhook", selected = sourceKind == "external") { sourceKind = "external" }
            }
            MobileFormField(value = name, onValueChange = { name = it }, placeholder = "触发器名称（如 每日早报汇总）")
            if (sourceKind == "schedule") {
                MobileFormField(
                    value = cronExpr,
                    onValueChange = { cronExpr = it },
                    placeholder = "Cron 表达式（分 时 日 月 周）",
                    monospace = true,
                )
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.horizontalScroll(rememberScrollState()),
                ) {
                    listOf(
                        "每天9点" to "0 9 * * *",
                        "工作日9点" to "0 9 * * 1-5",
                        "每小时" to "0 * * * *",
                        "每30分" to "*/30 * * * *",
                    ).forEach { (label, expr) ->
                        AnimatedFilterChip(label, selected = cronExpr == expr) { cronExpr = expr }
                    }
                }
            }
            if (agents.isNotEmpty()) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.horizontalScroll(rememberScrollState()),
                ) {
                    agents.take(8).forEach { a ->
                        AnimatedFilterChip(displayName(a), selected = agentId == a.id) { agentId = a.id }
                    }
                }
            }
            MobileFormField(
                value = message,
                onValueChange = { message = it },
                placeholder = "触发后发送给智能体的指令内容…",
                singleLine = false,
                minHeightDp = 76,
            )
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
                    label = "创建触发器",
                    enabled = name.isNotBlank() && message.isNotBlank() && (sourceKind == "external" || cronExpr.isNotBlank()),
                    container = colors.brand,
                    content = colors.onBrand,
                    modifier = Modifier.weight(1f),
                    onClick = { onCreate(name, sourceKind, cronExpr, agentId, message) },
                )
            }
        }
    }
}
