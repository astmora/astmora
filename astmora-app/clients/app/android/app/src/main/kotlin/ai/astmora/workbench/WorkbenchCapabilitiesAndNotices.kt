package ai.astmora.workbench

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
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
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.OutlinedTextField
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
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import java.util.Locale

@Composable
internal fun ServiceNoticesPinnedRow(
    notices: ServiceNoticeListData,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val latest = notices.items.firstOrNull()
    val hasUnread = notices.unreadCount > 0
    val subtitle = when {
        latest != null -> "${latest.attentionLevel} · ${latest.title}"
        else -> "运行正常 · 暂无异常通知"
    }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(if (hasUnread) colors.brand.copy(alpha = 0.08f) else colors.card)
            .border(
                1.dp,
                if (hasUnread) colors.brandBright.copy(alpha = 0.38f) else colors.border,
                RoundedCornerShape(14.dp),
            )
            .clickable(onClick = onClick)
            .padding(horizontal = 12.dp, vertical = 11.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(38.dp)
                .clip(RoundedCornerShape(11.dp))
                .background(if (hasUnread) colors.brand.copy(alpha = 0.16f) else colors.muted),
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_lucide_bell),
                contentDescription = "服务通知",
                tint = if (hasUnread) colors.brandBright else colors.mutedForeground,
                modifier = Modifier.size(18.dp),
            )
        }
        Column(modifier = Modifier.weight(1f)) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(
                    text = "服务通知",
                    color = colors.foreground,
                    fontSize = 14.5.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                )
                if (hasUnread) {
                    Text(
                        text = "${notices.unreadCount}",
                        color = colors.onBrand,
                        fontSize = 11.sp,
                        fontWeight = FontWeight.SemiBold,
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(colors.brand)
                            .padding(horizontal = 6.dp, vertical = 1.dp),
                    )
                }
            }
            Text(
                text = subtitle,
                color = colors.mutedForeground,
                fontSize = 12.5.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(top = 2.dp),
            )
        }
        Icon(
            painter = painterResource(R.drawable.ic_lucide_chevron_right),
            contentDescription = null,
            tint = colors.extraMuted,
            modifier = Modifier.size(16.dp),
        )
    }
}

private enum class NoticeFilter(val label: String) { All("全部"), Unread("未读"), Errors("仅错误") }

private fun noticeCategoryLabel(category: String): String = when (category.trim().lowercase(Locale.ROOT)) {
    "llm" -> "模型"
    "tool" -> "工具"
    "schedule" -> "定时"
    "system" -> "系统"
    "approval" -> "审批"
    "plugin" -> "插件"
    else -> category.trim().ifBlank { "系统" }
}

@Composable
internal fun ServiceNoticesOverlayScreen(
    notices: ServiceNoticeListData,
    loading: Boolean,
    onBack: () -> Unit,
    onRefresh: () -> Unit,
    onMarkAllRead: () -> Unit,
    onClearRead: () -> Unit,
    onClearAll: () -> Unit = {},
    onDelete: (String) -> Unit,
    onOpenAgent: (String, String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()
    var filter by remember { mutableStateOf(NoticeFilter.All) }
    var copiedNoticeId by remember { mutableStateOf("") }

    LaunchedEffect(copiedNoticeId) {
        if (copiedNoticeId.isNotBlank()) {
            delay(1400)
            copiedNoticeId = ""
        }
    }

    val unreadItems = notices.items.filter { !it.read }
    val errorItems = notices.items.filter {
        it.attentionLevel == "L3" || it.level.equals("error", ignoreCase = true)
    }
    val visibleItems = remember(notices.items, filter) {
        when (filter) {
            NoticeFilter.All -> notices.items
            NoticeFilter.Unread -> notices.items.filter { !it.read }
            NoticeFilter.Errors -> notices.items.filter {
                it.attentionLevel == "L3" || it.level.equals("error", ignoreCase = true)
            }
        }
    }

    BackHandler(onBack = onBack)

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background),
    ) {
        PhoneBar(
            title = "服务通知",
            subtitle = if (notices.unreadCount > 0) "${notices.unreadCount} 条未读 · L0–L3 注意力总线" else "L0–L3 注意力总线",
            navigation = {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(34.dp)
                        .clip(RoundedCornerShape(9.dp))
                        .bouncyClickable(pressedScale = 0.90f, onClick = onBack),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_chevron_left),
                        contentDescription = "返回",
                        tint = colors.foreground,
                        modifier = Modifier.size(20.dp),
                    )
                }
            },
            actions = {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (notices.unreadCount > 0) {
                        Text(
                            text = "全部已读",
                            color = colors.brandBright,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .background(colors.brand.copy(alpha = 0.12f))
                                .bouncyClickable(pressedScale = 0.94f, onClick = onMarkAllRead)
                                .padding(horizontal = 9.dp, vertical = 5.dp),
                        )
                    }
                    if (notices.items.any { it.read }) {
                        Text(
                            text = "清已读",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .background(colors.muted)
                                .bouncyClickable(pressedScale = 0.94f, onClick = onClearRead)
                                .padding(horizontal = 8.dp, vertical = 5.dp),
                        )
                    }
                    if (notices.items.isNotEmpty()) {
                        Text(
                            text = "清空全部",
                            color = colors.destructive,
                            fontSize = 12.sp,
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .background(colors.destructive.copy(alpha = 0.10f))
                                .bouncyClickable(pressedScale = 0.94f) {
                                    haptics.reject()
                                    onClearAll()
                                }
                                .padding(horizontal = 8.dp, vertical = 5.dp),
                        )
                    }
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(32.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .background(colors.muted)
                            .bouncyClickable(pressedScale = 0.90f, onClick = onRefresh),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_refresh_cw),
                            contentDescription = "刷新",
                            tint = colors.foreground,
                            modifier = Modifier.size(15.dp),
                        )
                    }
                }
            },
        )

        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 6.dp),
        ) {
            AnimatedFilterChip(
                label = NoticeFilter.All.label,
                count = notices.items.size,
                selected = filter == NoticeFilter.All,
            ) { filter = NoticeFilter.All }
            AnimatedFilterChip(
                label = NoticeFilter.Unread.label,
                count = unreadItems.size,
                selected = filter == NoticeFilter.Unread,
            ) { filter = NoticeFilter.Unread }
            AnimatedFilterChip(
                label = NoticeFilter.Errors.label,
                count = errorItems.size,
                selected = filter == NoticeFilter.Errors,
                highlightDot = if (errorItems.isNotEmpty()) colors.destructive else null,
            ) { filter = NoticeFilter.Errors }
        }

        LazyColumn(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
            contentPadding = PaddingValues(14.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            if (loading && notices.items.isEmpty()) {
                item(key = "notices-shimmer") {
                    ShimmerSkeletonRows(count = 5, chatMode = false)
                }
            }
            if (!loading && visibleItems.isEmpty()) {
                item(key = "notices-empty") {
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(14.dp))
                            .background(colors.card)
                            .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                            .padding(vertical = 32.dp, horizontal = 20.dp),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_bell),
                            contentDescription = null,
                            tint = colors.extraMuted,
                            modifier = Modifier.size(26.dp),
                        )
                        Spacer(modifier = Modifier.height(8.dp))
                        Text(
                            text = if (notices.items.isEmpty()) "运行平稳，暂无未处理通知" else "当前筛选下暂无通知",
                            color = colors.foreground,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        Text(
                            "来自智能体的决策卡、异常告警、定时唤醒与热更新回执都会汇集在这里。",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                            modifier = Modifier.padding(top = 4.dp),
                        )
                    }
                }
            }
            items(visibleItems, key = { it.id }) { item ->
                val accent = when (item.attentionLevel) {
                    "L3" -> colors.destructive
                    "L2" -> colors.statusWarning
                    "L1" -> colors.brandBright
                    else -> colors.mutedForeground
                }
                val timeLabel = shortUpdatedAt(item.updatedAt.ifBlank { item.createdAt })
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(14.dp))
                        .background(colors.card)
                        .border(
                            1.dp,
                            if (!item.read) accent.copy(alpha = 0.45f) else colors.border,
                            RoundedCornerShape(14.dp),
                        )
                        .bouncyClickable(enabled = item.agentId.isNotBlank(), pressedScale = 0.985f) {
                            haptics.tick()
                            onOpenAgent(item.agentId, item.sessionId)
                        }
                        .padding(14.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            text = item.attentionLevel,
                            color = accent,
                            fontSize = 10.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            fontFamily = FontFamily.Monospace,
                            modifier = Modifier
                                .clip(RoundedCornerShape(6.dp))
                                .background(accent.copy(alpha = 0.14f))
                                .padding(horizontal = 6.dp, vertical = 2.dp),
                        )
                        if (!item.read) {
                            Box(
                                modifier = Modifier
                                    .size(7.dp)
                                    .clip(CircleShape)
                                    .background(accent),
                            )
                        }
                        Text(
                            text = item.title,
                            color = colors.foreground,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Medium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        if (item.count > 1) {
                            Text(
                                text = "×${item.count}",
                                color = colors.mutedForeground,
                                fontSize = 11.sp,
                                fontFamily = FontFamily.Monospace,
                            )
                        }
                        if (timeLabel.isNotBlank()) {
                            Text(
                                text = timeLabel,
                                color = colors.extraMuted,
                                fontSize = 11.sp,
                            )
                        }
                    }
                    if (item.detail.isNotBlank()) {
                        Text(
                            text = item.detail,
                            color = colors.mutedForeground,
                            fontSize = 12.5.sp,
                            lineHeight = 18.sp,
                            modifier = Modifier.padding(top = 6.dp),
                        )
                    }
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(top = 8.dp),
                    ) {
                        val sourceLabel = buildString {
                            val who = item.agentName.ifBlank { item.agentId }
                            if (who.isNotBlank()) append(who)
                            val cat = noticeCategoryLabel(item.category)
                            if (cat.isNotBlank()) {
                                if (isNotEmpty()) append(" · ")
                                append(cat)
                            }
                        }
                        Text(
                            text = sourceLabel.ifBlank { "系统" },
                            color = colors.extraMuted,
                            fontSize = 11.sp,
                        )
                        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                            Text(
                                text = if (copiedNoticeId == item.id) "已复制" else "复制",
                                color = if (copiedNoticeId == item.id) colors.statusOnline else colors.mutedForeground,
                                fontSize = 11.5.sp,
                                modifier = Modifier.clickable {
                                    haptics.tick()
                                    val fullText = listOf(item.title, item.detail).filter { it.isNotBlank() }.joinToString("\n")
                                    copyText(fullText)
                                    copiedNoticeId = item.id
                                },
                            )
                            if (item.agentId.isNotBlank()) {
                                Text(
                                    text = "进入会话 →",
                                    color = colors.brandBright,
                                    fontSize = 11.5.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                            }
                            Text(
                                text = "删除",
                                color = colors.mutedForeground,
                                fontSize = 11.5.sp,
                                modifier = Modifier.clickable {
                                    haptics.tick()
                                    onDelete(item.id)
                                },
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
internal fun KernelTelemetryCard(
    agentId: String,
    sessionId: String,
    live: Boolean,
) {
    val colors = LocalWorkbenchColors.current
    var telemetry by remember(agentId, sessionId) { mutableStateOf<SessionContextTelemetry?>(null) }
    var forks by remember(agentId) { mutableStateOf<List<AgentForkItem>>(emptyList()) }

    LaunchedEffect(agentId, sessionId, live) {
        while (true) {
            WorkbenchApi.sessionContext(agentId, sessionId).onSuccess { telemetry = it }
            WorkbenchApi.agentForks(agentId).onSuccess { forks = it }
            delay(if (live) 3_500L else 12_000L)
        }
    }

    val ctx = telemetry
    val activeForks = forks.filter { it.status == "running" }
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 12.dp, vertical = 8.dp)
            .clip(RoundedCornerShape(12.dp))
            .background(colors.card)
            .border(1.dp, colors.border, RoundedCornerShape(12.dp))
            .padding(11.dp),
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
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_brain),
                    contentDescription = null,
                    tint = colors.brandBright,
                    modifier = Modifier.size(13.dp),
                )
                Text(
                    text = "内核遥测",
                    color = colors.foreground,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
            Text(
                text = sessionId.ifBlank { "main" },
                color = colors.mutedForeground,
                fontSize = 11.sp,
                fontFamily = FontFamily.Monospace,
            )
        }
        Spacer(modifier = Modifier.height(7.dp))
        val pct = ctx?.watermarkPct ?: 0
        val barColor = when {
            pct >= 80 -> colors.destructive
            pct >= 65 -> colors.statusWarning
            else -> colors.brandBright
        }
        val animatedPct by animateFloatAsState(
            targetValue = (pct / 100f).coerceIn(0.02f, 1f),
            animationSpec = tween(durationMillis = 260),
            label = "kernel-watermark-pct",
        )
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Text("上下文水位", color = colors.mutedForeground, fontSize = 11.sp)
            Text(
                text = if (ctx != null) {
                    "${formatTokenCount(ctx.estimatedTokens)} / ${formatTokenCount(ctx.maxTokens)} · $pct%"
                } else {
                    "读取中…"
                },
                color = colors.foreground,
                fontSize = 11.sp,
                fontFamily = FontFamily.Monospace,
            )
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .padding(top = 5.dp, bottom = 6.dp)
                .height(5.dp)
                .clip(RoundedCornerShape(999.dp))
                .background(colors.muted),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxWidth(animatedPct)
                    .height(5.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(barColor),
            )
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
            modifier = Modifier.fillMaxWidth(),
        ) {
            val leftMeta = if (ctx != null) {
                buildList {
                    add("消息 ${ctx.messageCount}")
                    add("工具 ${ctx.toolCount}")
                    if (ctx.hotMemoryTokens > 0L) add("热记忆 ${formatTokenCount(ctx.hotMemoryTokens)}")
                    if (ctx.prunedSavedTokens > 0L) add("省 ${formatTokenCount(ctx.prunedSavedTokens)}")
                }.joinToString(" · ")
            } else {
                "连接内核中"
            }
            Text(
                text = leftMeta,
                color = colors.mutedForeground,
                fontSize = 11.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Text(
                text = if (activeForks.isNotEmpty()) "并行 Fork ${activeForks.size}" else "主会话极轻",
                color = if (activeForks.isNotEmpty()) colors.brandBright else colors.mutedForeground,
                fontSize = 11.sp,
            )
        }
    }
}

private fun formatTokenCount(tokens: Long): String {
    return if (tokens >= 1000L) {
        String.format(java.util.Locale.US, "%.1fk", tokens / 1000.0)
    } else {
        tokens.toString()
    }
}

internal enum class CapabilityCenterTab { Plugins, Market, Packs, Blueprints, Mcp }
private enum class PackInspectorInnerTab { Skills, Prompt, Quality }

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun CapabilityCenterScreen(
    existingAgentIds: Set<String>,
    initialTab: CapabilityCenterTab = CapabilityCenterTab.Packs,
    onBack: () -> Unit,
    onSpawnedAgent: (String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    var tab by remember(initialTab) { mutableStateOf(initialTab) }
    var pluginsCatalog by remember { mutableStateOf<PluginsCatalogData?>(null) }
    var pluginsLoading by remember { mutableStateOf(true) }
    var pluginsError by remember { mutableStateOf("") }
    var marketData by remember { mutableStateOf<PluginMarketData?>(null) }
    var marketLoading by remember { mutableStateOf(true) }
    var marketSyncing by remember { mutableStateOf(false) }
    var marketError by remember { mutableStateOf("") }
    var packs by remember { mutableStateOf<List<CapabilityPackItem>>(emptyList()) }
    var blueprints by remember { mutableStateOf<List<CapabilityBlueprintItem>>(emptyList()) }
    var mcpServers by remember { mutableStateOf<List<McpServerItem>>(emptyList()) }
    var mcpProbing by remember { mutableStateOf<Set<String>>(emptySet()) }
    var mcpProbeResults by remember { mutableStateOf<Map<String, McpProbeResult>>(emptyMap()) }
    var loading by remember { mutableStateOf(true) }
    var error by remember { mutableStateOf("") }
    var inspectPackId by remember { mutableStateOf("") }
    var spawningBlueprintId by remember { mutableStateOf("") }
    var customId by remember { mutableStateOf("") }
    var customName by remember { mutableStateOf("") }
    var spawnBusy by remember { mutableStateOf(false) }
    var spawnError by remember { mutableStateOf("") }

    fun reloadPlugins() {
        scope.launch {
            pluginsLoading = true
            pluginsError = ""
            WorkbenchApi.listPlugins().fold(
                onSuccess = { pluginsCatalog = it },
                onFailure = { pluginsError = it.message ?: "插件列表没有读到" },
            )
            pluginsLoading = false
        }
    }

    fun reloadMarket() {
        scope.launch {
            marketLoading = true
            marketError = ""
            WorkbenchApi.listPluginMarket().fold(
                onSuccess = { marketData = it },
                onFailure = { marketError = it.message ?: "市场索引没有读到" },
            )
            marketLoading = false
        }
    }

    fun syncMarket() {
        if (marketSyncing) return
        scope.launch {
            marketSyncing = true
            marketError = ""
            WorkbenchApi.syncPluginMarket().fold(
                onSuccess = {
                    haptics.confirm()
                    marketData = it
                },
                onFailure = {
                    haptics.reject()
                    marketError = it.message ?: "同步市场索引失败"
                },
            )
            marketSyncing = false
        }
    }

    fun reload() {
        reloadPlugins()
        reloadMarket()
        scope.launch {
            loading = true
            error = ""
            WorkbenchApi.listCapabilityPacks().fold(
                onSuccess = { packs = it },
                onFailure = { error = it.message ?: "能力包没有读到" },
            )
            WorkbenchApi.listCapabilityBlueprints().onSuccess { blueprints = it }
            WorkbenchApi.listMcpServers().onSuccess { mcpServers = it }
            loading = false
        }
    }

    LaunchedEffect(Unit) { reload() }

    BackHandler {
        if (inspectPackId.isNotBlank()) {
            inspectPackId = ""
        } else {
            onBack()
        }
    }

    AnimatedContent(
        targetState = inspectPackId,
        transitionSpec = {
            if (targetState.isNotBlank()) {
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
        label = "capability-center-nav",
    ) { activePackId ->
        if (activePackId.isNotBlank()) {
            CapabilityPackInspectorView(
                packId = activePackId,
                onBack = { inspectPackId = "" },
            )
        } else {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .background(colors.background),
            ) {
                PhoneBar(
                    title = "插件与能力中心",
                    subtitle = "${pluginsCatalog?.summary?.enabled ?: 0} 启用插件 · ${packs.size} 能力包 · ${blueprints.size} 蓝图",
                    navigation = {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(34.dp)
                                .clip(RoundedCornerShape(9.dp))
                                .bouncyClickable(pressedScale = 0.90f, onClick = onBack),
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_chevron_left),
                                contentDescription = "返回",
                                tint = colors.foreground,
                                modifier = Modifier.size(20.dp),
                            )
                        }
                    },
                    actions = {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(34.dp)
                                .clip(RoundedCornerShape(9.dp))
                                .background(colors.muted)
                                .bouncyClickable(pressedScale = 0.90f) {
                                    haptics.tick()
                                    reload()
                                },
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_refresh_cw),
                                contentDescription = "刷新",
                                tint = colors.foreground,
                                modifier = Modifier.size(16.dp),
                            )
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
                    AnimatedFilterChip(
                        label = "已安装插件",
                        count = pluginsCatalog?.summary?.total,
                        selected = tab == CapabilityCenterTab.Plugins,
                    ) { tab = CapabilityCenterTab.Plugins }
                    AnimatedFilterChip(
                        label = "官方市场",
                        count = marketData?.plugins?.size,
                        selected = tab == CapabilityCenterTab.Market,
                    ) { tab = CapabilityCenterTab.Market }
                    AnimatedFilterChip(
                        label = "能力包",
                        count = packs.size,
                        selected = tab == CapabilityCenterTab.Packs,
                    ) { tab = CapabilityCenterTab.Packs }
                    AnimatedFilterChip(
                        label = "专家蓝图",
                        count = blueprints.size,
                        selected = tab == CapabilityCenterTab.Blueprints,
                    ) { tab = CapabilityCenterTab.Blueprints }
                    AnimatedFilterChip(
                        label = "MCP 服务",
                        count = mcpServers.size,
                        selected = tab == CapabilityCenterTab.Mcp,
                    ) { tab = CapabilityCenterTab.Mcp }
                }

                AnimatedContent(
                    targetState = tab,
                    transitionSpec = { fadeIn(tween(170)) togetherWith fadeOut(tween(120)) },
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                    label = "capability-center-tab",
                ) { currentTab ->
                    when (currentTab) {
                        CapabilityCenterTab.Plugins -> InstalledPluginsTabView(
                            catalog = pluginsCatalog,
                            loading = pluginsLoading,
                            error = pluginsError,
                            onRetry = ::reloadPlugins,
                            onMutated = {
                                reloadPlugins()
                                reloadMarket()
                            },
                        )

                        CapabilityCenterTab.Market -> PluginMarketTabView(
                            market = marketData,
                            loading = marketLoading,
                            syncing = marketSyncing,
                            error = marketError,
                            onSync = ::syncMarket,
                            onRetry = ::reloadMarket,
                            onInstalled = { reload() },
                        )

                        CapabilityCenterTab.Packs,
                        CapabilityCenterTab.Blueprints,
                        CapabilityCenterTab.Mcp -> Column(modifier = Modifier.fillMaxSize()) {
                            if (error.isNotBlank()) {
                                Text(
                                    text = error,
                                    color = colors.destructive,
                                    fontSize = 12.5.sp,
                                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp),
                                )
                            }
                            LazyColumn(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .weight(1f),
                                contentPadding = PaddingValues(14.dp),
                                verticalArrangement = Arrangement.spacedBy(10.dp),
                            ) {
                                if (loading && packs.isEmpty() && blueprints.isEmpty()) {
                                    item(key = "cap-shimmer") {
                                        ShimmerSkeletonRows(count = 5, chatMode = false)
                                    }
                                }
                                if (currentTab == CapabilityCenterTab.Packs) {
                items(packs, key = { it.id }) { pack ->
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(14.dp))
                            .background(colors.card)
                            .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                            .clickable {
                                haptics.tick()
                                inspectPackId = pack.id
                            }
                            .padding(14.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text(
                                text = pack.name,
                                color = colors.foreground,
                                fontSize = 14.5.sp,
                                fontWeight = FontWeight.Medium,
                                modifier = Modifier.weight(1f),
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = "${pack.skillCount} 技能",
                                color = colors.mutedForeground,
                                fontSize = 11.sp,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(6.dp))
                                    .background(colors.muted)
                                    .padding(horizontal = 6.dp, vertical = 2.dp),
                            )
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_chevron_right),
                                contentDescription = null,
                                tint = colors.extraMuted,
                                modifier = Modifier.size(15.dp),
                            )
                        }
                        Text(
                            text = pack.id + if (pack.reserved) " · 中枢专属" else "",
                            color = colors.extraMuted,
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                            modifier = Modifier.padding(top = 2.dp),
                        )
                        if (pack.description.isNotBlank()) {
                            Text(
                                text = pack.description,
                                color = colors.mutedForeground,
                                fontSize = 12.5.sp,
                                lineHeight = 18.sp,
                                modifier = Modifier.padding(top = 6.dp),
                            )
                        }
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.padding(top = 8.dp),
                        ) {
                            if (pack.mainSkills.isNotEmpty()) {
                                Text(
                                    text = "⚡ 主窗 ${pack.mainSkills.size}",
                                    color = colors.mutedForeground,
                                    fontSize = 11.sp,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(6.dp))
                                        .background(colors.background)
                                        .border(1.dp, colors.border, RoundedCornerShape(6.dp))
                                        .padding(horizontal = 7.dp, vertical = 3.dp),
                                )
                            }
                            if (pack.forkSkills.isNotEmpty()) {
                                Text(
                                    text = "⑂ Fork ${pack.forkSkills.size}",
                                    color = colors.mutedForeground,
                                    fontSize = 11.sp,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(6.dp))
                                        .background(colors.background)
                                        .border(1.dp, colors.border, RoundedCornerShape(6.dp))
                                        .padding(horizontal = 7.dp, vertical = 3.dp),
                                )
                            }
                        }
                    }
                }
                } else if (currentTab == CapabilityCenterTab.Blueprints) {
                items(blueprints, key = { it.id }) { bp ->
                    val formOpen = spawningBlueprintId == bp.id
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(14.dp))
                            .background(colors.card)
                            .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                            .padding(14.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = bp.name,
                                    color = colors.foreground,
                                    fontSize = 14.5.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                                Text(
                                    text = "${bp.id} · ${bp.persona}",
                                    color = colors.extraMuted,
                                    fontSize = 11.sp,
                                    fontFamily = FontFamily.Monospace,
                                )
                            }
                            if (!formOpen) {
                                Text(
                                    text = if (existingAgentIds.contains(bp.id)) "+ 再建一个" else "+ 按蓝图创建",
                                    color = colors.onBrand,
                                    fontSize = 12.sp,
                                    fontWeight = FontWeight.Medium,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(colors.brand)
                                        .clickable {
                                            haptics.tick()
                                            var candidate = bp.id
                                            var suffix = 2
                                            while (existingAgentIds.contains(candidate)) {
                                                candidate = "${bp.id}-$suffix"
                                                suffix += 1
                                            }
                                            customId = candidate
                                            customName = bp.name
                                            spawnError = ""
                                            spawningBlueprintId = bp.id
                                        }
                                        .padding(horizontal = 10.dp, vertical = 5.dp),
                                )
                            }
                        }
                        if (bp.description.isNotBlank()) {
                            Text(
                                text = bp.description,
                                color = colors.mutedForeground,
                                fontSize = 12.5.sp,
                                lineHeight = 18.sp,
                                modifier = Modifier.padding(top = 6.dp),
                            )
                        }
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.padding(top = 8.dp),
                        ) {
                            bp.capabilityPacks.forEach { spec ->
                                val base = spec.substringBefore('[')
                                Text(
                                    text = spec,
                                    color = colors.foreground,
                                    fontSize = 11.sp,
                                    fontFamily = FontFamily.Monospace,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(6.dp))
                                        .background(colors.background)
                                        .border(1.dp, colors.border, RoundedCornerShape(6.dp))
                                        .clickable { inspectPackId = base }
                                        .padding(horizontal = 7.dp, vertical = 3.dp),
                                )
                            }
                        }
                        AnimatedVisibility(visible = formOpen) {
                            Column(
                                verticalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(top = 10.dp)
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(colors.background)
                                    .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                                    .padding(10.dp),
                            ) {
                                OutlinedTextField(
                                    value = customId,
                                    onValueChange = { customId = it },
                                    label = { Text("专家 ID", fontSize = 12.sp) },
                                    singleLine = true,
                                    modifier = Modifier.fillMaxWidth(),
                                )
                                OutlinedTextField(
                                    value = customName,
                                    onValueChange = { customName = it },
                                    label = { Text("显示名称", fontSize = 12.sp) },
                                    singleLine = true,
                                    modifier = Modifier.fillMaxWidth(),
                                )
                                if (spawnError.isNotBlank()) {
                                    Text(spawnError, color = colors.destructive, fontSize = 12.sp)
                                }
                                Row(
                                    horizontalArrangement = Arrangement.End,
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Text(
                                        text = "取消",
                                        color = colors.mutedForeground,
                                        fontSize = 12.5.sp,
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(8.dp))
                                            .clickable { spawningBlueprintId = "" }
                                            .padding(horizontal = 12.dp, vertical = 6.dp),
                                    )
                                    Spacer(modifier = Modifier.width(8.dp))
                                    Text(
                                        text = if (spawnBusy) "创建中…" else "确认创建并对话",
                                        color = colors.onBrand,
                                        fontSize = 12.5.sp,
                                        fontWeight = FontWeight.Medium,
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(8.dp))
                                            .background(colors.brand)
                                            .clickable(enabled = !spawnBusy && customId.isNotBlank()) {
                                                spawnBusy = true
                                                spawnError = ""
                                                scope.launch {
                                                    WorkbenchApi.createAgentFromBlueprint(bp, customId, customName).fold(
                                                        onSuccess = { created ->
                                                            spawnBusy = false
                                                            spawningBlueprintId = ""
                                                            onSpawnedAgent(created.id)
                                                        },
                                                        onFailure = { err ->
                                                            spawnBusy = false
                                                            spawnError = err.message ?: "创建失败"
                                                        },
                                                    )
                                                }
                                            }
                                            .padding(horizontal = 12.dp, vertical = 6.dp),
                                    )
                                }
                            }
                        }
                    }
                }
            } else {
                if (!loading && mcpServers.isEmpty()) {
                    item(key = "mcp-empty") {
                        Column(
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(14.dp))
                                .background(colors.card)
                                .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                                .padding(horizontal = 20.dp, vertical = 28.dp),
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_server),
                                contentDescription = null,
                                tint = colors.extraMuted,
                                modifier = Modifier.size(24.dp),
                            )
                            Text(
                                text = "暂未声明外部 MCP 服务器",
                                color = colors.foreground,
                                fontSize = 14.sp,
                                fontWeight = FontWeight.Medium,
                            )
                            Text(
                                text = "在 capabilities/mcp/*.yaml 中声明 Stdio 或 Streamable HTTP MCP 服务后，原生 API 与 ACP 引擎均可共享调用。",
                                color = colors.mutedForeground,
                                fontSize = 12.sp,
                                lineHeight = 18.sp,
                            )
                        }
                    }
                } else {
                    items(mcpServers, key = { it.id }) { srv ->
                        val probing = mcpProbing.contains(srv.id)
                        val probe = mcpProbeResults[srv.id]
                        Column(
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(14.dp))
                                .background(colors.card)
                                .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                                .padding(14.dp),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Column(modifier = Modifier.weight(1f)) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    ) {
                                        Text(
                                            text = srv.name,
                                            color = colors.foreground,
                                            fontSize = 14.sp,
                                            fontWeight = FontWeight.Medium,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        Text(
                                            text = srv.transport,
                                            color = colors.mutedForeground,
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 10.5.sp,
                                            modifier = Modifier
                                                .clip(RoundedCornerShape(5.dp))
                                                .background(colors.muted)
                                                .padding(horizontal = 6.dp, vertical = 2.dp),
                                        )
                                        if (!srv.enabled) {
                                            Text(
                                                text = "已停用",
                                                color = colors.extraMuted,
                                                fontSize = 10.5.sp,
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(5.dp))
                                                    .background(colors.muted)
                                                    .padding(horizontal = 6.dp, vertical = 2.dp),
                                            )
                                        }
                                    }
                                    val endpoint = srv.url.ifBlank { srv.command }
                                    if (endpoint.isNotBlank()) {
                                        Text(
                                            text = endpoint,
                                            color = colors.mutedForeground,
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 11.5.sp,
                                            maxLines = 2,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.padding(top = 3.dp),
                                        )
                                    }
                                }
                                Text(
                                    text = if (probing) "探测中…" else "测试连通",
                                    color = if (probing) colors.mutedForeground else colors.foreground,
                                    fontSize = 12.sp,
                                    fontWeight = FontWeight.Medium,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(colors.muted)
                                        .border(1.dp, colors.borderAccent, RoundedCornerShape(8.dp))
                                        .clickable(enabled = !probing) {
                                            haptics.tick()
                                            mcpProbing = mcpProbing + srv.id
                                            scope.launch {
                                                val res = WorkbenchApi.probeMcpServer(srv.id).getOrElse {
                                                    McpProbeResult(ok = false, error = it.message ?: "探针失败")
                                                }
                                                mcpProbeResults = mcpProbeResults + (srv.id to res)
                                                mcpProbing = mcpProbing - srv.id
                                            }
                                        }
                                        .padding(horizontal = 10.dp, vertical = 6.dp),
                                )
                            }
                            if (probe != null) {
                                Text(
                                    text = if (probe.ok) {
                                        "连通正常 · 发现 ${probe.toolsCount} 个工具"
                                    } else {
                                        "探针失败：${probe.error.ifBlank { "未知错误" }}"
                                    },
                                    color = if (probe.ok) colors.statusOnline else colors.destructive,
                                    fontSize = 12.sp,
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
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun CapabilityPackInspectorView(
    packId: String,
    onBack: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    var detail by remember(packId) { mutableStateOf<CapabilityPackDetailData?>(null) }
    var loading by remember(packId) { mutableStateOf(true) }
    var error by remember(packId) { mutableStateOf("") }
    var innerTab by remember(packId) { mutableStateOf(PackInspectorInnerTab.Skills) }
    var expandedSkill by remember(packId) { mutableStateOf("") }

    LaunchedEffect(packId) {
        loading = true
        error = ""
        WorkbenchApi.readCapabilityPack(packId).fold(
            onSuccess = { detail = it },
            onFailure = { error = it.message ?: "读取失败" },
        )
        loading = false
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background),
    ) {
        PhoneBar(
            title = detail?.name ?: packId,
            subtitle = packId + (detail?.let { " · v${it.version}" } ?: ""),
            navigation = {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(34.dp)
                        .clip(RoundedCornerShape(9.dp))
                        .bouncyClickable(pressedScale = 0.90f, onClick = onBack),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_chevron_left),
                        contentDescription = "返回",
                        tint = colors.foreground,
                        modifier = Modifier.size(20.dp),
                    )
                }
            },
        )

        Column(
            verticalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f)
                .verticalScroll(rememberScrollState())
                .padding(14.dp),
        ) {
            if (loading) {
                ShimmerSkeletonRows(count = 4, chatMode = false)
            }
            if (error.isNotBlank()) {
                Text(error, color = colors.destructive, fontSize = 13.5.sp)
            }
            val pack = detail ?: return@Column
            if (pack.description.isNotBlank()) {
                Text(pack.description, color = colors.foreground, fontSize = 13.5.sp, lineHeight = 20.sp)
            }
            if (pack.requiredTools.isNotEmpty()) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .background(colors.card)
                        .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                        .padding(12.dp),
                ) {
                    Text("依赖原子工具", color = colors.mutedForeground, fontSize = 11.5.sp)
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.padding(top = 6.dp),
                    ) {
                        pack.requiredTools.forEach { tool ->
                            Text(
                                text = tool,
                                color = colors.foreground,
                                fontSize = 11.sp,
                                fontFamily = FontFamily.Monospace,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(6.dp))
                                    .background(colors.muted)
                                    .padding(horizontal = 7.dp, vertical = 3.dp),
                            )
                        }
                    }
                }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                AnimatedFilterChip(
                    label = "双速子技能",
                    count = pack.skills.size,
                    selected = innerTab == PackInspectorInnerTab.Skills,
                ) { innerTab = PackInspectorInnerTab.Skills }
                AnimatedFilterChip(
                    label = "总纲",
                    count = null,
                    selected = innerTab == PackInspectorInnerTab.Prompt,
                ) { innerTab = PackInspectorInnerTab.Prompt }
                if (pack.qualityBarMd.isNotBlank()) {
                    AnimatedFilterChip(
                        label = "质量红线",
                        count = null,
                        selected = innerTab == PackInspectorInnerTab.Quality,
                    ) { innerTab = PackInspectorInnerTab.Quality }
                }
            }
            AnimatedContent(
                targetState = innerTab,
                transitionSpec = { fadeIn(tween(150)) togetherWith fadeOut(tween(110)) },
                label = "pack-inspector-inner-tab",
            ) { currentInnerTab ->
                when (currentInnerTab) {
                    PackInspectorInnerTab.Skills -> {
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            pack.skills.forEach { skill ->
                                val open = expandedSkill == skill.id
                                val isMain = pack.mainSkills.contains(skill.id)
                                val isFork = pack.forkSkills.contains(skill.id)
                                Column(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(12.dp))
                                        .background(colors.card)
                                        .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                                        .clickable {
                                            haptics.tick()
                                            expandedSkill = if (open) "" else skill.id
                                        }
                                        .padding(12.dp),
                                ) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    ) {
                                        Text(
                                            text = skill.id,
                                            color = colors.foreground,
                                            fontSize = 13.sp,
                                            fontWeight = FontWeight.Medium,
                                            fontFamily = FontFamily.Monospace,
                                            modifier = Modifier.weight(1f),
                                        )
                                        if (isMain || isFork) {
                                            Text(
                                                text = if (isMain) "主窗轻" else "Fork 重",
                                                color = if (isMain) colors.statusRunning else colors.brandBright,
                                                fontSize = 10.5.sp,
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(5.dp))
                                                    .background(colors.muted)
                                                    .padding(horizontal = 6.dp, vertical = 2.dp),
                                            )
                                        }
                                    }
                                    if (skill.description.isNotBlank()) {
                                        Text(
                                            text = skill.description,
                                            color = colors.mutedForeground,
                                            fontSize = 12.sp,
                                            lineHeight = 17.sp,
                                            modifier = Modifier.padding(top = 4.dp),
                                        )
                                    }
                                    AnimatedVisibility(
                                        visible = open && skill.body.isNotBlank(),
                                        enter = expandVertically(tween(180)) + fadeIn(tween(150)),
                                        exit = shrinkVertically(tween(140)) + fadeOut(tween(100)),
                                    ) {
                                        Box(
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .padding(top = 8.dp)
                                                .clip(RoundedCornerShape(8.dp))
                                                .background(colors.background)
                                                .border(1.dp, colors.border.copy(alpha = 0.7f), RoundedCornerShape(8.dp))
                                                .padding(10.dp),
                                        ) {
                                            SelectionContainer {
                                                MarkdownText(
                                                    text = skill.body,
                                                    color = colors.foreground,
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    PackInspectorInnerTab.Prompt -> {
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(12.dp))
                                .background(colors.card)
                                .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                                .padding(12.dp),
                        ) {
                            SelectionContainer {
                                MarkdownText(
                                    text = pack.promptMd.ifBlank { "(暂无 PROMPT.md)" },
                                    color = colors.foreground,
                                    roomy = true,
                                )
                            }
                        }
                    }
                    PackInspectorInnerTab.Quality -> {
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(12.dp))
                                .background(colors.card)
                                .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                                .padding(12.dp),
                        ) {
                            SelectionContainer {
                                MarkdownText(
                                    text = pack.qualityBarMd.ifBlank { "(暂无 QUALITY_BAR.md)" },
                                    color = colors.foreground,
                                    roomy = true,
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}
