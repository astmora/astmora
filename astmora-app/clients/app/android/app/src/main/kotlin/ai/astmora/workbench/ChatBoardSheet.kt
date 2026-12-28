package ai.astmora.workbench

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.painterResource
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
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import java.util.Locale

private enum class BoardDialogTab(val label: String) {
    Attention("注意力"),
    Dag("DAG"),
    Timeline("时间线"),
}

private fun normalizeBoardSession(agentId: String, sessionId: String): String =
    normalizeSessionId(agentId, sessionId)

private fun formatShortClock(iso: String): String =
    formatLocalShortClock(iso)

private fun formatBoardTokens(tokens: Long): String =
    if (tokens >= 1000L) String.format(Locale.US, "%.1fk", tokens / 1000.0) else tokens.toString()

private fun groupDagLayers(nodes: List<DagNodeItem>): List<List<DagNodeItem>> {
    val byId = nodes.associateBy { it.id }
    val depths = mutableMapOf<String, Int>()
    val visiting = mutableSetOf<String>()

    fun depthOf(id: String): Int {
        depths[id]?.let { return it }
        if (!visiting.add(id)) return 0
        var d = 0
        val node = byId[id]
        if (node != null) {
            for (dep in node.dependsOn) {
                if (byId.containsKey(dep)) {
                    d = maxOf(d, depthOf(dep) + 1)
                }
            }
        }
        visiting.remove(id)
        depths[id] = d
        return d
    }

    var maxLayer = 0
    for (n in nodes) maxLayer = maxOf(maxLayer, depthOf(n.id))
    val layers = MutableList(maxLayer + 1) { mutableListOf<DagNodeItem>() }
    for (n in nodes) layers[depthOf(n.id)].add(n)
    return layers.filter { it.isNotEmpty() }
}

@Composable
internal fun ChatBoardPillStrip(
    board: BoardSnapshotData?,
    agentId: String,
    sessionId: String,
    isMainSession: Boolean,
    telemetry: SessionContextTelemetry? = null,
    onOpen: () -> Unit,
) {
    val normSid = normalizeBoardSession(agentId, sessionId)
    val currentWin = board?.windows?.firstOrNull {
        it.agentId == agentId && normalizeBoardSession(it.agentId, it.sessionId) == normSid
    }
    val focus = currentWin?.currentFocus
    val stackLen = currentWin?.deferredStack?.size ?: 0
    val activeDags = if (isMainSession) board?.counts?.activeDags ?: 0 else 0
    val schedules = if (isMainSession) board?.counts?.upcomingSchedules ?: 0 else 0
    val pct = telemetry?.watermarkPct ?: 0
    val showTelemetryBadge = telemetry != null && telemetry.estimatedTokens > 0L && (pct >= 50 || telemetry.softExceeded)
    if (focus == null && stackLen == 0 && activeDags == 0 && schedules == 0 && !showTelemetryBadge) return

    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(colors.chat),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(7.dp),
            modifier = Modifier
                .fillMaxWidth()
                .bouncyClickable(pressedScale = 0.99f) {
                    haptics.tick()
                    onOpen()
                }
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = 14.dp, vertical = 6.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(6.dp)
                    .clip(CircleShape)
                    .background(if (focus != null) colors.statusRunning else colors.mutedForeground),
            )
            Text(
                text = if (focus != null) "正在做：${focus.title}" else "当前空闲",
                color = colors.foreground,
                fontSize = 12.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (stackLen > 0) {
                BoardCountPill("暂挂 $stackLen", colors.destructive)
            }
            if (activeDags > 0) {
                BoardCountPill("DAG $activeDags", colors.brandBright)
            }
            if (schedules > 0) {
                BoardCountPill("定时 $schedules", colors.statusOnline)
            }
            if (showTelemetryBadge) {
                val ctxColor = when {
                    telemetry!!.hardExceeded || pct >= 85 -> colors.destructive
                    telemetry.softExceeded || pct >= 65 -> colors.statusWarning
                    else -> colors.brandBright
                }
                BoardCountPill("上下文 $pct%", ctxColor)
            }
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(0.6.dp)
                .background(colors.border.copy(alpha = 0.5f)),
        )
    }
}

@Composable
private fun BoardCountPill(
    label: String,
    accent: Color,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .clip(RoundedCornerShape(999.dp))
            .background(accent.copy(alpha = 0.14f))
            .border(1.dp, accent.copy(alpha = 0.35f), RoundedCornerShape(999.dp))
            .padding(horizontal = 7.dp, vertical = 2.dp),
    ) {
        Text(
            text = label,
            color = accent,
            fontSize = 10.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
        )
    }
}

@Composable
private fun BoardContextWatermarkCard(
    telemetry: SessionContextTelemetry?,
) {
    val colors = LocalWorkbenchColors.current
    val pct = telemetry?.watermarkPct ?: 0
    val animatedFraction by animateFloatAsState(
        targetValue = (pct / 100f).coerceIn(0.02f, 1f),
        animationSpec = spring(stiffness = Spring.StiffnessMediumLow),
        label = "board-watermark-bar",
    )
    val barColor = when {
        telemetry?.hardExceeded == true || pct >= 85 -> colors.destructive
        telemetry?.softExceeded == true || pct >= 65 -> colors.statusWarning
        else -> colors.brandBright
    }
    Column(
        verticalArrangement = Arrangement.spacedBy(5.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(colors.card)
            .border(1.dp, colors.border, RoundedCornerShape(12.dp))
            .padding(10.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Text(
                text = "上下文水位",
                color = colors.mutedForeground,
                fontSize = 11.5.sp,
                fontWeight = FontWeight.Medium,
            )
            Text(
                text = if (telemetry != null) {
                    "${formatBoardTokens(telemetry.estimatedTokens)} / ${formatBoardTokens(telemetry.maxTokens)} · $pct%"
                } else {
                    "读取中…"
                },
                color = if (telemetry?.softExceeded == true || pct >= 65) barColor else colors.foreground,
                fontSize = 11.sp,
                fontFamily = FontFamily.Monospace,
                fontWeight = FontWeight.SemiBold,
            )
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(5.dp)
                .clip(RoundedCornerShape(999.dp))
                .background(colors.muted),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxWidth(animatedFraction)
                    .height(5.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(barColor),
            )
        }
        if (telemetry != null) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState()),
            ) {
                Text(
                    text = "消息 ${telemetry.messageCount} · 工具 ${telemetry.toolCount}",
                    color = colors.mutedForeground,
                    fontSize = 10.5.sp,
                )
                if (telemetry.hotMemoryTokens > 0L) {
                    Text(
                        text = "热记忆 ${formatBoardTokens(telemetry.hotMemoryTokens)}",
                        color = colors.mutedForeground,
                        fontSize = 10.5.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
                if (telemetry.prunedSavedTokens > 0L) {
                    Text(
                        text = "已省 ${formatBoardTokens(telemetry.prunedSavedTokens)}",
                        color = colors.statusOnline,
                        fontSize = 10.5.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
            }
        }
    }
}

@Composable
internal fun ChatBoardDialog(
    agentId: String,
    sessionId: String,
    isMainSession: Boolean,
    board: BoardSnapshotData?,
    telemetry: SessionContextTelemetry? = null,
    onRefresh: () -> Unit,
    onCancelSchedule: (String) -> Unit = {},
    onOpenWindow: (String, String) -> Unit,
    onDismiss: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val normSid = normalizeBoardSession(agentId, sessionId)
    val availableTabs = if (isMainSession) {
        listOf(BoardDialogTab.Attention, BoardDialogTab.Dag, BoardDialogTab.Timeline)
    } else {
        listOf(BoardDialogTab.Attention)
    }
    var activeTab by remember(isMainSession) { mutableStateOf(BoardDialogTab.Attention) }
    var showArchived by remember { mutableStateOf(false) }
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }

    LaunchedEffect(activeTab) {
        if (activeTab == BoardDialogTab.Timeline) {
            while (true) {
                nowMs = System.currentTimeMillis()
                delay(15_000L)
            }
        }
    }

    val currentWindow = board?.windows?.firstOrNull {
        it.agentId == agentId && normalizeBoardSession(it.agentId, it.sessionId) == normSid
    }
    val otherBusyWindows = board?.windows.orEmpty().filter {
        it.agentId == agentId &&
            normalizeBoardSession(it.agentId, it.sessionId) != normSid &&
            (it.currentFocus != null || it.deferredStack.isNotEmpty() || it.running)
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth(0.95f)
                .heightIn(max = 700.dp)
                .clip(RoundedCornerShape(16.dp))
                .background(colors.popover)
                .border(1.dp, colors.border, RoundedCornerShape(16.dp))
                .padding(14.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = if (isMainSession) "窗口看板 · DAG · 时间线" else "窗口注意力",
                        color = colors.foreground,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "$agentId / $normSid",
                        color = colors.mutedForeground,
                        fontSize = 11.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
                BoardMiniToggle(label = "刷新", selected = false, onClick = onRefresh)
                BoardCloseIconButton(onClick = onDismiss)
            }

            if (availableTabs.size > 1) {
                Spacer(Modifier.height(10.dp))
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    availableTabs.forEach { tab ->
                        val countSuffix = when (tab) {
                            BoardDialogTab.Attention -> {
                                val n = (if (currentWindow?.currentFocus != null) 1 else 0) +
                                    (currentWindow?.deferredStack?.size ?: 0)
                                if (n > 0) " $n" else ""
                            }
                            BoardDialogTab.Dag -> {
                                val n = board?.counts?.activeDags ?: 0
                                if (n > 0) " $n" else ""
                            }
                            BoardDialogTab.Timeline -> {
                                val n = board?.counts?.upcomingSchedules ?: 0
                                if (n > 0) " $n" else ""
                            }
                        }
                        BoardMiniToggle(
                            label = "${tab.label}$countSuffix",
                            selected = activeTab == tab,
                            onClick = { activeTab = tab },
                        )
                    }
                }
            }

            Spacer(Modifier.height(10.dp))

            AnimatedContent(
                targetState = activeTab,
                transitionSpec = { fadeIn(tween(150)) togetherWith fadeOut(tween(110)) },
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f, fill = false),
                label = "chat-board-tab",
            ) { currentTab ->
                Column(
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .verticalScroll(rememberScrollState()),
                ) {
                    when (currentTab) {
                        BoardDialogTab.Attention -> {
                            BoardContextWatermarkCard(telemetry = telemetry)

                            val focus = currentWindow?.currentFocus
                            val stack = currentWindow?.deferredStack.orEmpty()

                            Column(
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(12.dp))
                                    .background(colors.card)
                                    .border(
                                        1.dp,
                                        if (focus != null) colors.statusRunning.copy(alpha = 0.45f) else colors.border,
                                        RoundedCornerShape(12.dp),
                                    )
                                    .padding(10.dp),
                            ) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Text(
                                        text = if (focus != null) "正在做" else "当前空闲",
                                        color = if (focus != null) colors.statusRunning else colors.mutedForeground,
                                        fontSize = 11.5.sp,
                                        fontWeight = FontWeight.SemiBold,
                                    )
                                    if (focus != null && focus.startedAt.isNotBlank()) {
                                        Text(
                                            text = "始于 ${formatShortClock(focus.startedAt)}",
                                            color = colors.mutedForeground,
                                            fontSize = 10.5.sp,
                                            fontFamily = FontFamily.Monospace,
                                        )
                                    }
                                }
                                Text(
                                    text = focus?.title ?: "当前空闲（智能体执行任务前会自动设置焦点，结束后清空）",
                                    color = if (focus != null) colors.foreground else colors.mutedForeground,
                                    fontSize = 13.sp,
                                    fontWeight = if (focus != null) FontWeight.Medium else FontWeight.Normal,
                                )
                                if (focus != null && focus.detail.isNotBlank()) {
                                    Text(
                                        text = focus.detail,
                                        color = colors.mutedForeground,
                                        fontSize = 11.5.sp,
                                        lineHeight = 16.sp,
                                    )
                                }

                                if (stack.isNotEmpty()) {
                                    Spacer(Modifier.height(4.dp))
                                    Text(
                                        text = "中断挂起栈（LIFO · ${stack.size}）",
                                        color = colors.destructive,
                                        fontSize = 11.sp,
                                        fontWeight = FontWeight.Medium,
                                    )
                                    stack.asReversed().forEachIndexed { idx, item ->
                                        Row(
                                            verticalAlignment = Alignment.Top,
                                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .clip(RoundedCornerShape(8.dp))
                                                .background(colors.background)
                                                .padding(horizontal = 8.dp, vertical = 6.dp),
                                        ) {
                                            Text(
                                                text = if (idx == 0) "栈顶" else "#${idx + 1}",
                                                color = if (idx == 0) colors.destructive else colors.mutedForeground,
                                                fontSize = 10.sp,
                                                fontFamily = FontFamily.Monospace,
                                                modifier = Modifier.padding(top = 2.dp),
                                            )
                                            Column(modifier = Modifier.weight(1f)) {
                                                Text(
                                                    text = item.title,
                                                    color = colors.foreground,
                                                    fontSize = 12.sp,
                                                )
                                                if (item.switchedAt.isNotBlank()) {
                                                    Text(
                                                        text = "挂起于 ${formatShortClock(item.switchedAt)}",
                                                        color = colors.extraMuted,
                                                        fontSize = 10.sp,
                                                        fontFamily = FontFamily.Monospace,
                                                    )
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            if (isMainSession && otherBusyWindows.isNotEmpty()) {
                                BoardSectionHeader("本助手其他活跃窗口", otherBusyWindows.size, colors.mutedForeground)
                                otherBusyWindows.forEach { win ->
                                    BoardWindowSummaryRow(win = win, showAgentName = false, onOpenWindow = onOpenWindow)
                                }
                            }
                        }

                        BoardDialogTab.Dag -> {
                            val activeDags = board?.activeDags.orEmpty()
                            val archivedDags = board?.archivedDags.orEmpty()
                            if (activeDags.isEmpty()) {
                                Text(
                                    text = "暂无进行中的 DAG（由主会话编排时自动生成，结束后自动归档）",
                                    color = colors.mutedForeground,
                                    fontSize = 12.sp,
                                    modifier = Modifier.padding(vertical = 12.dp),
                                )
                            } else {
                                activeDags.forEach { dag ->
                                    DagMobileCard(
                                        dag = dag,
                                        archived = false,
                                        showOwner = false,
                                        onOpenWindow = onOpenWindow,
                                    )
                                }
                            }
                            if (archivedDags.isNotEmpty()) {
                                val archivedChevron by animateFloatAsState(
                                    targetValue = if (showArchived) 90f else 0f,
                                    animationSpec = spring(stiffness = Spring.StiffnessMedium),
                                    label = "board-archived-chevron",
                                )
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(6.dp))
                                        .bouncyClickable(pressedScale = 0.96f) { showArchived = !showArchived }
                                        .padding(horizontal = 4.dp, vertical = 4.dp),
                                ) {
                                    Icon(
                                        painter = painterResource(R.drawable.ic_lucide_chevron_right),
                                        contentDescription = null,
                                        tint = colors.mutedForeground,
                                        modifier = Modifier
                                            .size(12.dp)
                                            .graphicsLayer { rotationZ = archivedChevron },
                                    )
                                    Text(
                                        text = "已归档 DAG (${archivedDags.size})",
                                        color = colors.mutedForeground,
                                        fontSize = 12.sp,
                                        fontWeight = FontWeight.Medium,
                                    )
                                }
                                AnimatedVisibility(
                                    visible = showArchived,
                                    enter = expandVertically(tween(180)) + fadeIn(tween(150)),
                                    exit = shrinkVertically(tween(140)) + fadeOut(tween(100)),
                                ) {
                                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                        archivedDags.forEach { dag ->
                                            DagMobileCard(
                                                dag = dag,
                                                archived = true,
                                                showOwner = false,
                                                onOpenWindow = onOpenWindow,
                                            )
                                        }
                                    }
                                }
                            }
                        }

                        BoardDialogTab.Timeline -> {
                            val schedules = board?.schedules.orEmpty()
                            BoardSchedulesList(
                                schedules = schedules,
                                nowMs = nowMs,
                                showAgent = false,
                                onCancelSchedule = onCancelSchedule,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
internal fun GlobalBoardDialog(
    onOpenWindow: (String, String) -> Unit,
    onDismiss: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    var board by remember { mutableStateOf<BoardSnapshotData?>(null) }
    var loading by remember { mutableStateOf(true) }
    var error by remember { mutableStateOf("") }
    var activeTab by remember { mutableStateOf(BoardDialogTab.Attention) }
    var showArchived by remember { mutableStateOf(false) }
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }

    fun reload() {
        scope.launch {
            loading = true
            WorkbenchApi.getBoardSnapshot(agent = "").fold(
                onSuccess = {
                    board = it
                    error = ""
                },
                onFailure = { error = it.message ?: "全局看板读取失败" },
            )
            loading = false
        }
    }

    LaunchedEffect(Unit) { reload() }

    LaunchedEffect(activeTab) {
        if (activeTab == BoardDialogTab.Timeline) {
            while (true) {
                nowMs = System.currentTimeMillis()
                delay(15_000L)
            }
        }
    }

    val counts = board?.counts ?: BoardCountsData()
    val busyWindows = board?.windows.orEmpty().filter {
        it.currentFocus != null || it.deferredStack.isNotEmpty() || it.running
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth(0.95f)
                .heightIn(max = 720.dp)
                .clip(RoundedCornerShape(16.dp))
                .background(colors.popover)
                .border(1.dp, colors.border, RoundedCornerShape(16.dp))
                .padding(14.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = "全局实时看板",
                        color = colors.foreground,
                        fontSize = 15.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "全工作台运行窗口 · 活跃 DAG · 待发定时",
                        color = colors.mutedForeground,
                        fontSize = 11.sp,
                    )
                }
                BoardMiniToggle(label = if (loading) "…" else "刷新", selected = false, onClick = ::reload)
                BoardCloseIconButton(onClick = onDismiss)
            }

            Spacer(Modifier.height(10.dp))

            // Metrics strip
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                GlobalMetricTile(
                    label = "活跃窗口",
                    value = counts.busyWindows,
                    accent = colors.statusRunning,
                    selected = activeTab == BoardDialogTab.Attention,
                    modifier = Modifier.weight(1f),
                    onClick = { activeTab = BoardDialogTab.Attention },
                )
                GlobalMetricTile(
                    label = "暂挂",
                    value = counts.suspendedTotal,
                    accent = colors.destructive,
                    selected = false,
                    modifier = Modifier.weight(1f),
                    onClick = { activeTab = BoardDialogTab.Attention },
                )
                GlobalMetricTile(
                    label = "DAG",
                    value = counts.activeDags,
                    accent = colors.brandBright,
                    selected = activeTab == BoardDialogTab.Dag,
                    modifier = Modifier.weight(1f),
                    onClick = { activeTab = BoardDialogTab.Dag },
                )
                GlobalMetricTile(
                    label = "定时",
                    value = counts.upcomingSchedules,
                    accent = colors.statusOnline,
                    selected = activeTab == BoardDialogTab.Timeline,
                    modifier = Modifier.weight(1f),
                    onClick = { activeTab = BoardDialogTab.Timeline },
                )
            }

            Spacer(Modifier.height(10.dp))

            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                BoardMiniToggle(
                    label = "窗口 ${busyWindows.size}",
                    selected = activeTab == BoardDialogTab.Attention,
                    onClick = { activeTab = BoardDialogTab.Attention },
                )
                BoardMiniToggle(
                    label = "DAG ${counts.activeDags}",
                    selected = activeTab == BoardDialogTab.Dag,
                    onClick = { activeTab = BoardDialogTab.Dag },
                )
                BoardMiniToggle(
                    label = "时间线 ${counts.upcomingSchedules}",
                    selected = activeTab == BoardDialogTab.Timeline,
                    onClick = { activeTab = BoardDialogTab.Timeline },
                )
            }

            Spacer(Modifier.height(10.dp))

            if (loading && board == null) {
                ShimmerSkeletonRows(count = 4, chatMode = false)
            } else {
                AnimatedContent(
                    targetState = activeTab,
                    transitionSpec = { fadeIn(tween(150)) togetherWith fadeOut(tween(110)) },
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f, fill = false),
                    label = "global-board-tab",
                ) { currentTab ->
                    Column(
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .verticalScroll(rememberScrollState()),
                    ) {
                        if (error.isNotBlank()) {
                            Text(error, color = colors.destructive, fontSize = 12.sp)
                        }
                        when (currentTab) {
                            BoardDialogTab.Attention -> {
                                if (busyWindows.isEmpty()) {
                                    Text(
                                        text = "当前全部智能体均处于空闲待命状态。",
                                        color = colors.mutedForeground,
                                        fontSize = 12.5.sp,
                                        modifier = Modifier.padding(vertical = 12.dp),
                                    )
                                } else {
                                    busyWindows.forEach { win ->
                                        BoardWindowSummaryRow(
                                            win = win,
                                            showAgentName = true,
                                            onOpenWindow = { aId, sId ->
                                                onDismiss()
                                                onOpenWindow(aId, sId)
                                            },
                                        )
                                    }
                                }
                            }
                            BoardDialogTab.Dag -> {
                                val activeDags = board?.activeDags.orEmpty()
                                val archivedDags = board?.archivedDags.orEmpty()
                                if (activeDags.isEmpty()) {
                                    Text(
                                        text = "暂无进行中的全局 DAG。",
                                        color = colors.mutedForeground,
                                        fontSize = 12.5.sp,
                                        modifier = Modifier.padding(vertical = 12.dp),
                                    )
                                } else {
                                    activeDags.forEach { dag ->
                                        DagMobileCard(
                                            dag = dag,
                                            archived = false,
                                            showOwner = true,
                                            onOpenWindow = { aId, sId ->
                                                onDismiss()
                                                onOpenWindow(aId, sId)
                                            },
                                        )
                                    }
                                }
                                if (archivedDags.isNotEmpty()) {
                                    val archivedChevron by animateFloatAsState(
                                        targetValue = if (showArchived) 90f else 0f,
                                        animationSpec = spring(stiffness = Spring.StiffnessMedium),
                                        label = "global-archived-chevron",
                                    )
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(6.dp))
                                            .bouncyClickable(pressedScale = 0.96f) { showArchived = !showArchived }
                                            .padding(horizontal = 4.dp, vertical = 4.dp),
                                    ) {
                                        Icon(
                                            painter = painterResource(R.drawable.ic_lucide_chevron_right),
                                            contentDescription = null,
                                            tint = colors.mutedForeground,
                                            modifier = Modifier
                                                .size(12.dp)
                                                .graphicsLayer { rotationZ = archivedChevron },
                                        )
                                        Text(
                                            text = "已归档 DAG (${archivedDags.size})",
                                            color = colors.mutedForeground,
                                            fontSize = 12.sp,
                                            fontWeight = FontWeight.Medium,
                                        )
                                    }
                                    AnimatedVisibility(
                                        visible = showArchived,
                                        enter = expandVertically(tween(180)) + fadeIn(tween(150)),
                                        exit = shrinkVertically(tween(140)) + fadeOut(tween(100)),
                                    ) {
                                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                            archivedDags.forEach { dag ->
                                                DagMobileCard(
                                                    dag = dag,
                                                    archived = true,
                                                    showOwner = true,
                                                    onOpenWindow = { aId, sId ->
                                                        onDismiss()
                                                        onOpenWindow(aId, sId)
                                                    },
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                            BoardDialogTab.Timeline -> {
                                BoardSchedulesList(
                                    schedules = board?.schedules.orEmpty(),
                                    nowMs = nowMs,
                                    showAgent = true,
                                    onCancelSchedule = { id ->
                                        scope.launch {
                                            WorkbenchApi.cancelSchedule(id).onSuccess { reload() }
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

@Composable
private fun BoardCloseIconButton(onClick: () -> Unit) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(28.dp)
            .clip(CircleShape)
            .background(colors.card)
            .border(1.dp, colors.border, CircleShape)
            .bouncyClickable(pressedScale = 0.88f) {
                haptics.tick()
                onClick()
            },
    ) {
        Icon(
            imageVector = Icons.Filled.Close,
            contentDescription = "关闭",
            tint = colors.mutedForeground,
            modifier = Modifier.size(14.dp),
        )
    }
}

@Composable
private fun GlobalMetricTile(
    label: String,
    value: Int,
    accent: Color,
    selected: Boolean = false,
    modifier: Modifier = Modifier,
    onClick: () -> Unit = {},
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val borderColor by animateColorAsState(
        targetValue = if (selected) accent.copy(alpha = 0.55f) else colors.border,
        animationSpec = tween(160),
        label = "board-metric-border",
    )
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        modifier = modifier
            .clip(RoundedCornerShape(10.dp))
            .background(if (selected) accent.copy(alpha = 0.08f) else colors.card)
            .border(1.dp, borderColor, RoundedCornerShape(10.dp))
            .bouncyClickable(pressedScale = 0.95f) {
                haptics.tick()
                onClick()
            }
            .padding(vertical = 8.dp, horizontal = 6.dp),
    ) {
        Text(
            text = "$value",
            color = if (value > 0) accent else colors.mutedForeground,
            fontSize = 16.sp,
            fontWeight = FontWeight.SemiBold,
            fontFamily = FontFamily.Monospace,
        )
        Text(
            text = label,
            color = colors.mutedForeground,
            fontSize = 10.5.sp,
            maxLines = 1,
        )
    }
}

@Composable
private fun BoardWindowSummaryRow(
    win: WindowAttentionItem,
    showAgentName: Boolean,
    onOpenWindow: (String, String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(10.dp))
            .background(colors.card)
            .border(1.dp, colors.border, RoundedCornerShape(10.dp))
            .bouncyClickable(pressedScale = 0.98f) {
                haptics.tick()
                onOpenWindow(win.agentId, win.sessionId)
            }
            .padding(10.dp),
    ) {
        Box(
            modifier = Modifier
                .size(7.dp)
                .clip(CircleShape)
                .background(if (win.running || win.currentFocus != null) colors.statusRunning else colors.mutedForeground),
        )
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = win.currentFocus?.title ?: win.goal.ifBlank { "运行中" },
                color = colors.foreground,
                fontSize = 12.5.sp,
                fontWeight = FontWeight.Medium,
            )
            Text(
                text = if (showAgentName) "${win.agentName} · ${win.sessionId}" else win.sessionId,
                color = colors.mutedForeground,
                fontSize = 10.5.sp,
                fontFamily = FontFamily.Monospace,
            )
        }
        if (win.deferredStack.isNotEmpty()) {
            BoardCountPill("栈 ${win.deferredStack.size}", colors.destructive)
        }
    }
}

@Composable
private fun BoardSchedulesList(
    schedules: List<BoardScheduleItem>,
    nowMs: Long,
    showAgent: Boolean,
    onCancelSchedule: (String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    var confirmingId by remember { mutableStateOf("") }
    if (schedules.isEmpty()) {
        Text(
            text = "暂无待触发的定时任务",
            color = colors.mutedForeground,
            fontSize = 12.sp,
            modifier = Modifier.padding(vertical = 12.dp),
        )
        return
    }
    schedules.forEachIndexed { idx, s ->
        val localTime = formatLocalShortDateTime(s.nextFireAt).ifBlank { s.nextFireAt.take(16) }
        val countdown = formatScheduleCountdown(s.nextFireAt, nowMs)
        val confirming = confirmingId == s.id
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.Top,
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(10.dp))
                .background(colors.card)
                .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                .padding(10.dp),
        ) {
            Box(
                modifier = Modifier
                    .padding(top = 5.dp)
                    .size(8.dp)
                    .clip(CircleShape)
                    .background(if (idx == 0) colors.statusOnline else colors.mutedForeground),
            )
            Column(modifier = Modifier.weight(1f)) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = localTime,
                        color = colors.statusOnline,
                        fontSize = 11.sp,
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.SemiBold,
                    )
                    if (countdown.isNotBlank()) {
                        BoardCountPill(countdown, colors.statusOnline)
                    }
                    Text(
                        text = s.cron.ifBlank { "一次" },
                        color = colors.mutedForeground,
                        fontSize = 10.5.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
                if (showAgent && s.agentId.isNotBlank()) {
                    Text(
                        text = s.agentId,
                        color = colors.extraMuted,
                        fontSize = 10.5.sp,
                        fontFamily = FontFamily.Monospace,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                }
                Spacer(Modifier.height(3.dp))
                Text(
                    text = s.content,
                    color = colors.foreground,
                    fontSize = 12.5.sp,
                    lineHeight = 18.sp,
                )
            }
            AnimatedContent(
                targetState = confirming,
                transitionSpec = { fadeIn(tween(130)) togetherWith fadeOut(tween(100)) },
                label = "schedule-cancel-confirm",
            ) { isConfirm ->
                if (isConfirm) {
                    Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text(
                            text = "算了",
                            color = colors.mutedForeground,
                            fontSize = 11.sp,
                            modifier = Modifier
                                .clip(RoundedCornerShape(6.dp))
                                .background(colors.muted)
                                .bouncyClickable(pressedScale = 0.94f) {
                                    haptics.tick()
                                    confirmingId = ""
                                }
                                .padding(horizontal = 6.dp, vertical = 3.dp),
                        )
                        Text(
                            text = "确认取消",
                            color = colors.destructive,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.SemiBold,
                            modifier = Modifier
                                .clip(RoundedCornerShape(6.dp))
                                .background(colors.destructive.copy(alpha = 0.14f))
                                .bouncyClickable(pressedScale = 0.94f) {
                                    haptics.reject()
                                    confirmingId = ""
                                    onCancelSchedule(s.id)
                                }
                                .padding(horizontal = 7.dp, vertical = 3.dp),
                        )
                    }
                } else {
                    Text(
                        text = "取消",
                        color = colors.mutedForeground,
                        fontSize = 11.sp,
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .background(colors.muted)
                            .bouncyClickable(pressedScale = 0.94f) {
                                haptics.tick()
                                confirmingId = s.id
                            }
                            .padding(horizontal = 7.dp, vertical = 3.dp),
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun DagMobileCard(
    dag: BoardDagItem,
    archived: Boolean,
    showOwner: Boolean,
    onOpenWindow: (String, String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val layers = remember(dag.nodes) { groupDagLayers(dag.nodes) }
    val doneCount = dag.nodes.count { it.status == "completed" }
    val nodeTitleById = remember(dag.nodes) { dag.nodes.associate { it.id to it.title } }
    var expandedNodeId by remember(dag.id) { mutableStateOf("") }

    Column(
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(colors.card)
            .border(1.dp, colors.border, RoundedCornerShape(12.dp))
            .padding(10.dp),
    ) {
        Column(modifier = Modifier.fillMaxWidth()) {
            Text(
                text = "${dag.title} ($doneCount/${dag.nodes.size})",
                color = colors.foreground,
                fontSize = 13.sp,
                fontWeight = FontWeight.SemiBold,
            )
            val dagFraction by animateFloatAsState(
                targetValue = if (dag.nodes.isEmpty()) 0f else (doneCount.toFloat() / dag.nodes.size.toFloat()).coerceIn(0f, 1f),
                animationSpec = spring(stiffness = Spring.StiffnessMediumLow),
                label = "dag-progress-bar",
            )
            if (dag.nodes.isNotEmpty()) {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = 5.dp)
                        .height(3.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.muted),
                ) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth(dagFraction.coerceAtLeast(if (doneCount > 0) 0.04f else 0f))
                            .height(3.dp)
                            .clip(RoundedCornerShape(999.dp))
                            .background(if (doneCount == dag.nodes.size) colors.statusOnline else colors.brandBright),
                    )
                }
            }
            val meta = buildList {
                if (showOwner && dag.ownerAgentId.isNotBlank()) add(dag.ownerAgentId)
                if (archived) {
                    add("已归档 ${formatShortClock(dag.archivedAt)}")
                } else {
                    add(dag.id)
                }
            }.joinToString(" · ")
            Text(
                text = meta,
                color = colors.mutedForeground,
                fontSize = 10.5.sp,
                fontFamily = FontFamily.Monospace,
            )
            if (dag.detail.isNotBlank()) {
                Text(
                    text = dag.detail,
                    color = colors.mutedForeground,
                    fontSize = 11.5.sp,
                    modifier = Modifier.padding(top = 3.dp),
                )
            }
        }

        layers.forEachIndexed { layerIdx, stage ->
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(
                    text = if (layerIdx == 0) "Stage 1" else "↓ Stage ${layerIdx + 1}",
                    color = colors.mutedForeground,
                    fontSize = 10.5.sp,
                    fontFamily = FontFamily.Monospace,
                    fontWeight = FontWeight.Medium,
                )
                if (stage.size > 1) {
                    BoardCountPill("${stage.size} 个并行", colors.brandBright)
                }
            }
            Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                stage.forEach { node ->
                    val statusColor = when (node.status) {
                        "running" -> colors.statusRunning
                        "completed" -> colors.statusOnline
                        "failed" -> colors.destructive
                        "ready" -> colors.brandBright
                        else -> colors.mutedForeground
                    }
                    val statusLabel = when (node.status) {
                        "running" -> "进行中"
                        "completed" -> "已完成"
                        "failed" -> "失败"
                        "ready" -> "就绪"
                        "cancelled" -> "已取消"
                        else -> "待上游"
                    }
                    val hasDetails = node.detail.isNotBlank() || node.resultSummary.isNotBlank()
                    val isExpanded = expandedNodeId == node.id
                    Column(
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(8.dp))
                            .background(colors.background)
                            .border(1.dp, statusColor.copy(alpha = 0.35f), RoundedCornerShape(8.dp))
                            .clickable(enabled = hasDetails) {
                                expandedNodeId = if (isExpanded) "" else node.id
                            }
                            .padding(8.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            if (node.status == "running") {
                                CircularProgressIndicator(
                                    color = statusColor,
                                    strokeWidth = 1.5.dp,
                                    modifier = Modifier.size(11.dp),
                                )
                            } else {
                                Box(
                                    modifier = Modifier
                                        .size(6.dp)
                                        .clip(CircleShape)
                                        .background(statusColor),
                                )
                            }
                            Text(
                                text = node.title,
                                color = colors.foreground,
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Medium,
                                modifier = Modifier.weight(1f),
                            )
                            Text(
                                text = statusLabel,
                                color = statusColor,
                                fontSize = 10.sp,
                                fontWeight = FontWeight.Medium,
                            )
                        }
                        if (node.dependsOn.isNotEmpty()) {
                            FlowRow(
                                horizontalArrangement = Arrangement.spacedBy(4.dp),
                                verticalArrangement = Arrangement.spacedBy(4.dp),
                            ) {
                                node.dependsOn.forEach { depId ->
                                    val depName = nodeTitleById[depId]?.take(16) ?: depId
                                    Text(
                                        text = "← $depName",
                                        color = colors.extraMuted,
                                        fontSize = 10.sp,
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(4.dp))
                                            .background(colors.muted)
                                            .padding(horizontal = 5.dp, vertical = 1.dp),
                                    )
                                }
                            }
                        }
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            if (node.windowSessionId.isNotBlank()) {
                                val targetAgent = node.windowAgentId.ifBlank { dag.ownerAgentId }
                                Text(
                                    text = "窗口 ${node.windowSessionId}",
                                    color = colors.brandBright,
                                    fontSize = 10.5.sp,
                                    fontFamily = FontFamily.Monospace,
                                    modifier = Modifier.clickable {
                                        onOpenWindow(targetAgent, node.windowSessionId)
                                    },
                                )
                            } else {
                                Text(
                                    text = "未分配窗口",
                                    color = colors.mutedForeground,
                                    fontSize = 10.sp,
                                )
                            }
                            if (node.startedAt.isNotBlank()) {
                                val endClock = formatShortClock(node.finishedAt)
                                val span = formatDurationSpan(node.startedAt, node.finishedAt)
                                Text(
                                    text = buildString {
                                        append(formatShortClock(node.startedAt))
                                        if (endClock.isNotBlank()) append("→").append(endClock)
                                        if (span.isNotBlank()) append(" (").append(span).append(')')
                                    },
                                    color = colors.mutedForeground,
                                    fontSize = 10.sp,
                                    fontFamily = FontFamily.Monospace,
                                )
                            }
                            Spacer(Modifier.weight(1f))
                            if (hasDetails) {
                                Text(
                                    text = if (isExpanded) "收起" else "详情",
                                    color = colors.brandBright,
                                    fontSize = 10.sp,
                                )
                            }
                        }
                        AnimatedVisibility(visible = isExpanded) {
                            Column(
                                verticalArrangement = Arrangement.spacedBy(4.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(top = 4.dp)
                                    .clip(RoundedCornerShape(6.dp))
                                    .background(colors.card)
                                    .padding(8.dp),
                            ) {
                                if (node.detail.isNotBlank()) {
                                    Text(
                                        text = node.detail,
                                        color = colors.mutedForeground,
                                        fontSize = 11.5.sp,
                                        lineHeight = 16.sp,
                                    )
                                }
                                if (node.resultSummary.isNotBlank()) {
                                    Text(
                                        text = "结果：${node.resultSummary}",
                                        color = colors.foreground,
                                        fontSize = 11.5.sp,
                                        lineHeight = 16.sp,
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

@Composable
private fun BoardMiniToggle(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(8.dp))
            .background(if (selected) colors.brandBright.copy(alpha = 0.16f) else colors.card)
            .border(
                1.dp,
                if (selected) colors.brandBright.copy(alpha = 0.45f) else colors.border,
                RoundedCornerShape(8.dp),
            )
            .clickable(onClick = onClick)
            .padding(horizontal = 9.dp, vertical = 5.dp),
    ) {
        Text(
            text = label,
            color = if (selected) colors.brandBright else colors.foreground,
            fontSize = 11.5.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
        )
    }
}

@Composable
private fun BoardSectionHeader(
    title: String,
    count: Int,
    accent: Color,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Text(
            text = title,
            color = accent,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.SemiBold,
        )
        Text(
            text = "$count",
            color = accent.copy(alpha = 0.8f),
            fontSize = 10.5.sp,
            fontFamily = FontFamily.Monospace,
        )
    }
}
