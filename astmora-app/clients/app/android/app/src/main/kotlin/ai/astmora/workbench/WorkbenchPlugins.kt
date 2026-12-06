package ai.astmora.workbench

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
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
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import java.util.Locale

private enum class PluginOriginFilter(val id: String, val label: String) {
    All("all", "全部"),
    Market("market", "市场"),
    Builtin("builtin", "内置"),
    Custom("custom", "自定义"),
    External("external", "外部"),
}

private enum class MarketSubTab(val label: String) {
    Plugins("插件"),
    Sops("SOP 技能包"),
    Blueprints("角色模板"),
}

private fun pluginOriginLabel(origin: String): String = when (origin.lowercase(Locale.ROOT)) {
    "market" -> "官方市场"
    "builtin" -> "工作台内置"
    "custom" -> "自定义"
    "external" -> "外部"
    else -> origin.ifBlank { "插件" }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun InstalledPluginsTabView(
    catalog: PluginsCatalogData?,
    loading: Boolean,
    error: String,
    onRetry: () -> Unit,
    onMutated: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()

    var query by remember { mutableStateOf("") }
    var originFilter by remember { mutableStateOf(PluginOriginFilter.All) }
    var busyIds by remember { mutableStateOf<Set<String>>(emptySet()) }
    var confirmRemoveId by remember { mutableStateOf("") }
    var actionFeedback by remember { mutableStateOf("") }
    var actionError by remember { mutableStateOf("") }

    LaunchedEffect(actionFeedback) {
        if (actionFeedback.isNotBlank()) {
            delay(2400)
            actionFeedback = ""
        }
    }

    val allPlugins = catalog?.plugins.orEmpty()
    val summary = catalog?.summary ?: PluginSummaryStats()
    val needle = query.trim().lowercase(Locale.ROOT)
    val filtered = remember(allPlugins, originFilter, needle) {
        allPlugins.filter { plugin ->
            val matchesOrigin = originFilter == PluginOriginFilter.All ||
                plugin.origin.equals(originFilter.id, ignoreCase = true)
            val matchesQuery = needle.isBlank() || listOf(
                plugin.id,
                plugin.name,
                plugin.category,
                plugin.description,
                plugin.summary,
                plugin.capabilities.joinToString(" "),
                plugin.tools.joinToString(" "),
            ).any { it.lowercase(Locale.ROOT).contains(needle) }
            matchesOrigin && matchesQuery
        }
    }

    Column(modifier = Modifier.fillMaxSize()) {
        if (catalog != null) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 6.dp),
            ) {
                PluginStatPill(
                    label = "总数",
                    value = summary.total,
                    accent = colors.foreground,
                    modifier = Modifier.weight(1f),
                )
                PluginStatPill(
                    label = "已启用",
                    value = summary.enabled,
                    accent = colors.brandBright,
                    modifier = Modifier.weight(1f),
                )
                PluginStatPill(
                    label = "在线",
                    value = summary.online,
                    accent = colors.statusOnline,
                    modifier = Modifier.weight(1f),
                )
                if (summary.attentionTotal > 0) {
                    PluginStatPill(
                        label = "异常",
                        value = summary.attentionTotal,
                        accent = colors.destructive,
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 4.dp),
        ) {
            SearchField(
                value = query,
                onValueChange = { query = it },
                placeholder = "搜索插件名称、ID、能力或工具",
                bordered = true,
                modifier = Modifier.fillMaxWidth(),
            )
        }

        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = 14.dp, vertical = 6.dp),
        ) {
            PluginOriginFilter.entries.forEach { origin ->
                val count = if (origin == PluginOriginFilter.All) {
                    allPlugins.size
                } else {
                    allPlugins.count { it.origin.equals(origin.id, ignoreCase = true) }
                }
                AnimatedFilterChip(
                    label = origin.label,
                    count = count,
                    selected = originFilter == origin,
                ) { originFilter = origin }
            }
        }

        AnimatedVisibility(visible = actionFeedback.isNotBlank()) {
            Text(
                text = actionFeedback,
                color = colors.statusOnline,
                fontSize = 12.sp,
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.statusOnline.copy(alpha = 0.10f))
                    .padding(horizontal = 14.dp, vertical = 6.dp),
            )
        }
        AnimatedVisibility(visible = actionError.isNotBlank()) {
            Text(
                text = actionError,
                color = colors.destructive,
                fontSize = 12.sp,
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.destructive.copy(alpha = 0.10f))
                    .padding(horizontal = 14.dp, vertical = 6.dp),
            )
        }

        LazyColumn(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
            contentPadding = PaddingValues(14.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            when {
                loading && catalog == null -> {
                    item(key = "plugins-shimmer") {
                        ShimmerSkeletonRows(count = 5, chatMode = false)
                    }
                }
                error.isNotBlank() && catalog == null -> {
                    item(key = "plugins-error") {
                        PluginFeedbackCard(
                            title = "插件列表加载失败",
                            subtitle = error,
                            actionLabel = "重试",
                            onAction = onRetry,
                        )
                    }
                }
                filtered.isEmpty() -> {
                    item(key = "plugins-empty") {
                        PluginFeedbackCard(
                            title = if (needle.isNotBlank()) "没有匹配的插件" else "暂无已安装插件",
                            subtitle = if (needle.isNotBlank()) "换个名称、分类或工具关键词试试。" else "可以前往「官方市场」一键安装官方插件。",
                        )
                    }
                }
                else -> {
                    items(filtered, key = { it.id }) { plugin ->
                        val isBusy = busyIds.contains(plugin.id)
                        val dotColor = when {
                            plugin.error.isNotBlank() || plugin.tone == "error" -> colors.destructive
                            plugin.connected || (plugin.enabled && plugin.tone == "online") -> colors.statusOnline
                            plugin.tone == "warning" || (plugin.enabled && !plugin.configured) -> colors.statusWarning
                            !plugin.enabled -> colors.extraMuted
                            else -> colors.brandBright
                        }
                        Column(
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(14.dp))
                                .background(colors.card)
                                .border(
                                    1.dp,
                                    if (plugin.enabled) colors.border else colors.border.copy(alpha = 0.7f),
                                    RoundedCornerShape(14.dp),
                                )
                                .padding(14.dp),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Box(
                                    modifier = Modifier
                                        .size(9.dp)
                                        .clip(CircleShape)
                                        .background(dotColor),
                                )
                                Column(modifier = Modifier.weight(1f)) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    ) {
                                        Text(
                                            text = plugin.name.ifBlank { plugin.id },
                                            color = colors.foreground,
                                            fontSize = 14.5.sp,
                                            fontWeight = FontWeight.Medium,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.weight(1f, fill = false),
                                        )
                                        if (plugin.version.isNotBlank()) {
                                            Text(
                                                text = "v${plugin.version}",
                                                color = colors.mutedForeground,
                                                fontSize = 10.5.sp,
                                                fontFamily = FontFamily.Monospace,
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(5.dp))
                                                    .background(colors.muted)
                                                    .padding(horizontal = 5.dp, vertical = 1.dp),
                                            )
                                        }
                                        Text(
                                            text = pluginOriginLabel(plugin.origin),
                                            color = colors.brandBright,
                                            fontSize = 10.sp,
                                            fontWeight = FontWeight.Medium,
                                            modifier = Modifier
                                                .clip(RoundedCornerShape(5.dp))
                                                .background(colors.brand.copy(alpha = 0.12f))
                                                .padding(horizontal = 6.dp, vertical = 1.dp),
                                        )
                                    }
                                    Text(
                                        text = buildString {
                                            append(plugin.id)
                                            if (plugin.category.isNotBlank()) append(" · ${plugin.category}")
                                        },
                                        color = colors.extraMuted,
                                        fontSize = 11.sp,
                                        fontFamily = FontFamily.Monospace,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                        modifier = Modifier.padding(top = 2.dp),
                                    )
                                }
                                WorkbenchSwitch(
                                    checked = plugin.enabled,
                                    enabled = !isBusy,
                                    onCheckedChange = { nextEnabled ->
                                        actionError = ""
                                        busyIds = busyIds + plugin.id
                                        scope.launch {
                                            WorkbenchApi.setPluginEnabled(plugin.id, nextEnabled).fold(
                                                onSuccess = {
                                                    haptics.confirm()
                                                    actionFeedback = "${plugin.name.ifBlank { plugin.id }} 已${if (nextEnabled) "启用" else "停用"}"
                                                    onMutated()
                                                },
                                                onFailure = { err ->
                                                    haptics.reject()
                                                    actionError = err.message ?: "切换插件开关失败"
                                                },
                                            )
                                            busyIds = busyIds - plugin.id
                                        }
                                    },
                                )
                            }

                            val descText = plugin.subtitle.ifBlank { plugin.description }.ifBlank { plugin.summary }
                            if (descText.isNotBlank()) {
                                Text(
                                    text = descText,
                                    color = colors.mutedForeground,
                                    fontSize = 12.5.sp,
                                    lineHeight = 18.sp,
                                )
                            }
                            if (plugin.summary.isNotBlank() && plugin.summary != descText) {
                                Text(
                                    text = plugin.summary,
                                    color = colors.extraMuted,
                                    fontSize = 11.5.sp,
                                    lineHeight = 16.sp,
                                )
                            }
                            if (plugin.error.isNotBlank()) {
                                Text(
                                    text = plugin.error,
                                    color = colors.destructive,
                                    fontSize = 12.sp,
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(colors.destructive.copy(alpha = 0.10f))
                                        .padding(horizontal = 10.dp, vertical = 6.dp),
                                )
                            }

                            val badges = (plugin.capabilities + plugin.tools).distinct().take(8)
                            if (badges.isNotEmpty()) {
                                FlowRow(
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    verticalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    badges.forEach { badge ->
                                        Text(
                                            text = badge,
                                            color = colors.foreground.copy(alpha = 0.85f),
                                            fontSize = 11.sp,
                                            fontFamily = FontFamily.Monospace,
                                            modifier = Modifier
                                                .clip(RoundedCornerShape(6.dp))
                                                .background(colors.background)
                                                .border(1.dp, colors.border, RoundedCornerShape(6.dp))
                                                .padding(horizontal = 7.dp, vertical = 3.dp),
                                        )
                                    }
                                }
                            }

                            if (plugin.removable) {
                                Row(
                                    horizontalArrangement = Arrangement.End,
                                    verticalAlignment = Alignment.CenterVertically,
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    AnimatedContent(
                                        targetState = confirmRemoveId == plugin.id,
                                        transitionSpec = { fadeIn(tween(150)) togetherWith fadeOut(tween(110)) },
                                        label = "plugin-remove-confirm",
                                    ) { confirming ->
                                        if (confirming) {
                                            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                                TextButton("取消", enabled = !isBusy) {
                                                    confirmRemoveId = ""
                                                }
                                                Text(
                                                    text = if (isBusy) "卸载中…" else "确认卸载",
                                                    color = Color.White,
                                                    fontSize = 12.sp,
                                                    fontWeight = FontWeight.Medium,
                                                    modifier = Modifier
                                                        .clip(RoundedCornerShape(7.dp))
                                                        .background(colors.destructive)
                                                        .bouncyClickable(enabled = !isBusy, pressedScale = 0.94f) {
                                                            haptics.reject()
                                                            busyIds = busyIds + plugin.id
                                                            actionError = ""
                                                            scope.launch {
                                                                WorkbenchApi.removePlugin(plugin.id).fold(
                                                                    onSuccess = {
                                                                        confirmRemoveId = ""
                                                                        actionFeedback = "已卸载 ${plugin.name.ifBlank { plugin.id }}"
                                                                        onMutated()
                                                                    },
                                                                    onFailure = { err ->
                                                                        actionError = err.message ?: "卸载失败"
                                                                    },
                                                                )
                                                                busyIds = busyIds - plugin.id
                                                            }
                                                        }
                                                        .padding(horizontal = 10.dp, vertical = 5.dp),
                                                )
                                            }
                                        } else {
                                            TextButton(
                                                label = "卸载",
                                                color = colors.destructive,
                                                enabled = !isBusy,
                                            ) {
                                                haptics.tick()
                                                confirmRemoveId = plugin.id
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
internal fun PluginMarketTabView(
    market: PluginMarketData?,
    loading: Boolean,
    syncing: Boolean,
    error: String,
    onSync: () -> Unit,
    onRetry: () -> Unit,
    onInstalled: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()

    var subTab by remember { mutableStateOf(MarketSubTab.Plugins) }
    var query by remember { mutableStateOf("") }
    var category by remember { mutableStateOf("all") }
    var installingKeys by remember { mutableStateOf<Set<String>>(emptySet()) }
    var installNotice by remember { mutableStateOf("") }
    var installError by remember { mutableStateOf("") }

    LaunchedEffect(installNotice) {
        if (installNotice.isNotBlank()) {
            delay(2600)
            installNotice = ""
        }
    }

    val spinTransition = rememberInfiniteTransition(label = "market-sync-spin")
    val syncAngle by spinTransition.animateFloat(
        initialValue = 0f,
        targetValue = 360f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 850, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "market-sync-angle",
    )

    val needle = query.trim().lowercase(Locale.ROOT)
    val categories = remember(market, subTab) {
        val raw = when (subTab) {
            MarketSubTab.Plugins -> market?.plugins.orEmpty().map { it.category }
            MarketSubTab.Sops -> market?.sops.orEmpty().map { it.category }
            MarketSubTab.Blueprints -> market?.blueprints.orEmpty().map { it.category }
        }
        raw.map { it.trim() }.filter { it.isNotBlank() }.distinct().sorted()
    }
    LaunchedEffect(subTab) { category = "all" }

    Column(modifier = Modifier.fillMaxSize()) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 6.dp)
                .clip(RoundedCornerShape(12.dp))
                .background(colors.card)
                .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                .padding(horizontal = 12.dp, vertical = 9.dp),
        ) {
            Column(modifier = Modifier.weight(1f)) {
                val srcCount = market?.sources?.size ?: 0
                val lastErr = market?.sources?.firstOrNull { it.lastError.isNotBlank() }?.lastError.orEmpty()
                val latestSync = market?.sources?.firstOrNull { it.lastSyncedAt.isNotBlank() }?.lastSyncedAt.orEmpty()
                Text(
                    text = if (srcCount > 0) "$srcCount 个市场源已接入" else "官方插件与技能市场",
                    color = colors.foreground,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Medium,
                )
                Text(
                    text = when {
                        lastErr.isNotBlank() -> "索引同步异常：$lastErr"
                        latestSync.isNotBlank() -> "上次同步：${shortUpdatedAt(latestSync).ifBlank { latestSync.take(16) }}"
                        else -> "浏览插件、SOP 技能包与专家角色模板"
                    },
                    color = if (lastErr.isNotBlank()) colors.destructive else colors.mutedForeground,
                    fontSize = 11.5.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp),
                modifier = Modifier
                    .clip(RoundedCornerShape(8.dp))
                    .background(colors.muted)
                    .border(1.dp, colors.borderAccent, RoundedCornerShape(8.dp))
                    .bouncyClickable(enabled = !syncing, pressedScale = 0.94f) {
                        haptics.tick()
                        onSync()
                    }
                    .padding(horizontal = 10.dp, vertical = 6.dp),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_refresh_cw),
                    contentDescription = "同步索引",
                    tint = if (syncing) colors.brandBright else colors.foreground,
                    modifier = Modifier
                        .size(13.5.dp)
                        .then(if (syncing) Modifier.graphicsLayer { rotationZ = syncAngle } else Modifier),
                )
                Text(
                    text = if (syncing) "同步中…" else "同步索引",
                    color = colors.foreground,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
        }

        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 4.dp),
        ) {
            AnimatedFilterChip(
                label = "插件",
                count = market?.plugins?.size,
                selected = subTab == MarketSubTab.Plugins,
            ) { subTab = MarketSubTab.Plugins }
            AnimatedFilterChip(
                label = "SOP 技能包",
                count = market?.sops?.size,
                selected = subTab == MarketSubTab.Sops,
            ) { subTab = MarketSubTab.Sops }
            AnimatedFilterChip(
                label = "角色模板",
                count = market?.blueprints?.size,
                selected = subTab == MarketSubTab.Blueprints,
            ) { subTab = MarketSubTab.Blueprints }
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 4.dp),
        ) {
            SearchField(
                value = query,
                onValueChange = { query = it },
                placeholder = "搜索市场条目、标签或能力",
                bordered = true,
                modifier = Modifier.fillMaxWidth(),
            )
        }

        if (categories.isNotEmpty()) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState())
                    .padding(horizontal = 14.dp, vertical = 4.dp),
            ) {
                AnimatedFilterChip(
                    label = "全部分类",
                    selected = category == "all",
                ) { category = "all" }
                categories.forEach { cat ->
                    AnimatedFilterChip(
                        label = cat,
                        selected = category == cat,
                    ) { category = cat }
                }
            }
        }

        AnimatedVisibility(
            visible = installNotice.isNotBlank(),
            enter = expandVertically(tween(150)) + fadeIn(tween(140)),
            exit = shrinkVertically(tween(120)) + fadeOut(tween(100)),
        ) {
            Text(
                text = installNotice,
                color = colors.statusOnline,
                fontSize = 12.sp,
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.statusOnline.copy(alpha = 0.10f))
                    .padding(horizontal = 14.dp, vertical = 6.dp),
            )
        }
        AnimatedVisibility(visible = installError.isNotBlank()) {
            Text(
                text = installError,
                color = colors.destructive,
                fontSize = 12.sp,
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.destructive.copy(alpha = 0.10f))
                    .padding(horizontal = 14.dp, vertical = 6.dp),
            )
        }

        AnimatedContent(
            targetState = subTab,
            transitionSpec = { fadeIn(tween(160)) togetherWith fadeOut(tween(110)) },
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
            label = "market-subtab",
        ) { currentSubTab ->
            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(14.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                if (loading && market == null) {
                    item(key = "market-shimmer") {
                        ShimmerSkeletonRows(count = 5, chatMode = false)
                    }
                    return@LazyColumn
                }
                if (error.isNotBlank() && market == null) {
                    item(key = "market-error") {
                        PluginFeedbackCard(
                            title = "官方市场索引读取失败",
                            subtitle = error,
                            actionLabel = "重试",
                            onAction = onRetry,
                        )
                    }
                    return@LazyColumn
                }

                when (currentSubTab) {
                    MarketSubTab.Plugins -> {
                        val list = market?.plugins.orEmpty().filter { item ->
                            (category == "all" || item.category == category) &&
                                (needle.isBlank() || listOf(
                                    item.id,
                                    item.name,
                                    item.description,
                                    item.tags.joinToString(" "),
                                    item.capabilities.joinToString(" "),
                                ).any { it.lowercase(Locale.ROOT).contains(needle) })
                        }
                        if (list.isEmpty()) {
                            item(key = "market-plugins-empty") {
                                PluginFeedbackCard("暂无匹配的插件", "可点击右上角「同步索引」获取最新资源。")
                            }
                        } else {
                            items(list, key = { "${it.sourceId}:${it.id}" }) { item ->
                                val key = "plugin:${item.sourceId}:${item.id}"
                                val busy = installingKeys.contains(key)
                                MarketItemCard(
                                    title = item.name,
                                    id = item.id,
                                    version = item.version,
                                    source = item.sourceName.ifBlank { item.sourceId },
                                    category = item.category,
                                    description = item.description,
                                    pills = (item.tags + item.capabilities + item.requiredTools).distinct().take(6),
                                    installed = item.installed,
                                    installedLabel = if (item.installedVersion.isNotBlank()) "已安装 v${item.installedVersion}" else "已安装",
                                    busy = busy,
                                    onInstall = {
                                        installError = ""
                                        installingKeys = installingKeys + key
                                        scope.launch {
                                            WorkbenchApi.installMarketPlugin(item.id, item.sourceId).fold(
                                                onSuccess = {
                                                    haptics.confirm()
                                                    installNotice = "已安装插件 ${item.name}"
                                                    onInstalled()
                                                },
                                                onFailure = { err ->
                                                    haptics.reject()
                                                    installError = err.message ?: "安装插件失败"
                                                },
                                            )
                                            installingKeys = installingKeys - key
                                        }
                                    },
                                )
                            }
                        }
                    }

                    MarketSubTab.Sops -> {
                        val list = market?.sops.orEmpty().filter { item ->
                            (category == "all" || item.category == category) &&
                                (needle.isBlank() || listOf(
                                    item.id,
                                    item.name,
                                    item.description,
                                    item.tags.joinToString(" "),
                                ).any { it.lowercase(Locale.ROOT).contains(needle) })
                        }
                        if (list.isEmpty()) {
                            item(key = "market-sops-empty") {
                                PluginFeedbackCard("暂无匹配的 SOP 技能包", "可点击上方「同步索引」拉取官方技能包。")
                            }
                        } else {
                            items(list, key = { "${it.sourceId}:${it.id}" }) { item ->
                                val key = "sop:${item.sourceId}:${item.id}"
                                val busy = installingKeys.contains(key)
                                val pills = buildList {
                                    if (item.mainPlugins.isNotEmpty()) add("主窗 ${item.mainPlugins.size}")
                                    if (item.forkPlugins.isNotEmpty()) add("Fork ${item.forkPlugins.size}")
                                    if (item.missingPlugins.isNotEmpty()) add("将自动安装 ${item.missingPlugins.size} 依赖")
                                    addAll(item.tags.take(4))
                                }
                                MarketItemCard(
                                    title = item.name,
                                    id = item.id,
                                    version = item.version,
                                    source = item.sourceName.ifBlank { item.sourceId },
                                    category = item.category,
                                    description = item.description,
                                    pills = pills,
                                    installed = item.installed,
                                    installedLabel = "已安装",
                                    busy = busy,
                                    onInstall = {
                                        installError = ""
                                        installingKeys = installingKeys + key
                                        scope.launch {
                                            WorkbenchApi.installMarketSop(item.id, item.sourceId).fold(
                                                onSuccess = { pluginsInstalled ->
                                                    haptics.confirm()
                                                    installNotice = if (pluginsInstalled.isNotEmpty()) {
                                                        "已安装 ${item.name}（含 ${pluginsInstalled.size} 个依赖插件）"
                                                    } else {
                                                        "已安装 SOP 技能包 ${item.name}"
                                                    }
                                                    onInstalled()
                                                },
                                                onFailure = { err ->
                                                    haptics.reject()
                                                    installError = err.message ?: "安装技能包失败"
                                                },
                                            )
                                            installingKeys = installingKeys - key
                                        }
                                    },
                                )
                            }
                        }
                    }

                    MarketSubTab.Blueprints -> {
                        val list = market?.blueprints.orEmpty().filter { item ->
                            (category == "all" || item.category == category) &&
                                (needle.isBlank() || listOf(
                                    item.id,
                                    item.name,
                                    item.description,
                                ).any { it.lowercase(Locale.ROOT).contains(needle) })
                        }
                        if (list.isEmpty()) {
                            item(key = "market-blueprints-empty") {
                                PluginFeedbackCard("暂无匹配的角色模板", "可点击上方「同步索引」拉取官方角色模板。")
                            }
                        } else {
                            items(list, key = { "${it.sourceId}:${it.id}" }) { item ->
                                val key = "bp:${item.sourceId}:${item.id}"
                                val busy = installingKeys.contains(key)
                                val pills = (item.requiresSops + item.requiresPlugins).distinct().take(6)
                                MarketItemCard(
                                    title = item.name,
                                    id = item.id,
                                    version = item.version,
                                    source = item.sourceName.ifBlank { item.sourceId },
                                    category = item.category,
                                    description = item.description,
                                    pills = pills,
                                    installed = item.installed,
                                    installedLabel = "已安装",
                                    busy = busy,
                                    onInstall = {
                                        installError = ""
                                        installingKeys = installingKeys + key
                                        scope.launch {
                                            WorkbenchApi.installMarketBlueprint(item.id, item.sourceId).fold(
                                                onSuccess = { (sops, plugins) ->
                                                    haptics.confirm()
                                                    installNotice = "已安装角色模板 ${item.name}（${sops.size} 技能包 / ${plugins.size} 插件）"
                                                    onInstalled()
                                                },
                                                onFailure = { err ->
                                                    haptics.reject()
                                                    installError = err.message ?: "安装角色模板失败"
                                                },
                                            )
                                            installingKeys = installingKeys - key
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
private fun PluginStatPill(
    label: String,
    value: Int,
    accent: Color,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        modifier = modifier
            .clip(RoundedCornerShape(10.dp))
            .background(colors.card)
            .border(1.dp, colors.border, RoundedCornerShape(10.dp))
            .padding(vertical = 8.dp, horizontal = 6.dp),
    ) {
        Text(
            text = "$value",
            color = accent,
            fontSize = 16.sp,
            fontWeight = FontWeight.SemiBold,
            fontFamily = FontFamily.Monospace,
        )
        Text(
            text = label,
            color = colors.mutedForeground,
            fontSize = 11.sp,
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun MarketItemCard(
    title: String,
    id: String,
    version: String,
    source: String,
    category: String,
    description: String,
    pills: List<String>,
    installed: Boolean,
    installedLabel: String,
    busy: Boolean,
    onInstall: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Column(
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(colors.card)
            .border(1.dp, colors.border, RoundedCornerShape(14.dp))
            .padding(14.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Column(modifier = Modifier.weight(1f)) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        text = title.ifBlank { id },
                        color = colors.foreground,
                        fontSize = 14.5.sp,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    if (version.isNotBlank()) {
                        Text(
                            text = "v$version",
                            color = colors.mutedForeground,
                            fontSize = 10.5.sp,
                            fontFamily = FontFamily.Monospace,
                            modifier = Modifier
                                .clip(RoundedCornerShape(5.dp))
                                .background(colors.muted)
                                .padding(horizontal = 5.dp, vertical = 1.dp),
                        )
                    }
                }
                Text(
                    text = listOf(id, category, source).filter { it.isNotBlank() }.joinToString(" · "),
                    color = colors.extraMuted,
                    fontSize = 11.sp,
                    fontFamily = FontFamily.Monospace,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 2.dp),
                )
            }
            if (installed) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    modifier = Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.statusOnline.copy(alpha = 0.14f))
                        .padding(horizontal = 9.dp, vertical = 5.dp),
                ) {
                    Icon(
                        imageVector = Icons.Filled.Check,
                        contentDescription = null,
                        tint = colors.statusOnline,
                        modifier = Modifier.size(13.dp),
                    )
                    Text(
                        text = installedLabel,
                        color = colors.statusOnline,
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            } else {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    modifier = Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.brand)
                        .bouncyClickable(enabled = !busy, pressedScale = 0.94f, onClick = onInstall)
                        .padding(horizontal = 11.dp, vertical = 6.dp),
                ) {
                    if (busy) {
                        CircularProgressIndicator(
                            color = colors.onBrand,
                            strokeWidth = 1.6.dp,
                            modifier = Modifier.size(13.dp),
                        )
                    }
                    Text(
                        text = if (busy) "安装中…" else "一键安装",
                        color = colors.onBrand,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
        }
        if (description.isNotBlank()) {
            Text(
                text = description,
                color = colors.mutedForeground,
                fontSize = 12.5.sp,
                lineHeight = 18.sp,
            )
        }
        if (pills.isNotEmpty()) {
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                pills.forEach { pill ->
                    Text(
                        text = pill,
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
}

@Composable
private fun PluginFeedbackCard(
    title: String,
    subtitle: String,
    actionLabel: String = "",
    onAction: (() -> Unit)? = null,
) {
    val colors = LocalWorkbenchColors.current
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(colors.card)
            .border(1.dp, colors.border, RoundedCornerShape(14.dp))
            .padding(horizontal = 20.dp, vertical = 26.dp),
    ) {
        Icon(
            painter = painterResource(R.drawable.ic_lucide_layout_grid),
            contentDescription = null,
            tint = colors.extraMuted,
            modifier = Modifier.size(24.dp),
        )
        Text(
            text = title,
            color = colors.foreground,
            fontSize = 14.sp,
            fontWeight = FontWeight.Medium,
        )
        Text(
            text = subtitle,
            color = colors.mutedForeground,
            fontSize = 12.sp,
        )
        if (actionLabel.isNotBlank() && onAction != null) {
            Spacer(modifier = Modifier.height(4.dp))
            SmallButton(label = actionLabel, enabled = true, onClick = onAction)
        }
    }
}
