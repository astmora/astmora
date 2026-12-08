package ai.astmora.workbench

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.annotation.DrawableRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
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
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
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
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone

private enum class UpdateState { Idle, Checking, Current, Available, Downloading, Sent, Error }

internal enum class SettingsSubPage {
    Home,
    Server,
    Channels,
    ConfigCenter,
    Plugins,
    Appearance,
    Copilot,
    Notifications,
    Devices,
}

@Composable
internal fun SettingsScreen(
    context: Context,
    themeMode: WorkbenchThemeMode,
    onThemeModeChange: (WorkbenchThemeMode) -> Unit,
    serverConfigRevision: Int,
    onServerConfigChanged: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    var subPage by remember { mutableStateOf(SettingsSubPage.Home) }
    var endpointCount by remember { mutableStateOf(ServerEndpointStore.hostSpaces(context).size) }
    var activeServerName by remember { mutableStateOf("") }
    var overlayRunning by remember { mutableStateOf(AstmoraOverlayService.running()) }
    var accessibilityEnabled by remember { mutableStateOf(AstmoraAccessibilityService.enabled(context)) }

    fun refreshHomeMeta() {
        val active = ServerEndpointStore.activeHostSpace(context)
        endpointCount = ServerEndpointStore.hostSpaces(context).size
        activeServerName = active?.name?.takeIf { it.isNotBlank() } ?: "未选择主机"
        overlayRunning = AstmoraOverlayService.running()
        accessibilityEnabled = AstmoraAccessibilityService.enabled(context)
    }

    LaunchedEffect(serverConfigRevision, subPage) { refreshHomeMeta() }
    OnResumeEffect { refreshHomeMeta() }

    BackHandler(enabled = subPage != SettingsSubPage.Home) {
        haptics.tick()
        subPage = SettingsSubPage.Home
    }

    fun openSubPage(target: SettingsSubPage) {
        haptics.tick()
        subPage = target
    }

    AnimatedContent(
        targetState = subPage,
        transitionSpec = {
            if (targetState != SettingsSubPage.Home) {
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
        label = "settings-nav",
    ) { page ->
        when (page) {
            SettingsSubPage.Home -> {
                val themeLabel = if (themeMode == WorkbenchThemeMode.Dark) "青松" else themeMode.label
                Column(modifier = Modifier.fillMaxSize()) {
                    PhoneBar(
                        title = "设置",
                        subtitle = "工作台偏好、悬浮副驾驶与连接设备",
                    )
                    Column(
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .weight(1f)
                            .verticalScroll(rememberScrollState())
                            .padding(start = 16.dp, top = 16.dp, end = 16.dp, bottom = 28.dp),
                    ) {
                        SectionLabel("连接与外观")
                        CardShell {
                            Column(modifier = Modifier.fillMaxWidth()) {
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_server,
                                    title = "主机切换",
                                    subtitle = activeServerName,
                                    badge = "$endpointCount 台主机",
                                    active = endpointCount > 0,
                                    onClick = { openSubPage(SettingsSubPage.Server) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_message_square,
                                    title = "消息通道",
                                    subtitle = "个人微信扫码、企业微信、飞书、Telegram 与 Webhook",
                                    badge = "多通道",
                                    active = false,
                                    onClick = { openSubPage(SettingsSubPage.Channels) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_settings,
                                    title = "系统配置中心",
                                    subtitle = "API 渠道、启动环境变量与运行安全策略",
                                    badge = "配置",
                                    active = true,
                                    onClick = { openSubPage(SettingsSubPage.ConfigCenter) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_layout_grid,
                                    title = "插件与官方市场",
                                    subtitle = "已安装插件开关、官方市场安装与能力扩展",
                                    badge = "扩展",
                                    active = false,
                                    onClick = { openSubPage(SettingsSubPage.Plugins) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_palette,
                                    title = "外观与主题",
                                    subtitle = "浅色、深色与 6 套原生主题色板",
                                    badge = themeLabel,
                                    active = false,
                                    onClick = { openSubPage(SettingsSubPage.Appearance) },
                                )
                            }
                        }

                        Spacer(modifier = Modifier.height(10.dp))
                        SectionLabel("智能助手与系统增强")
                        CardShell {
                            Column(modifier = Modifier.fillMaxWidth()) {
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_sparkles,
                                    title = "悬浮副驾驶与手势",
                                    subtitle = "智能悬浮球、半弧应用圈、手势映射与高危审批",
                                    badge = if (overlayRunning) "运行中" else "未开启",
                                    active = overlayRunning,
                                    onClick = { openSubPage(SettingsSubPage.Copilot) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_bell,
                                    title = "灵动通知胶囊",
                                    subtitle = "仅显示 Astmora 助理与任务胶囊提醒",
                                    badge = "仅助理消息",
                                    active = overlayRunning,
                                    onClick = { openSubPage(SettingsSubPage.Notifications) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_monitor_smartphone,
                                    title = "本机权限与操控设备",
                                    subtitle = "无障碍识屏手势与已连接工作端管理",
                                    badge = if (accessibilityEnabled) "无障碍已开" else "待开启",
                                    active = accessibilityEnabled,
                                    onClick = { openSubPage(SettingsSubPage.Devices) },
                                )
                            }
                        }

                        Spacer(modifier = Modifier.height(10.dp))
                        SectionLabel("版本与更新")
                        UpdateCard(context, serverConfigRevision)
                    }
                }
            }

            SettingsSubPage.Server -> SettingsSubScreen(
                title = "主机切换",
                subtitle = "自动发现局域网 / Mesh 主机，一键切换",
                onBack = { openSubPage(SettingsSubPage.Home) },
            ) {
                HostSwitcherCard(
                    context = context,
                    serverConfigRevision = serverConfigRevision,
                    onHostsChanged = onServerConfigChanged,
                )
                LocalRootServerCard(
                    context = context,
                    onEndpointsChanged = onServerConfigChanged,
                )
                MeshSettingsCard(
                    context = context,
                    onEndpointsChanged = onServerConfigChanged,
                )
            }

            SettingsSubPage.Channels -> SettingsSubScreen(
                title = "消息通道",
                subtitle = "个人微信、企业微信、飞书、Telegram 与自定义 Webhook",
                onBack = { openSubPage(SettingsSubPage.Home) },
            ) {
                ChannelsManagerPanel(
                    context = context,
                    serverConfigRevision = serverConfigRevision,
                )
            }

            SettingsSubPage.ConfigCenter -> SettingsSubScreen(
                title = "系统配置中心",
                subtitle = "环境变量、模型渠道与安全策略统一管理",
                onBack = { openSubPage(SettingsSubPage.Home) },
            ) {
                ConfigCenterPanel(
                    context = context,
                    serverConfigRevision = serverConfigRevision,
                )
            }

            SettingsSubPage.Plugins -> CapabilityCenterScreen(
                existingAgentIds = emptySet(),
                initialTab = CapabilityCenterTab.Plugins,
                onBack = { openSubPage(SettingsSubPage.Home) },
                onSpawnedAgent = { openSubPage(SettingsSubPage.Home) },
            )

            SettingsSubPage.Appearance -> SettingsSubScreen(
                title = "外观与主题",
                subtitle = "即时应用于工作台与悬浮窗",
                onBack = { openSubPage(SettingsSubPage.Home) },
            ) {
                ThemeModeCard(themeMode, onThemeModeChange)
                AppearancePreviewCard()
            }

            SettingsSubPage.Copilot -> SettingsSubScreen(
                title = "悬浮副驾驶与手势",
                subtitle = "全局悬浮球、半弧应用圈与手势映射",
                onBack = { openSubPage(SettingsSubPage.Home) },
            ) {
                OverlayControlCard(context)
                FloatingCopilotControlCard(context)
            }

            SettingsSubPage.Notifications -> SettingsSubScreen(
                title = "灵动通知胶囊",
                subtitle = "仅展示 Astmora 助理与任务胶囊提醒",
                onBack = { openSubPage(SettingsSubPage.Home) },
            ) {
                NotificationCapsuleControlCard(context)
            }

            SettingsSubPage.Devices -> SettingsSubScreen(
                title = "本机权限与操控设备",
                subtitle = "无障碍服务与多端协同设备",
                onBack = { openSubPage(SettingsSubPage.Home) },
            ) {
                AccessibilityControlCard(context)
                DeviceManager(context, serverConfigRevision)
            }
        }
    }
}

@Composable
private fun SettingsSubScreen(
    title: String,
    subtitle: String,
    onBack: () -> Unit,
    content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit,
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
                IconButton(
                    tint = colors.foreground,
                    onClick = onBack,
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_chevron_left),
                        contentDescription = "返回设置",
                        tint = colors.foreground,
                        modifier = Modifier.size(20.dp),
                    )
                }
            },
            title = title,
            subtitle = subtitle,
        )
        Column(
            verticalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f)
                .verticalScroll(rememberScrollState())
                .padding(start = 16.dp, top = 16.dp, end = 16.dp, bottom = 28.dp),
            content = content,
        )
    }
}

@Composable
private fun SettingsNavRow(
    @DrawableRes icon: Int,
    title: String,
    subtitle: String,
    badge: String,
    active: Boolean,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier
            .fillMaxWidth()
            .bouncyClickable(pressedScale = 0.98f, onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 13.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(34.dp)
                .clip(RoundedCornerShape(9.dp))
                .background(if (active) colors.brand.copy(alpha = 0.14f) else colors.muted),
        ) {
            Icon(
                painter = painterResource(icon),
                contentDescription = null,
                tint = if (active) colors.brandBright else colors.foreground,
                modifier = Modifier.size(17.dp),
            )
        }
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(
                text = title,
                color = colors.foreground,
                fontSize = 15.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = subtitle,
                color = colors.mutedForeground,
                fontSize = 12.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (badge.isNotBlank()) {
            Box(
                modifier = Modifier
                    .clip(RoundedCornerShape(999.dp))
                    .background(if (active) colors.brand.copy(alpha = 0.14f) else colors.muted)
                    .padding(horizontal = 8.dp, vertical = 3.dp),
            ) {
                Text(
                    text = badge,
                    color = if (active) colors.brandBright else colors.mutedForeground,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                )
            }
        }
        Icon(
            painter = painterResource(R.drawable.ic_lucide_chevron_right),
            contentDescription = null,
            tint = colors.extraMuted,
            modifier = Modifier.size(16.dp),
        )
    }
}

@Composable
private fun AppearancePreviewCard() {
    val colors = LocalWorkbenchColors.current
    CardShell {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(14.dp),
        ) {
            Text(
                text = "对话色彩预览",
                color = colors.mutedForeground,
                fontSize = 12.sp,
                fontWeight = FontWeight.Medium,
            )
            Row(
                horizontalArrangement = Arrangement.End,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Box(
                    modifier = Modifier
                        .clip(RoundedCornerShape(12.dp))
                        .background(colors.userBubble)
                        .border(1.dp, colors.userBubbleBorder, RoundedCornerShape(12.dp))
                        .padding(horizontal = 12.dp, vertical = 8.dp),
                ) {
                    Text(
                        text = "帮我检查部署脚本并汇总改动",
                        color = colors.foreground,
                        fontSize = 13.5.sp,
                    )
                }
            }
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.muted.copy(alpha = 0.72f))
                        .border(1.dp, colors.border, RoundedCornerShape(999.dp))
                        .padding(horizontal = 10.dp, vertical = 4.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(6.dp)
                            .clip(CircleShape)
                            .background(colors.statusOnline),
                    )
                    Text(
                        text = "已思考 3 步 · 点击查看过程",
                        color = colors.mutedForeground,
                        fontSize = 11.sp,
                    )
                }
                Text(
                    text = "已完成静态校验，以下是核心配置摘要：",
                    color = colors.foreground,
                    fontSize = 13.5.sp,
                )
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.codeBg)
                        .border(1.dp, colors.border, RoundedCornerShape(8.dp))
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                ) {
                    Text(
                        text = "val status = \"ready\" // 延迟 < 40ms",
                        color = colors.brandBright,
                        fontSize = 12.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
                Row(
                    horizontalArrangement = Arrangement.End,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = "应用主色按钮",
                        color = colors.onBrand,
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clip(RoundedCornerShape(8.dp))
                            .background(colors.brand)
                            .padding(horizontal = 10.dp, vertical = 5.dp),
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun LocalRootServerCard(
    context: Context,
    onEndpointsChanged: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    var status by remember { mutableStateOf<LocalRootServerStatus?>(null) }
    var probing by remember { mutableStateOf(false) }
    var busyAction by remember { mutableStateOf("") }
    var actionFeedback by remember { mutableStateOf("") }
    var logsOpen by remember { mutableStateOf(false) }
    var logsLoading by remember { mutableStateOf(false) }
    var logsText by remember { mutableStateOf("") }
    var bootstrapConfirmOpen by remember { mutableStateOf(false) }
    var guideExpanded by remember { mutableStateOf(false) }

    suspend fun refreshStatus() {
        probing = true
        val latest = LocalRootServerController.probeStatus()
        status = latest
        probing = false
    }

    suspend fun fetchLogs() {
        logsLoading = true
        LocalRootServerController.readLogs(120).fold(
            onSuccess = { logsText = it },
            onFailure = { logsText = it.message ?: "读取日志失败" },
        )
        logsLoading = false
    }

    LaunchedEffect(Unit) { refreshStatus() }
    OnResumeEffect { scope.launch { refreshStatus() } }

    val cur = status
    val canControl = cur != null && cur.rootAvailable && cur.moduleInstalled && cur.rootfsReady && cur.binaryReady
    val statusBadgeText: String
    val statusBadgeColor: Color
    when {
        cur == null && probing -> {
            statusBadgeText = "检测中"
            statusBadgeColor = colors.mutedForeground
        }
        cur == null -> {
            statusBadgeText = "未检测"
            statusBadgeColor = colors.mutedForeground
        }
        !cur.rootAvailable -> {
            statusBadgeText = "未获 Root"
            statusBadgeColor = colors.destructive
        }
        !cur.moduleInstalled -> {
            statusBadgeText = "未安装模块"
            statusBadgeColor = colors.statusWarning
        }
        !cur.rootfsReady || !cur.binaryReady -> {
            statusBadgeText = "未部署系统"
            statusBadgeColor = colors.statusWarning
        }
        cur.running && cur.healthOk -> {
            statusBadgeText = "运行中 · PID ${cur.pid ?: "-"}"
            statusBadgeColor = colors.statusOnline
        }
        cur.running -> {
            statusBadgeText = "启动中 · PID ${cur.pid ?: "-"}"
            statusBadgeColor = colors.statusWarning
        }
        else -> {
            statusBadgeText = "已停止"
            statusBadgeColor = colors.mutedForeground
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
                        text = "本机内核 (KernelSU chroot)",
                        color = colors.foreground,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    Text(
                        text = when {
                            cur == null -> "正在探测手机 Root 与 Debian chroot 运行环境…"
                            !cur.rootAvailable -> "请在 KernelSU 中授予 Astmora Root 权限后管理本机智能体内核"
                            !cur.moduleInstalled -> "需先安装 astmora_chroot 模块与 Debian ARM64 rootfs"
                            !cur.rootfsReady || !cur.binaryReady ->
                                "模块已就绪，请部署 rootfs 与 astmora-server 二进制"
                            else ->
                                "监听 ${cur.bind} · /sdcard ${if (cur.sdcardMounted) "已挂载" else "未挂载"}" +
                                    if (cur.version.isNotBlank()) " · ${cur.version}" else ""
                        },
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                }
                Box(
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(statusBadgeColor.copy(alpha = 0.14f))
                        .padding(horizontal = 9.dp, vertical = 4.dp),
                ) {
                    Text(
                        text = statusBadgeText,
                        color = statusBadgeColor,
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }

            if (cur != null && cur.error.isNotBlank()) {
                Text(
                    text = cur.error,
                    color = colors.destructive,
                    fontSize = 11.sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            if (actionFeedback.isNotBlank()) {
                Text(
                    text = actionFeedback,
                    color = colors.mutedForeground,
                    fontSize = 11.sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                if (cur != null && canControl) {
                    if (cur.running) {
                        TextButton(
                            label = if (busyAction == "stop") "停止中…" else "停止",
                            color = colors.destructive,
                            enabled = busyAction.isEmpty(),
                        ) {
                            scope.launch {
                                busyAction = "stop"
                                actionFeedback = ""
                                LocalRootServerController.stop(umount = false).fold(
                                    onSuccess = {
                                        status = it
                                        actionFeedback = "本机内核已停止"
                                    },
                                    onFailure = { actionFeedback = it.message ?: "停止失败" },
                                )
                                busyAction = ""
                            }
                        }
                        TextButton(
                            label = if (busyAction == "restart") "重启中…" else "重启",
                            enabled = busyAction.isEmpty(),
                        ) {
                            scope.launch {
                                busyAction = "restart"
                                actionFeedback = ""
                                LocalRootServerController.restart().fold(
                                    onSuccess = {
                                        status = it
                                        actionFeedback = "本机内核已重启"
                                    },
                                    onFailure = { actionFeedback = it.message ?: "重启失败" },
                                )
                                busyAction = ""
                            }
                        }
                    } else {
                        SmallButton(
                            label = if (busyAction == "start") "启动中…" else "启动本机内核",
                            enabled = busyAction.isEmpty(),
                        ) {
                            scope.launch {
                                busyAction = "start"
                                actionFeedback = ""
                                LocalRootServerController.start().fold(
                                    onSuccess = {
                                        status = it
                                        actionFeedback = if (it.running) "本机内核已启动" else "未检测到监听端口，请查看日志"
                                    },
                                    onFailure = { actionFeedback = it.message ?: "启动失败" },
                                )
                                busyAction = ""
                            }
                        }
                    }

                    TonalPillButton(
                        label = "使用本机服务",
                        enabled = busyAction.isEmpty(),
                    ) {
                        val targetPort = cur.port
                        ServerEndpointStore.upsertLocalRootEndpoint(
                            context = context,
                            port = targetPort,
                            activate = true,
                        ).onSuccess {
                            onEndpointsChanged()
                            Toast.makeText(
                                context,
                                "已切换到本机内核 (127.0.0.1:$targetPort)",
                                Toast.LENGTH_SHORT,
                            ).show()
                        }.onFailure { err ->
                            Toast.makeText(context, err.message ?: "切换失败", Toast.LENGTH_SHORT).show()
                        }
                    }
                }

                TextButton(
                    label = if (probing) "检测中" else "刷新状态",
                    enabled = !probing && busyAction.isEmpty(),
                ) {
                    scope.launch { refreshStatus() }
                }

                if (cur != null && cur.rootAvailable && cur.moduleInstalled) {
                    TextButton(
                        label = if (busyAction == "dns") "同步中…" else "刷新 DNS",
                        enabled = busyAction.isEmpty(),
                    ) {
                        scope.launch {
                            busyAction = "dns"
                            LocalRootServerController.syncDns().fold(
                                onSuccess = { msg ->
                                    actionFeedback = msg
                                    Toast.makeText(context, msg, Toast.LENGTH_SHORT).show()
                                },
                                onFailure = { err ->
                                    actionFeedback = err.message ?: "刷新 DNS 失败"
                                },
                            )
                            busyAction = ""
                        }
                    }
                    TextButton(
                        label = "查看日志",
                        enabled = busyAction.isEmpty(),
                    ) {
                        logsOpen = true
                        scope.launch { fetchLogs() }
                    }
                    if (cur.rootfsReady) {
                        TextButton(
                            label = if (busyAction == "bootstrap") "安装 CLI 中…" else "安装基础 CLI",
                            enabled = busyAction.isEmpty(),
                        ) {
                            bootstrapConfirmOpen = true
                        }
                    }
                }

                if (canControl) {
                    TextButton(
                        label = if (guideExpanded) "收起说明" else "使用说明",
                        enabled = true,
                    ) {
                        guideExpanded = !guideExpanded
                    }
                }
            }

            if (!canControl || guideExpanded) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted.copy(alpha = 0.55f))
                        .padding(horizontal = 10.dp, vertical = 9.dp),
                ) {
                    Text(
                        text = "部署与使用步骤",
                        color = colors.foreground,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    Text(
                        text = "1. 在 KernelSU 授予 Astmora Root 权限，并刷入 astmora-ksu-chroot.zip（或运行 deploy-adb.sh）。\n" +
                            "2. 启动本机内核后点击「使用本机服务」，App 将直连 127.0.0.1:${cur?.port ?: LOCAL_ROOT_DEFAULT_PORT}（蜂窝网络同样可用）。\n" +
                            "3. 点击「安装基础 CLI」可补充 git / curl / jq / rg / python3 / nodejs / npm 以支撑 bash 与 Stdio MCP。",
                        color = colors.mutedForeground,
                        fontSize = 11.sp,
                        lineHeight = 16.sp,
                    )
                }
            }
        }
    }

    if (logsOpen) {
        Dialog(
            onDismissRequest = { logsOpen = false },
            properties = DialogProperties(usePlatformDefaultWidth = false),
        ) {
            Column(
                verticalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier
                    .padding(horizontal = 16.dp)
                    .widthIn(max = 520.dp)
                    .fillMaxWidth()
                    .heightIn(max = 580.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(colors.popover)
                    .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                    .padding(14.dp),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = "本机内核日志 (/data/adb/astmora/logs/server.log)",
                        color = colors.foreground,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Spacer(modifier = Modifier.width(8.dp))
                    TextButton(
                        label = if (logsLoading) "刷新中" else "刷新",
                        enabled = !logsLoading,
                    ) {
                        scope.launch { fetchLogs() }
                    }
                    Spacer(modifier = Modifier.width(6.dp))
                    TextButton(label = "关闭") { logsOpen = false }
                }
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f, fill = false)
                        .heightIn(min = 160.dp, max = 440.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.codeBg)
                        .border(1.dp, colors.border, RoundedCornerShape(8.dp))
                        .verticalScroll(rememberScrollState())
                        .padding(10.dp),
                ) {
                    Text(
                        text = if (logsLoading && logsText.isBlank()) "正在读取日志…" else logsText,
                        color = colors.foreground,
                        fontSize = 11.sp,
                        lineHeight = 16.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
            }
        }
    }

    if (bootstrapConfirmOpen) {
        Dialog(onDismissRequest = { bootstrapConfirmOpen = false }) {
            Column(
                verticalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(14.dp))
                    .background(colors.popover)
                    .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                    .padding(16.dp),
            ) {
                Text(
                    text = "安装基础 CLI 工具链",
                    color = colors.foreground,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                )
                Text(
                    text = "将在手机 Debian chroot 内执行 apt-get 安装：bash、ca-certificates、curl、git、jq、ripgrep、python3、pip、nodejs、npm、sqlite3、unzip（约需 150–300 MB 存储与少量流量）。",
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    lineHeight = 18.sp,
                )
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    TextButton(label = "取消") { bootstrapConfirmOpen = false }
                    SmallButton(label = "开始安装", enabled = busyAction.isEmpty()) {
                        bootstrapConfirmOpen = false
                        scope.launch {
                            busyAction = "bootstrap"
                            actionFeedback = "正在安装基础 CLI 工具链，请稍候…"
                            LocalRootServerController.bootstrapTools().fold(
                                onSuccess = { msg ->
                                    actionFeedback = msg
                                    Toast.makeText(context, msg, Toast.LENGTH_SHORT).show()
                                },
                                onFailure = { err ->
                                    actionFeedback = err.message ?: "安装失败"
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

internal suspend fun redeemHostPairingInput(
    context: Context,
    rawInput: String,
    target: DiscoveredHost? = null,
): Result<Pair<String, List<ServerEndpoint>>> {
    val clean = rawInput.trim()
    if (clean.isEmpty()) {
        return Result.failure(IllegalArgumentException("请输入或扫描配对二维码"))
    }
    val parsedPair = parseAstmoraPairingUri(clean)
    if (parsedPair != null) {
        return WorkbenchApi.exchangePairingUri(context, clean).map { updated ->
            parsedPair.name to updated
        }
    }
    if (isAstmoraMeshPairUri(clean)) {
        val meshName = extractMeshPairParam(clean, "name")
        val meshNodeId = extractMeshPairParam(clean, "node")
        val localBase = LocalMeshClient.resolveLocalBaseUrl()
        return LocalMeshClient.redeemPairInvite(localBase, clean).map { redeemedMsg ->
            if (meshNodeId.isNotBlank()) {
                LocalMeshClient.openTunnel(localBase, meshNodeId).onSuccess { tunnel ->
                    ServerEndpointStore.upsertMeshTunnelEndpoint(
                        context = context,
                        nodeId = tunnel.nodeId,
                        nodeName = meshName.ifBlank { tunnel.nodeId.take(12) },
                        localUrl = tunnel.localUrl,
                        activate = true,
                    )
                }
            }
            val label = meshName.ifBlank { redeemedMsg }
            label to ServerEndpointStore.endpoints(context)
        }
    }
    if (target != null && target.baseUrl.isNotBlank() && clean.none { it.isWhitespace() }) {
        return WorkbenchApi.exchangePairingCodeAt(
            context = context,
            baseUrl = target.baseUrl,
            code = clean,
            fallbackDaemonId = target.daemonId,
            fallbackName = target.name,
        ).map { updated ->
            target.name to updated
        }
    }
    return Result.failure(IllegalArgumentException("未识别为有效的 astmora://pair?... 或 astmora://mesh-pair?... 链接"))
}

@Composable
internal fun PairUriImportDialog(
    context: Context,
    onDismiss: () -> Unit,
    onPaired: (List<ServerEndpoint>) -> Unit,
    target: DiscoveredHost? = null,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    var uriDraft by remember { mutableStateOf("") }
    var pairing by remember { mutableStateOf(false) }
    var errorMessage by remember { mutableStateOf("") }

    val parsedPreview = remember(uriDraft) { parseAstmoraPairingUri(uriDraft) }
    val isMeshUri = remember(uriDraft) { isAstmoraMeshPairUri(uriDraft) }
    val meshPeerName = remember(uriDraft) { extractMeshPairParam(uriDraft, "name") }
    val meshPeerNodeId = remember(uriDraft) { extractMeshPairParam(uriDraft, "node") }
    val bareCode = remember(uriDraft, target) {
        val trimmed = uriDraft.trim()
        if (target != null && target.baseUrl.isNotBlank() && trimmed.isNotEmpty() &&
            !trimmed.startsWith("astmora://", ignoreCase = true) && trimmed.none { it.isWhitespace() }
        ) {
            trimmed
        } else {
            ""
        }
    }

    fun submitPairing(rawInput: String) {
        if (pairing) return
        pairing = true
        errorMessage = ""
        scope.launch {
            redeemHostPairingInput(context = context, rawInput = rawInput, target = target).fold(
                onSuccess = { (_, updated) ->
                    pairing = false
                    onPaired(updated)
                },
                onFailure = { err ->
                    pairing = false
                    errorMessage = err.message ?: "配对失败"
                },
            )
        }
    }

    fun handleQrScanned(scanned: String) {
        val clean = scanned.trim()
        uriDraft = clean
        errorMessage = ""
        val validScan = parseAstmoraPairingUri(clean) != null ||
            isAstmoraMeshPairUri(clean) ||
            (target != null && target.baseUrl.isNotBlank() && clean.isNotEmpty() && clean.none { it.isWhitespace() })
        if (validScan) {
            submitPairing(clean)
        } else {
            errorMessage = "未识别为有效的 astmora://pair?... 或 astmora://mesh-pair?... 链接"
        }
    }

    val launchCameraScan = rememberQrScanner(
        prompt = "扫描电脑端 Astmora 配对二维码",
        onScanned = ::handleQrScanned,
    )
    val launchAlbumScan = rememberAlbumQrPicker(onScanned = ::handleQrScanned)

    Dialog(
        onDismissRequest = { if (!pairing) onDismiss() },
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            modifier = Modifier
                .padding(horizontal = 24.dp)
                .widthIn(max = 420.dp)
                .fillMaxWidth()
                .clip(RoundedCornerShape(16.dp))
                .background(colors.background)
                .border(1.dp, colors.border, RoundedCornerShape(16.dp))
                .verticalScroll(rememberScrollState())
                .padding(24.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(
                    text = if (target != null) "配对主机：${target.name}" else "添加或配对主机",
                    color = colors.foreground,
                    fontSize = 16.sp,
                    fontWeight = FontWeight.Medium,
                )
                Text(
                    text = if (target != null) {
                        "该主机开启了远端访问鉴权。可扫描电脑端「设备配对」二维码，或输入配对码直接完成配对。"
                    } else {
                        "支持相机扫码、相册识别或粘贴电脑端 astmora://pair?... / astmora://mesh-pair?... 链接，自动配对并切换主机。"
                    },
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                )
            }

            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .weight(1f)
                        .clip(RoundedCornerShape(9.dp))
                        .background(colors.foreground)
                        .clickable(enabled = !pairing) { launchCameraScan() }
                        .padding(vertical = 9.dp),
                ) {
                    Text(
                        text = "相机扫码",
                        color = colors.background,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .weight(1f)
                        .clip(RoundedCornerShape(9.dp))
                        .background(colors.muted)
                        .border(1.dp, colors.border, RoundedCornerShape(9.dp))
                        .clickable(enabled = !pairing) { launchAlbumScan() }
                        .padding(vertical = 9.dp),
                ) {
                    Text(
                        text = "相册识别",
                        color = colors.foreground,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }

            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = if (target != null) "配对码" else "配对链接",
                        color = colors.foreground,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier.weight(1f),
                    )
                    TextButton(label = "粘贴剪贴板", enabled = !pairing) {
                        val manager = context.getSystemService(Context.CLIPBOARD_SERVICE)
                            as? android.content.ClipboardManager
                        val clipText = manager?.primaryClip?.takeIf { it.itemCount > 0 }
                            ?.getItemAt(0)
                            ?.coerceToText(context)?.toString().orEmpty().trim()
                        if (clipText.isNotEmpty()) {
                            uriDraft = clipText
                            errorMessage = ""
                        } else {
                            Toast.makeText(context, "剪贴板为空", Toast.LENGTH_SHORT).show()
                        }
                    }
                }
                BasicTextField(
                    value = uriDraft,
                    onValueChange = {
                        uriDraft = it
                        errorMessage = ""
                    },
                    textStyle = TextStyle(
                        color = colors.foreground,
                        fontSize = 12.sp,
                        fontFamily = FontFamily.Monospace,
                    ),
                    cursorBrush = SolidColor(colors.brandBright),
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 84.dp, max = 140.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                    decorationBox = { inner ->
                        Box {
                            if (uriDraft.isBlank()) {
                                Text(
                                    text = if (target != null) "输入配对码，或粘贴 astmora://pair?... 链接" else "astmora://pair?... 或 astmora://mesh-pair?...",
                                    color = colors.mutedForeground,
                                    fontSize = 12.sp,
                                    fontFamily = FontFamily.Monospace,
                                )
                            }
                            inner()
                        }
                    },
                )
            }

            when {
                parsedPreview != null -> {
                    Column(
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(colors.muted.copy(alpha = 0.6f))
                            .padding(horizontal = 12.dp, vertical = 10.dp),
                    ) {
                        Text(
                            text = "识别到主机：${parsedPreview.name}",
                            color = colors.foreground,
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        Text(
                            text = "${parsedPreview.daemonId} · ${parsedPreview.urls.size} 条候选路由",
                            color = colors.mutedForeground,
                            fontSize = 11.sp,
                        )
                    }
                }
                isMeshUri -> {
                    Column(
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(colors.muted.copy(alpha = 0.6f))
                            .padding(horizontal = 12.dp, vertical = 10.dp),
                    ) {
                        Text(
                            text = "识别到 Astmora Mesh 配对链接",
                            color = colors.foreground,
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        Text(
                            text = buildString {
                                append(meshPeerName.ifBlank { "未知节点" })
                                if (meshPeerNodeId.isNotBlank()) {
                                    append(" · ${meshPeerNodeId.take(12)}…")
                                }
                            },
                            color = colors.mutedForeground,
                            fontSize = 11.sp,
                        )
                    }
                }
                bareCode.isNotEmpty() -> Unit
                uriDraft.isNotBlank() -> {
                    Text(
                        text = "未识别为有效的 astmora://pair?... 或 astmora://mesh-pair?... 链接",
                        color = colors.destructive,
                        fontSize = 12.sp,
                    )
                }
            }

            if (errorMessage.isNotBlank()) {
                Text(
                    text = errorMessage,
                    color = colors.destructive,
                    fontSize = 12.sp,
                )
            }

            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(34.dp)
                        .widthIn(min = 76.dp)
                        .clip(RoundedCornerShape(6.dp))
                        .border(1.dp, colors.borderAccent, RoundedCornerShape(6.dp))
                        .clickable(enabled = !pairing, onClick = onDismiss)
                        .padding(horizontal = 12.dp),
                ) {
                    Text("取消", color = colors.foreground, fontSize = 13.sp, fontWeight = FontWeight.Medium)
                }
                val canConfirm = (parsedPreview != null || isMeshUri || bareCode.isNotEmpty()) && !pairing
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(34.dp)
                        .widthIn(min = 84.dp)
                        .clip(RoundedCornerShape(6.dp))
                        .background(if (canConfirm) colors.brand else colors.muted)
                        .clickable(enabled = canConfirm) { submitPairing(uriDraft) }
                        .padding(horizontal = 12.dp),
                ) {
                    Text(
                        text = if (pairing) "配对中…" else "确认配对",
                        color = if (canConfirm) colors.onBrand else colors.mutedForeground,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ThemeModeCard(
    mode: WorkbenchThemeMode,
    onModeChange: (WorkbenchThemeMode) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val primaryModes = WorkbenchThemeMode.entries.filter { it.group == "primary" }
    val darkVariants = listOf(
        WorkbenchThemeMode.Dark to "青松",
        WorkbenchThemeMode.Zinc to WorkbenchThemeMode.Zinc.label,
        WorkbenchThemeMode.Midnight to WorkbenchThemeMode.Midnight.label,
        WorkbenchThemeMode.Terracotta to WorkbenchThemeMode.Terracotta.label,
        WorkbenchThemeMode.Slate to WorkbenchThemeMode.Slate.label,
        WorkbenchThemeMode.PureBlack to WorkbenchThemeMode.PureBlack.label,
    )
    CardShell {
        Column(modifier = Modifier.fillMaxWidth()) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        text = "主题模式",
                        color = colors.foreground,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.Normal,
                    )
                    Text(
                        text = "切换浅色、深色或跟随系统",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                    )
                }
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.background)
                        .border(1.dp, colors.border, RoundedCornerShape(8.dp))
                        .padding(2.dp),
                    horizontalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    primaryModes.forEach { option ->
                        val selected = option == mode
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(5.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier
                                .weight(1f)
                                .height(30.dp)
                                .clip(RoundedCornerShape(6.dp))
                                .background(if (selected) colors.brand.copy(alpha = 0.16f) else Color.Transparent)
                                .border(
                                    1.dp,
                                    if (selected) colors.brandBright.copy(alpha = 0.5f) else Color.Transparent,
                                    RoundedCornerShape(6.dp),
                                )
                                .bouncyClickable(pressedScale = 0.95f) {
                                    haptics.tick()
                                    onModeChange(option)
                                }
                                .padding(horizontal = 6.dp),
                        ) {
                            Spacer(modifier = Modifier.weight(1f))
                            option.swatchColor?.let { hex ->
                                Box(
                                    modifier = Modifier
                                        .size(10.dp)
                                        .clip(CircleShape)
                                        .background(Color(hex))
                                        .border(1.dp, colors.borderAccent, CircleShape),
                                )
                            }
                            Text(
                                text = option.label,
                                color = if (selected) colors.brandBright else colors.mutedForeground,
                                fontSize = 11.5.sp,
                                fontWeight = if (selected) FontWeight.Medium else FontWeight.Normal,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Spacer(modifier = Modifier.weight(1f))
                        }
                    }
                }
            }
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(1.dp)
                    .background(colors.border),
            )
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        text = "深色主题变体",
                        color = colors.foreground,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.Normal,
                    )
                    Text(
                        text = "默认青松深色，或切换冷灰、午夜、暖陶、雾蓝与纯黑",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                    )
                }
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    darkVariants.forEach { (option, label) ->
                        val selected = option == mode
                        val palette = workbenchColorsFor(option, systemDark = true)
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(7.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier
                                .clip(RoundedCornerShape(10.dp))
                                .background(if (selected) colors.brand.copy(alpha = 0.16f) else colors.background)
                                .border(
                                    1.dp,
                                    if (selected) colors.brandBright else colors.border,
                                    RoundedCornerShape(10.dp),
                                )
                                .bouncyClickable(pressedScale = 0.95f) {
                                    haptics.tick()
                                    onModeChange(option)
                                }
                                .padding(horizontal = 10.dp, vertical = 7.dp),
                        ) {
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(20.dp)
                                    .clip(RoundedCornerShape(6.dp))
                                    .background(palette.background)
                                    .border(1.dp, palette.borderAccent, RoundedCornerShape(6.dp)),
                            ) {
                                Box(
                                    modifier = Modifier
                                        .size(8.dp)
                                        .clip(CircleShape)
                                        .background(palette.brandBright),
                                )
                            }
                            Text(
                                text = label,
                                color = if (selected) colors.brandBright else colors.mutedForeground,
                                fontSize = 12.sp,
                                fontWeight = if (selected) FontWeight.Medium else FontWeight.Normal,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SectionLabel(text: String) {
    val colors = LocalWorkbenchColors.current
    Text(
        text = text,
        color = colors.foreground,
        fontSize = 13.sp,
        lineHeight = 18.sp,
        fontWeight = FontWeight.SemiBold,
        modifier = Modifier.padding(start = 2.dp),
    )
}

@Composable
private fun OnResumeEffect(onResume: () -> Unit) {
    val lifecycleOwner = LocalLifecycleOwner.current
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) onResume()
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
}

@Composable
private fun AccessibilityControlCard(context: Context) {
    val colors = LocalWorkbenchColors.current
    var enabled by remember {
        mutableStateOf(
            AstmoraAccessibilityService.connected() || AstmoraAccessibilityService.enabled(context),
        )
    }
    var activating by remember { mutableStateOf(false) }
    OnResumeEffect {
        enabled = AstmoraAccessibilityService.connected() || AstmoraAccessibilityService.enabled(context)
    }

    CardShell {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 13.dp),
        ) {
            Column(
                modifier = Modifier
                    .weight(1f)
                    .padding(end = 12.dp),
            ) {
                Text(
                    text = "无障碍手势与识屏",
                    color = colors.foreground,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.Medium,
                )
                Text(
                    text = "支持悬浮球最近任务、下滑锁屏及屏幕取词识字",
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 2.dp),
                )
            }
            TextButton(
                label = when {
                    activating -> "开启中…"
                    AstmoraAccessibilityService.connected() -> "已开启"
                    enabled -> "重连"
                    else -> "去开启"
                },
                enabled = !activating,
            ) {
                if (AstmoraAccessibilityService.connected()) {
                    runCatching {
                        context.startActivity(
                            Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)
                                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                        )
                    }.onFailure {
                        Toast.makeText(context, "无法打开无障碍设置", Toast.LENGTH_SHORT).show()
                    }
                    return@TextButton
                }
                activating = true
                Thread {
                    val ok = AstmoraAccessibilityService.ensureConnected(context)
                    android.os.Handler(android.os.Looper.getMainLooper()).post {
                        activating = false
                        enabled = ok || AstmoraAccessibilityService.enabled(context)
                        if (ok) {
                            Toast.makeText(context, "已自动开启无障碍服务", Toast.LENGTH_SHORT).show()
                        } else {
                            Toast.makeText(
                                context,
                                "未获得 Root/安全设置授权，请手动开启或先在 KernelSU 授权 Astmora",
                                Toast.LENGTH_LONG,
                            ).show()
                            runCatching {
                                context.startActivity(
                                    Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)
                                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                                )
                            }
                        }
                    }
                }.start()
            }
        }
    }
}

@Composable
private fun OverlayControlCard(context: Context) {
    val colors = LocalWorkbenchColors.current
    var running by remember { mutableStateOf(AstmoraOverlayService.running()) }
    var canDraw by remember { mutableStateOf(AstmoraOverlayService.canDraw(context)) }
    OnResumeEffect {
        running = AstmoraOverlayService.running()
        canDraw = AstmoraOverlayService.canDraw(context)
    }

    CardShell {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 13.dp),
        ) {
            Column(
                modifier = Modifier
                    .weight(1f)
                    .padding(end = 12.dp),
            ) {
                Text(
                    text = "智能悬浮球与半弧应用圈",
                    color = colors.foreground,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.Medium,
                )
                Text(
                    text = "单击悬浮球打开最近任务列表，双击呼出双层半弧小窗圈，长按直接拖动移动悬浮球",
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 2.dp),
                )
            }
            if (canDraw) {
                WorkbenchSwitch(
                    checked = running,
                    onCheckedChange = { next ->
                        if (!next) {
                            AstmoraOverlayService.stopFromUser(context)
                            running = false
                        } else {
                            val started = AstmoraOverlayService.start(context)
                            running = started && AstmoraOverlayService.running()
                            if (!started) {
                                Toast.makeText(context, "悬浮球没有打开", Toast.LENGTH_SHORT).show()
                            }
                        }
                    },
                )
            } else {
                SmallButton(
                    label = "去授权",
                    enabled = true,
                ) {
                    runCatching {
                        context.startActivity(
                            Intent(
                                Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                                Uri.fromParts("package", context.packageName, null),
                            ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                        )
                    }
                    Toast.makeText(context, "先允许显示在其他应用上层", Toast.LENGTH_SHORT).show()
                }
            }
        }
    }
}

@Composable
private fun NotificationCapsuleControlCard(context: Context) {
    val colors = LocalWorkbenchColors.current
    var listenerEnabled by remember { mutableStateOf(AstmoraNotificationListenerService.enabled(context)) }
    OnResumeEffect {
        listenerEnabled = AstmoraNotificationListenerService.enabled(context)
    }

    CardShell {
        Column(modifier = Modifier.fillMaxWidth()) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 13.dp),
            ) {
                Column(
                    modifier = Modifier
                        .weight(1f)
                        .padding(end = 10.dp),
                ) {
                    Text(
                        text = "灵动通知胶囊",
                        color = colors.foreground,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    Text(
                        text = "仅弹出 Astmora 助理与任务消息，不再接管系统通知栏的其他应用通知",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                }
                TextButton(
                    label = "测试弹出",
                    enabled = true,
                ) {
                    if (!AstmoraOverlayService.canDraw(context)) {
                        Toast.makeText(context, "先允许显示在其他应用上层", Toast.LENGTH_SHORT).show()
                        return@TextButton
                    }
                    if (!AstmoraOverlayService.running()) {
                        AstmoraOverlayService.start(context)
                    }
                    AstmoraOverlayService.showAgentNotification(
                        context,
                        "私人助理",
                        "流体通知胶囊已就绪，点击可直达会话，向外轻滑即可收起。",
                        "personal-assistant",
                        "main",
                    )
                }
            }

            if (listenerEnabled) {
                Box(
                    modifier = Modifier
                        .padding(horizontal = 14.dp)
                        .fillMaxWidth()
                        .height(1.dp)
                        .background(colors.border.copy(alpha = 0.58f)),
                )
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 14.dp, vertical = 11.dp),
                ) {
                    Column(
                        modifier = Modifier
                            .weight(1f)
                            .padding(end = 12.dp),
                    ) {
                        Text(
                            text = "系统通知使用权（已停用接管）",
                            color = colors.foreground,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        Text(
                            text = "悬浮球已不再读取或弹出其他应用通知，可前往系统设置取消授权",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                        )
                    }
                    SmallButton(
                        label = "去关闭",
                        enabled = true,
                    ) {
                        runCatching {
                            context.startActivity(
                                Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS)
                                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                            )
                        }.onFailure {
                            Toast.makeText(context, "无法打开通知使用权设置", Toast.LENGTH_SHORT).show()
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun FloatingCopilotControlCard(context: Context) {
    val colors = LocalWorkbenchColors.current
    var tapAction by remember { mutableStateOf(OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_TAP)) }
    var doubleTapAction by remember { mutableStateOf(OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_DOUBLE_TAP)) }
    var swipeUpAction by remember { mutableStateOf(OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_SWIPE_UP)) }
    var swipeDownAction by remember { mutableStateOf(OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_SWIPE_DOWN)) }
    var swipeInwardAction by remember { mutableStateOf(OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_SWIPE_INWARD)) }
    var swipeOutwardAction by remember { mutableStateOf(OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_SWIPE_OUTWARD)) }

    var clipboardHint by remember { mutableStateOf(OverlayPreferences.isClipboardHintEnabled(context)) }
    var sensitiveApproval by remember { mutableStateOf(OverlayPreferences.isSensitiveApprovalEnabled(context)) }
    var fullscreenGuard by remember { mutableStateOf(OverlayPreferences.isFullscreenGuardEnabled(context)) }
    var stashCount by remember { mutableStateOf(OverlayStashStore.count(context)) }

    OnResumeEffect {
        tapAction = OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_TAP)
        doubleTapAction = OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_DOUBLE_TAP)
        swipeUpAction = OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_SWIPE_UP)
        swipeDownAction = OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_SWIPE_DOWN)
        swipeInwardAction = OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_SWIPE_INWARD)
        swipeOutwardAction = OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_SWIPE_OUTWARD)
        clipboardHint = OverlayPreferences.isClipboardHintEnabled(context)
        sensitiveApproval = OverlayPreferences.isSensitiveApprovalEnabled(context)
        fullscreenGuard = OverlayPreferences.isFullscreenGuardEnabled(context)
        stashCount = OverlayStashStore.count(context)
    }

    fun updateAction(prefKey: String, next: String, onUpdate: (String) -> Unit) {
        OverlayPreferences.setGestureAction(context, prefKey, next)
        onUpdate(next)
    }

    CardShell {
        Column(modifier = Modifier.fillMaxWidth()) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 13.dp),
            ) {
                Column(
                    modifier = Modifier
                        .weight(1f)
                        .padding(end = 10.dp),
                ) {
                    Text(
                        text = "悬浮副驾驶",
                        color = colors.foreground,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    Text(
                        text = "轻聊浮窗、框选识图贴图、中转站、手势映射与 Agent 操控审批",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                }
                TextButton(
                    label = "呼出轻聊",
                    enabled = true,
                ) {
                    if (!AstmoraOverlayService.canDraw(context)) {
                        Toast.makeText(context, "先允许显示在其他应用上层", Toast.LENGTH_SHORT).show()
                        return@TextButton
                    }
                    AstmoraOverlayService.openQuickAskOverlay(context, false)
                }
            }

            CopilotDivider(colors)
            CopilotDropdownRow(
                title = "单击悬浮球",
                subtitle = "默认打开系统最近任务列表",
                selectedAction = tapAction,
                options = listOf(
                    OverlayPreferences.ACTION_RECENTS,
                    OverlayPreferences.ACTION_SIDEBAR,
                    OverlayPreferences.ACTION_QUICK_ASK,
                    OverlayPreferences.ACTION_BACK,
                    OverlayPreferences.ACTION_NONE,
                ),
                colors = colors,
            ) { next -> updateAction(OverlayPreferences.KEY_TAP, next) { tapAction = it } }

            CopilotDivider(colors)
            CopilotDropdownRow(
                title = "双击悬浮球",
                subtitle = "默认呼出双层半弧应用圈",
                selectedAction = doubleTapAction,
                options = listOf(
                    OverlayPreferences.ACTION_SIDEBAR,
                    OverlayPreferences.ACTION_RECENTS,
                    OverlayPreferences.ACTION_HIDE,
                    OverlayPreferences.ACTION_QUICK_ASK,
                    OverlayPreferences.ACTION_REGION_CROP,
                    OverlayPreferences.ACTION_HOME,
                    OverlayPreferences.ACTION_NONE,
                ),
                colors = colors,
            ) { next -> updateAction(OverlayPreferences.KEY_DOUBLE_TAP, next) { doubleTapAction = it } }

            CopilotDivider(colors)
            CopilotDropdownRow(
                title = "短快上滑",
                subtitle = "向上短快轻扫悬浮球时触发",
                selectedAction = swipeUpAction,
                options = listOf(
                    OverlayPreferences.ACTION_HOME,
                    OverlayPreferences.ACTION_RECENTS,
                    OverlayPreferences.ACTION_QUICK_ASK,
                    OverlayPreferences.ACTION_SCREEN_INSPECT,
                    OverlayPreferences.ACTION_NONE,
                ),
                colors = colors,
            ) { next -> updateAction(OverlayPreferences.KEY_SWIPE_UP, next) { swipeUpAction = it } }

            CopilotDivider(colors)
            CopilotDropdownRow(
                title = "短快下滑",
                subtitle = "向下短快轻扫悬浮球时触发",
                selectedAction = swipeDownAction,
                options = listOf(
                    OverlayPreferences.ACTION_LOCK,
                    OverlayPreferences.ACTION_NOTIFICATIONS,
                    OverlayPreferences.ACTION_HIDE,
                    OverlayPreferences.ACTION_QUICK_ASK,
                    OverlayPreferences.ACTION_NONE,
                ),
                colors = colors,
            ) { next -> updateAction(OverlayPreferences.KEY_SWIPE_DOWN, next) { swipeDownAction = it } }

            CopilotDivider(colors)
            CopilotDropdownRow(
                title = "水平向内快滑",
                subtitle = "外滑默认${OverlayPreferences.actionLabel(swipeOutwardAction)}；慢拖仍保留十字指针",
                selectedAction = swipeInwardAction,
                options = listOf(
                    OverlayPreferences.ACTION_BACK,
                    OverlayPreferences.ACTION_QUICK_ASK,
                    OverlayPreferences.ACTION_SCREEN_INSPECT,
                    OverlayPreferences.ACTION_RECENTS,
                    OverlayPreferences.ACTION_NONE,
                ),
                colors = colors,
            ) { next -> updateAction(OverlayPreferences.KEY_SWIPE_INWARD, next) { swipeInwardAction = it } }

            CopilotDivider(colors)
            CopilotSwitchRow(
                title = "剪贴板意图微提示",
                subtitle = "复制链接、外文、报错或验证码时，球旁弹出 3.8 秒轻芯片",
                checked = clipboardHint,
                colors = colors,
            ) { next ->
                clipboardHint = next
                OverlayPreferences.setClipboardHintEnabled(context, next)
            }

            CopilotDivider(colors)
            CopilotSwitchRow(
                title = "高风险动作悬浮审批",
                subtitle = "Agent 触及支付、发送、删除、授权时先由你放行",
                checked = sensitiveApproval,
                colors = colors,
            ) { next ->
                sensitiveApproval = next
                OverlayPreferences.setSensitiveApprovalEnabled(context, next)
            }

            CopilotDivider(colors)
            CopilotSwitchRow(
                title = "横屏全屏防误触",
                subtitle = "游戏或横屏视频时自动降低悬浮球不透明度",
                checked = fullscreenGuard,
                colors = colors,
            ) { next ->
                fullscreenGuard = next
                OverlayPreferences.setFullscreenGuardEnabled(context, next)
            }

            CopilotDivider(colors)
            CopilotSettingRow(
                title = "悬浮中转站",
                subtitle = "当前已保存 $stashCount 条（剪贴板、截屏与电脑同步记录）",
                buttonLabel = "清空",
                enabled = stashCount > 0,
                colors = colors,
            ) {
                OverlayStashStore.clear(context)
                stashCount = 0
                Toast.makeText(context, "已清空中转站", Toast.LENGTH_SHORT).show()
            }
        }
    }
}

@Composable
private fun CopilotDivider(colors: WorkbenchColors) {
    Box(
        modifier = Modifier
            .padding(horizontal = 14.dp)
            .fillMaxWidth()
            .height(1.dp)
            .background(colors.border.copy(alpha = 0.58f)),
    )
}

@Composable
private fun CopilotSettingRow(
    title: String,
    subtitle: String,
    buttonLabel: String,
    colors: WorkbenchColors,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 14.dp, vertical = 10.dp),
    ) {
        Column(
            modifier = Modifier
                .weight(1f)
                .padding(end = 10.dp),
        ) {
            Text(
                text = title,
                color = colors.foreground,
                fontSize = 13.5f.sp,
                fontWeight = FontWeight.Medium,
            )
            Text(
                text = subtitle,
                color = colors.mutedForeground,
                fontSize = 11.5f.sp,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        SmallButton(
            label = buttonLabel,
            enabled = enabled,
            onClick = onClick,
        )
    }
}

@Composable
private fun CopilotSwitchRow(
    title: String,
    subtitle: String,
    checked: Boolean,
    colors: WorkbenchColors,
    onCheckedChange: (Boolean) -> Unit,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 14.dp, vertical = 10.dp),
    ) {
        Column(
            modifier = Modifier
                .weight(1f)
                .padding(end = 10.dp),
        ) {
            Text(
                text = title,
                color = colors.foreground,
                fontSize = 13.5f.sp,
                fontWeight = FontWeight.Medium,
            )
            Text(
                text = subtitle,
                color = colors.mutedForeground,
                fontSize = 11.5f.sp,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        WorkbenchSwitch(
            checked = checked,
            onCheckedChange = onCheckedChange,
        )
    }
}

@Composable
private fun CopilotDropdownRow(
    title: String,
    subtitle: String,
    selectedAction: String,
    options: List<String>,
    colors: WorkbenchColors,
    onSelect: (String) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    val haptics = rememberWorkbenchHaptics()
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .clickable { expanded = true }
            .padding(horizontal = 14.dp, vertical = 10.dp),
    ) {
        Column(
            modifier = Modifier
                .weight(1f)
                .padding(end = 10.dp),
        ) {
            Text(
                text = title,
                color = colors.foreground,
                fontSize = 13.5f.sp,
                fontWeight = FontWeight.Medium,
            )
            Text(
                text = subtitle,
                color = colors.mutedForeground,
                fontSize = 11.5f.sp,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Box {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier
                    .height(28.dp)
                    .clip(RoundedCornerShape(6.dp))
                    .background(colors.background)
                    .border(1.dp, colors.borderAccent, RoundedCornerShape(6.dp))
                    .clickable { expanded = true }
                    .padding(horizontal = 9.dp),
            ) {
                Text(
                    text = OverlayPreferences.actionLabel(selectedAction),
                    color = colors.foreground,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                )
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_chevron_down),
                    contentDescription = null,
                    tint = colors.mutedForeground,
                    modifier = Modifier.size(13.dp),
                )
            }
            WorkbenchDropdownMenu(
                expanded = expanded,
                onDismiss = { expanded = false },
            ) {
                options.forEach { option ->
                    ThemedMenuItem(
                        label = OverlayPreferences.actionLabel(option),
                        selected = option == selectedAction,
                        brand = true,
                        onClick = {
                            haptics.tick()
                            expanded = false
                            onSelect(option)
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun UpdateCard(context: Context, serverConfigRevision: Int) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    var update by remember { mutableStateOf<AppUpdate?>(null) }
    var state by remember { mutableStateOf(UpdateState.Checking) }
    var message by remember { mutableStateOf("") }
    var installed by remember { mutableStateOf(false) }
    var checkedAt by remember { mutableStateOf("") }
    var receivedBytes by remember { mutableStateOf(0L) }
    var totalBytes by remember { mutableStateOf(0L) }
    val currentVersion = BuildConfig.VERSION_NAME

    suspend fun check() {
        message = ""
        update = null
        state = UpdateState.Checking
        WorkbenchApi.update(BuildConfig.VERSION_CODE.toLong()).fold(
            onSuccess = { next ->
                update = next
                state = if (next == null) UpdateState.Current else UpdateState.Available
            },
            onFailure = {
                state = UpdateState.Error
                message = it.message ?: "更新检查没有成功"
            },
        )
        checkedAt = SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date())
    }

    LaunchedEffect(serverConfigRevision) { check() }

    CardShell {
        Column(modifier = Modifier.fillMaxWidth()) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 13.dp),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(36.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.brand.copy(alpha = 0.14f)),
                ) {
                    Icon(
                        painter = painterResource(
                            if (state == UpdateState.Current) {
                                R.drawable.ic_lucide_cloud_check
                            } else {
                                R.drawable.ic_lucide_cloud_download
                            },
                        ),
                        contentDescription = null,
                        tint = colors.brandBright,
                        modifier = Modifier.size(18.dp),
                    )
                }
                Column(
                    modifier = Modifier
                        .weight(1f)
                        .padding(horizontal = 12.dp),
                ) {
                    Text(
                        text = when (state) {
                            UpdateState.Checking -> "检查中…"
                            UpdateState.Downloading -> "下载中…"
                            UpdateState.Current -> "已是最新"
                            UpdateState.Available -> "新版本 ${update?.version.orEmpty()}"
                            UpdateState.Sent -> "安装器已打开"
                            UpdateState.Error -> "检查更新"
                            UpdateState.Idle -> "检查更新"
                        },
                        color = colors.foreground,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = when {
                            state == UpdateState.Downloading && totalBytes > 0L ->
                                "${(receivedBytes * 100 / totalBytes).toInt()}% · ${formatSize(receivedBytes)} / ${formatSize(totalBytes)}"
                            message.isNotBlank() -> message
                            state == UpdateState.Available && update != null ->
                                "当前 $currentVersion · ${formatSize(update!!.size)} · ${if (update!!.source == "releases") "发布中心" else "中心主机"}"
                            checkedAt.isNotBlank() -> "当前版本 $currentVersion · 已于 $checkedAt 检查"
                            else -> "当前版本 $currentVersion"
                        },
                        color = if (message.isBlank()) colors.mutedForeground else colors.destructive,
                        fontSize = 12.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                    if (state == UpdateState.Downloading) {
                        val progress = if (totalBytes > 0L) {
                            (receivedBytes.toFloat() / totalBytes).coerceIn(0f, 1f)
                        } else {
                            0f
                        }
                        val animatedProgress by animateFloatAsState(
                            targetValue = progress,
                            animationSpec = tween(durationMillis = 220),
                            label = "update-download-progress",
                        )
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(top = 8.dp)
                                .height(5.dp)
                                .clip(RoundedCornerShape(999.dp))
                                .background(colors.muted),
                        ) {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth(animatedProgress)
                                    .height(5.dp)
                                    .clip(RoundedCornerShape(999.dp))
                                    .background(colors.brandBright),
                            )
                        }
                    }
                }
                Spacer(modifier = Modifier.width(8.dp))
                if (state == UpdateState.Available) {
                    TonalPillButton(
                        label = "更新",
                        enabled = !installed,
                        container = colors.brand.copy(alpha = 0.12f),
                        content = colors.brandBright,
                    ) {
                        val next = update
                        if (next == null) {
                            scope.launch { check() }
                        } else {
                            state = UpdateState.Downloading
                            message = ""
                            receivedBytes = 0L
                            totalBytes = next.size
                            UpdateInstaller.install(
                                context = context,
                                url = next.url,
                                expectedSha256 = next.sha256,
                                expectedSize = next.size,
                                onProgress = { received, total ->
                                    receivedBytes = received
                                    if (total > 0L) totalBytes = total
                                },
                                onSuccess = {
                                    state = UpdateState.Sent
                                    installed = true
                                },
                                onError = {
                                    state = UpdateState.Error
                                    message = it
                                },
                            )
                        }
                    }
                } else {
                    val busy = state == UpdateState.Checking || state == UpdateState.Downloading
                    TextButton(
                        label = when {
                            installed -> "已打开"
                            state == UpdateState.Downloading -> "下载中"
                            state == UpdateState.Checking -> "检查中"
                            else -> "检查"
                        },
                        enabled = !busy && !installed,
                        onClick = { scope.launch { check() } },
                    )
                }
            }
            val notes = update?.notes?.trim().orEmpty()
            if (
                notes.isNotBlank() &&
                (state == UpdateState.Available || state == UpdateState.Downloading || state == UpdateState.Sent)
            ) {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(1.dp)
                        .background(colors.border.copy(alpha = 0.6f)),
                )
                Text(
                    text = notes,
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    lineHeight = 18.sp,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                )
            }
        }
    }
}

@Composable
private fun DeviceManager(context: Context, serverConfigRevision: Int) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    var devices by remember { mutableStateOf<List<RegisteredDevice>>(emptyList()) }
    var loading by remember { mutableStateOf(true) }
    var error by remember { mutableStateOf("") }
    var editingId by remember { mutableStateOf("") }
    var draft by remember { mutableStateOf("") }
    var saving by remember { mutableStateOf(false) }
    val mine = WorkbenchApi.deviceId(context)

    suspend fun reload() {
        WorkbenchApi.devices(context).fold(
            onSuccess = { rows ->
                devices = rows
                error = ""
            },
            onFailure = { error = it.message ?: "设备没有读到" },
        )
        loading = false
    }

    LaunchedEffect(serverConfigRevision) {
        loading = true
        reload()
    }

    CardShell {
        Column(
            modifier = Modifier.fillMaxWidth(),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 15.dp, vertical = 10.dp),
            ) {
                Text(
                    text = "已连接设备 (${devices.size})",
                    color = colors.foreground,
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.Medium,
                )
                TextButton(label = if (loading) "刷新中" else "刷新", enabled = !loading) {
                    loading = true
                    scope.launch { reload() }
                }
            }
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(1.dp)
                    .background(colors.border.copy(alpha = 0.58f)),
            )
            if (loading && devices.isEmpty()) {
                Column(modifier = Modifier.padding(10.dp)) {
                    ShimmerSkeletonRows(count = 3, chatMode = false)
                }
            }
            if (error.isNotBlank()) EmptyText(error, colors.destructive)
            if (!loading && error.isBlank() && devices.isEmpty()) {
                EmptyText("还没有设备。这个页面连上之后，当前设备会出现在这里。", colors.mutedForeground)
            }
            devices.forEachIndexed { index, device ->
                DeviceRow(
                    device = device,
                    mine = device.id == mine,
                    editing = editingId == device.id,
                    showDivider = index < devices.lastIndex,
                    draft = draft,
                    saving = saving,
                    onDraft = { draft = it },
                    onEdit = {
                        editingId = device.id
                        draft = device.name
                    },
                    onCancel = { editingId = "" },
                    onSave = {
                        val name = draft.trim()
                        if (name.isBlank()) return@DeviceRow
                        saving = true
                        scope.launch {
                            WorkbenchApi.renameDevice(device.id, name).fold(
                                onSuccess = {
                                    editingId = ""
                                    error = ""
                                    reload()
                                },
                                onFailure = { error = it.message ?: "名字没有改成" },
                            )
                            saving = false
                        }
                    },
                    onForget = {
                        scope.launch {
                            WorkbenchApi.forgetDevice(device.id).fold(
                                onSuccess = { reload() },
                                onFailure = { error = it.message ?: "没有忘掉" },
                            )
                        }
                    },
                )
            }
        }
    }
}

@Composable
private fun DeviceRow(
    device: RegisteredDevice,
    mine: Boolean,
    editing: Boolean,
    showDivider: Boolean,
    draft: String,
    saving: Boolean,
    onDraft: (String) -> Unit,
    onEdit: () -> Unit,
    onCancel: () -> Unit,
    onSave: () -> Unit,
    onForget: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val lightTheme = colors.background.luminance() > 0.5f
    val statusOnline = colors.statusOnline
    val statusOffline = colors.mutedForeground
    val secondary = buildString {
        append(deviceKindLabel(device.kind).ifBlank { device.kind })
        if (mine) append(" · 本机")
    }
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 76.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 15.dp, vertical = 12.dp),
        ) {
            Box {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(36.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_monitor_smartphone),
                        contentDescription = null,
                        tint = colors.mutedForeground.copy(alpha = if (device.online) 1f else 0.58f),
                        modifier = Modifier.size(18.dp),
                    )
                }
                Box(
                    modifier = Modifier
                        .align(Alignment.BottomEnd)
                        .size(12.dp)
                        .clip(CircleShape)
                        .background(if (device.online) statusOnline else statusOffline.copy(alpha = 0.72f))
                        .border(2.dp, colors.card, CircleShape),
                )
            }
            Column(
                modifier = Modifier
                    .weight(1f)
                    .padding(horizontal = 12.dp),
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    if (editing) {
                        BasicTextField(
                            value = draft,
                            onValueChange = onDraft,
                            textStyle = TextStyle(color = colors.foreground, fontSize = 14.sp),
                            cursorBrush = SolidColor(colors.brandBright),
                            modifier = Modifier
                                .weight(1f)
                                .height(32.dp)
                                .clip(RoundedCornerShape(8.dp))
                                .background(colors.background)
                                .border(1.dp, colors.border, RoundedCornerShape(8.dp))
                                .padding(horizontal = 8.dp, vertical = 7.dp),
                        )
                    } else {
                        Text(
                            text = device.name.ifBlank {
                                deviceKindLabel(device.kind).ifBlank { device.kind }
                            },
                            color = colors.foreground,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier.weight(1f),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                Text(
                    text = secondary,
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 3.dp),
                )
                Text(
                    text = if (device.online) {
                        if (device.connections > 1) "在线 · ${device.connections} 个连接" else "在线"
                    } else {
                        "离线 · ${seen(device.lastSeen)}"
                    },
                    color = if (device.online) statusOnline else statusOffline,
                    fontSize = 12.sp,
                    lineHeight = 17.sp,
                    fontWeight = if (device.online) FontWeight.Medium else FontWeight.Normal,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 2.dp),
                )
            }
            if (editing) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    SmallButton("保存", enabled = !saving && draft.trim().isNotBlank(), onClick = onSave)
                    TextButton("取消", onClick = onCancel)
                }
            } else {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    TextButton("改名", onClick = onEdit)
                    if (!device.online) {
                        TextButton("忘记", color = colors.destructive, onClick = onForget)
                    }
                }
            }
        }
        if (showDivider) {
            Box(
                modifier = Modifier
                    .padding(start = 67.dp, end = 15.dp)
                    .fillMaxWidth()
                    .height(1.dp)
                    .background(colors.border.copy(alpha = 0.58f)),
            )
        }
    }
}

internal fun deviceKindLabel(kind: String): String = when (kind) {
    "web" -> "网页"
    "android" -> "手机"
    "cli" -> "命令行"
    else -> ""
}

private fun formatSize(bytes: Long): String {
    val megabytes = Math.max(1.0, bytes / 1024.0 / 1024.0)
    return "${Math.round(megabytes)} MB"
}

private fun seen(value: String): String {
    if (value.isBlank()) return "时间不明"
    return try {
        val parser = SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss", Locale.getDefault())
        parser.timeZone = TimeZone.getTimeZone("UTC")
        val date: Date? = parser.parse(value.substringBefore('.').trimEnd('Z'))
        if (date == null) return "时间不明"
        val now = Date()
        val sameDay = SimpleDateFormat("yyyy-MM-dd", Locale.getDefault()).format(now) ==
            SimpleDateFormat("yyyy-MM-dd", Locale.getDefault()).format(date)
        if (sameDay) {
            SimpleDateFormat("HH:mm", Locale.getDefault()).format(date)
        } else {
            SimpleDateFormat("M/d HH:mm", Locale.getDefault()).format(date)
        }
    } catch (_: Exception) {
        "时间不明"
    }
}
