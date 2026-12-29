package ai.astmora.workbench

import ai.astmora.control.AndroidControlExecutor
import ai.astmora.workbench.launcher.AstmoraLauncherController
import ai.astmora.workbench.launcher.AstmoraLauncherPreferences
import ai.astmora.workbench.launcher.LauncherBackdropStyle
import ai.astmora.workbench.launcher.LauncherHomeState
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.provider.Settings
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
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
import androidx.compose.runtime.collectAsState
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
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

private enum class UpdateState { Idle, Checking, Current, Available, Downloading, Sent, Error }

internal enum class SettingsSubPage {
    Home,
    Server,
    Network,
    Channels,
    ConfigCenter,
    Vault,
    Plugins,
    Appearance,
    PetAndLauncher,
    Copilot,
    Notifications,
    Devices,
    About,
}

@Composable
internal fun SettingsScreen(
    context: Context,
    themeMode: WorkbenchThemeMode,
    onThemeModeChange: (WorkbenchThemeMode) -> Unit,
    serverConfigRevision: Int,
    onServerConfigChanged: () -> Unit,
    requestedSubPage: SettingsSubPage? = null,
    onConsumeRequestedSubPage: () -> Unit = {},
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    var subPage by remember { mutableStateOf(SettingsSubPage.Home) }
    LaunchedEffect(requestedSubPage) {
        if (requestedSubPage != null) {
            subPage = requestedSubPage
            onConsumeRequestedSubPage()
        }
    }
    var endpointCount by remember { mutableStateOf(ServerEndpointStore.hostSpaces(context).size) }
    var activeServerName by remember { mutableStateOf("") }
    var overlayRunning by remember { mutableStateOf(AstmoraOverlayService.running()) }
    var accessibilityEnabled by remember { mutableStateOf(AstmoraAccessibilityService.enabled(context)) }
    var launcherState by remember { mutableStateOf(AstmoraLauncherController.getHomeState(context)) }
    var coreRobotEnabled by remember { mutableStateOf(OverlayPreferences.isCoreRobotEnabled(context)) }
    var networkBadge by remember { mutableStateOf("TUN / 代理") }
    var networkActive by remember { mutableStateOf(false) }

    fun refreshHomeMeta() {
        val active = ServerEndpointStore.activeHostSpace(context)
        endpointCount = ServerEndpointStore.hostSpaces(context).size
        activeServerName = active?.name?.takeIf { it.isNotBlank() } ?: "未选择主机"
        overlayRunning = AstmoraOverlayService.running()
        accessibilityEnabled = AstmoraAccessibilityService.enabled(context)
        launcherState = AstmoraLauncherController.getHomeState(context)
        coreRobotEnabled = OverlayPreferences.isCoreRobotEnabled(context)
    }

    LaunchedEffect(serverConfigRevision, subPage) {
        refreshHomeMeta()
        if (subPage == SettingsSubPage.Home) {
            val baseUrl = resolveNetworkManagementTarget(context).baseUrl
            if (baseUrl.isNotBlank()) {
                val meshSnap = LocalMeshClient.fetchStatus(baseUrl).getOrNull()
                val netSnap = MeshNetworkClient.fetchNetworkStatus(baseUrl).getOrNull()
                when {
                    meshSnap?.tun?.running == true -> {
                        networkBadge = "TUN 运行中"
                        networkActive = true
                    }
                    netSnap?.proxyActive == true -> {
                        networkBadge = "代理在线"
                        networkActive = true
                    }
                    meshSnap?.status == "ready" -> {
                        networkBadge = "Mesh 就绪"
                        networkActive = true
                    }
                    else -> {
                        networkBadge = "TUN / 代理"
                        networkActive = false
                    }
                }
            }
        }
    }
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
                        largeTitle = true,
                        title = "设置",
                        subtitle = "主机连接、工作台配置与系统增强",
                    )
                    Column(
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .weight(1f)
                            .verticalScroll(rememberScrollState())
                            .padding(start = 14.dp, top = 8.dp, end = 14.dp, bottom = 28.dp),
                    ) {
                        // Top Active Host & Network Status Hero Card
                        WorkbenchGroupedSurface(
                            containerColor = colors.card,
                            borderColor = if (endpointCount > 0) colors.brand.copy(alpha = 0.25f) else colors.border.copy(alpha = 0.65f),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(12.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .bouncyClickable(pressedScale = 0.985f) { openSubPage(SettingsSubPage.Server) }
                                    .padding(horizontal = 14.dp, vertical = 14.dp),
                            ) {
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .size(44.dp)
                                        .clip(RoundedCornerShape(13.dp))
                                        .background(colors.brand.copy(alpha = 0.14f)),
                                ) {
                                    Icon(
                                        painter = painterResource(R.drawable.ic_lucide_server),
                                        contentDescription = null,
                                        tint = colors.brandBright,
                                        modifier = Modifier.size(21.dp),
                                    )
                                }
                                Column(
                                    modifier = Modifier.weight(1f),
                                    verticalArrangement = Arrangement.spacedBy(3.dp),
                                ) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    ) {
                                        Text(
                                            text = activeServerName,
                                            color = colors.foreground,
                                            fontSize = 16.sp,
                                            fontWeight = FontWeight.SemiBold,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.weight(1f, fill = false),
                                        )
                                        Box(
                                            modifier = Modifier
                                                .size(7.dp)
                                                .clip(CircleShape)
                                                .background(if (endpointCount > 0) colors.statusOnline else colors.mutedForeground),
                                        )
                                    }
                                    Text(
                                        text = "设备与远程操控 · $endpointCount 台主机 · $networkBadge",
                                        color = colors.mutedForeground,
                                        fontSize = 12.5.sp,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_chevron_right),
                                    contentDescription = null,
                                    tint = colors.extraMuted.copy(alpha = 0.75f),
                                    modifier = Modifier.size(16.dp),
                                )
                            }
                        }

                        Spacer(modifier = Modifier.height(2.dp))
                        SectionLabel("工作台与连接")
                        CardShell {
                            Column(modifier = Modifier.fillMaxWidth()) {
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_globe,
                                    title = "网络管理",
                                    subtitle = "虚拟网卡 (TUN)、出口代理与内网路由",
                                    badge = networkBadge,
                                    active = networkActive,
                                    onClick = { openSubPage(SettingsSubPage.Network) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_message_square,
                                    title = "消息通道",
                                    subtitle = "个人微信、企业微信、飞书、Telegram 与 Webhook",
                                    badge = "多通道",
                                    active = false,
                                    onClick = { openSubPage(SettingsSubPage.Channels) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_settings,
                                    title = "系统配置中心",
                                    subtitle = "API 渠道、环境变量与安全策略",
                                    badge = "配置",
                                    active = true,
                                    onClick = { openSubPage(SettingsSubPage.ConfigCenter) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_shield_check,
                                    title = "外部系统凭证 (Vault)",
                                    subtitle = "AES-256 加密托管密钥与密码",
                                    badge = "加密库",
                                    active = false,
                                    onClick = { openSubPage(SettingsSubPage.Vault) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_layout_grid,
                                    title = "插件与官方市场",
                                    subtitle = "已安装插件开关与能力扩展",
                                    badge = "扩展",
                                    active = false,
                                    onClick = { openSubPage(SettingsSubPage.Plugins) },
                                )
                            }
                        }

                        Spacer(modifier = Modifier.height(4.dp))
                        SectionLabel("智能助手与系统增强")
                        CardShell {
                            Column(modifier = Modifier.fillMaxWidth()) {
                                val hubLauncherBadge = when {
                                    launcherState == LauncherHomeState.ActiveDefault -> "AI 桌面默认"
                                    overlayRunning && coreRobotEnabled -> "中枢运行中"
                                    launcherState == LauncherHomeState.EnabledNotDefault -> "桌面入口已开"
                                    else -> "可开启"
                                }
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_sparkles,
                                    title = "Astmora 智能中枢与桌面",
                                    subtitle = "AI 机器人智能中枢、全局悬浮核心与旗舰主屏幕",
                                    badge = hubLauncherBadge,
                                    active = launcherState == LauncherHomeState.ActiveDefault || (overlayRunning && coreRobotEnabled),
                                    onClick = { openSubPage(SettingsSubPage.PetAndLauncher) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_sparkles,
                                    title = "悬浮副驾驶与手势",
                                    subtitle = "悬浮球、半弧应用圈与手势映射",
                                    badge = if (overlayRunning) "运行中" else "未开启",
                                    active = overlayRunning,
                                    onClick = { openSubPage(SettingsSubPage.Copilot) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_bell,
                                    title = "灵动通知胶囊",
                                    subtitle = "仅显示 Astmora 助理与任务提醒",
                                    badge = "仅助理",
                                    active = overlayRunning,
                                    onClick = { openSubPage(SettingsSubPage.Notifications) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_monitor_smartphone,
                                    title = "本机权限与无障碍",
                                    subtitle = "无障碍识屏手势与本机远控权限",
                                    badge = if (accessibilityEnabled) "已开启" else "待开启",
                                    active = accessibilityEnabled,
                                    onClick = { openSubPage(SettingsSubPage.Devices) },
                                )
                            }
                        }

                        Spacer(modifier = Modifier.height(4.dp))
                        SectionLabel("外观与关于")
                        CardShell {
                            Column(modifier = Modifier.fillMaxWidth()) {
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_palette,
                                    title = "外观与主题",
                                    subtitle = "浅色、暖纸与 6 套深色原生主题",
                                    badge = themeLabel,
                                    active = false,
                                    onClick = { openSubPage(SettingsSubPage.Appearance) },
                                )
                                CopilotDivider(colors)
                                SettingsNavRow(
                                    icon = R.drawable.ic_lucide_info,
                                    title = "关于 Astmora",
                                    subtitle = "版本信息、发布通道与更新检查",
                                    badge = "v${BuildConfig.VERSION_NAME}",
                                    active = false,
                                    onClick = { openSubPage(SettingsSubPage.About) },
                                )
                            }
                        }
                    }
                }
            }

            SettingsSubPage.Server -> SettingsSubScreen(
                title = "设备与远程操控",
                subtitle = "Mesh 账号分组、独立远控邀请码、主机切换与远程操控",
                onBack = { openSubPage(SettingsSubPage.Home) },
            ) {
                var advancedExpanded by remember { mutableStateOf(false) }
                var meshVoiceOpen by remember { mutableStateOf(false) }
                CardShell {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .clickable { meshVoiceOpen = true }
                            .padding(horizontal = 15.dp, vertical = 12.dp),
                    ) {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                            modifier = Modifier.weight(1f),
                        ) {
                            Text(
                                text = "🎤 全组网语音遥控",
                                color = colors.foreground,
                                fontSize = 14.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                text = "一句语音切换并操控组网内所有在线电脑与手机",
                                color = colors.mutedForeground,
                                fontSize = 11.5.sp,
                            )
                        }
                        SmallButton(label = "打开声控", enabled = true) {
                            meshVoiceOpen = true
                        }
                    }
                }
                if (meshVoiceOpen) {
                    MeshLiveControlSheet(
                        context = context,
                        onDismiss = { meshVoiceOpen = false },
                    )
                }
                MeshSettingsCard(
                    context = context,
                    onEndpointsChanged = onServerConfigChanged,
                    showPeerList = false,
                )
                StandaloneRemoteControlCard(context = context)
                CardShell {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clickable { advancedExpanded = !advancedExpanded }
                            .padding(horizontal = 15.dp, vertical = 12.dp),
                    ) {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                            modifier = Modifier.weight(1f),
                        ) {
                            Text(
                                text = "高级：局域网主机列表与本机内核",
                                color = colors.foreground,
                                fontSize = 13.5.sp,
                                fontWeight = FontWeight.Medium,
                            )
                            Text(
                                text = "本地/局域网主机发现与 KernelSU chroot 服务端",
                                color = colors.mutedForeground,
                                fontSize = 11.5.sp,
                            )
                        }
                        Text(
                            text = if (advancedExpanded) "收起" else "展开",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                        )
                    }
                }
                if (advancedExpanded) {
                    HostSwitcherCard(
                        context = context,
                        serverConfigRevision = serverConfigRevision,
                        onHostsChanged = onServerConfigChanged,
                    )
                    LocalRootServerCard(
                        context = context,
                        onEndpointsChanged = onServerConfigChanged,
                    )
                }
            }

            SettingsSubPage.Network -> SettingsSubScreen(
                title = "网络管理",
                subtitle = "虚拟网卡 (TUN)、出口代理、子网路由与内网跳板",
                onBack = { openSubPage(SettingsSubPage.Home) },
            ) {
                NetworkManagementPanel(
                    context = context,
                    serverConfigRevision = serverConfigRevision,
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

            SettingsSubPage.Vault -> SettingsSubScreen(
                title = "外部系统凭证 (Vault)",
                subtitle = "AES-256-GCM 静态加密托管与安全解密复制",
                onBack = { openSubPage(SettingsSubPage.Home) },
            ) {
                CredentialsVaultPanel()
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

            SettingsSubPage.PetAndLauncher -> SettingsSubScreen(
                title = "Astmora 智能中枢与桌面",
                subtitle = "机器人智能中枢核心、跨端操控与旗舰系统主屏幕",
                onBack = { openSubPage(SettingsSubPage.Home) },
            ) {
                AstmoraCoreOverlayCard(context)
                AiSystemLauncherCard(context)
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
                title = "本机权限与无障碍",
                subtitle = "无障碍识屏手势与本机远控权限",
                onBack = { openSubPage(SettingsSubPage.Home) },
            ) {
                AccessibilityControlCard(context)
                ControlProjectionCard(context)
                CardShell {
                    SettingsNavRow(
                        icon = R.drawable.ic_lucide_server,
                        title = "设备与远程操控列表",
                        subtitle = "已合并主机切换、局域网发现、Mesh 组网、远程操控与多端设备",
                        badge = "前往",
                        active = true,
                        onClick = { openSubPage(SettingsSubPage.Server) },
                    )
                }
            }

            SettingsSubPage.About -> SettingsSubScreen(
                title = "关于 Astmora",
                subtitle = "版本信息、发布中心与软件更新",
                onBack = { openSubPage(SettingsSubPage.Home) },
            ) {
                AboutAppInfoCard(context)
                SectionLabel("软件更新")
                UpdateCard(context, serverConfigRevision)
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
                WorkbenchBarIconButton(
                    iconRes = R.drawable.ic_lucide_chevron_left,
                    contentDescription = "返回设置",
                    size = 36.dp,
                    iconSize = 18.dp,
                    modifier = Modifier.padding(end = 6.dp),
                    onClick = onBack,
                )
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
            .bouncyClickable(pressedScale = 0.99f, onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 13.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(36.dp)
                .clip(RoundedCornerShape(10.dp))
                .background(if (active) colors.brand.copy(alpha = 0.14f) else colors.muted.copy(alpha = 0.85f)),
        ) {
            Icon(
                painter = painterResource(icon),
                contentDescription = null,
                tint = if (active) colors.brandBright else colors.foreground,
                modifier = Modifier.size(18.dp),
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
                fontSize = 12.5.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (badge.isNotBlank()) {
            Box(
                modifier = Modifier
                    .clip(RoundedCornerShape(999.dp))
                    .background(if (active) colors.brand.copy(alpha = 0.13f) else colors.muted.copy(alpha = 0.8f))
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
            tint = colors.extraMuted.copy(alpha = 0.7f),
            modifier = Modifier.size(15.dp),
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
                            label = if (busyAction == "upgrade") "更新内核中…" else "更新内核",
                            enabled = busyAction.isEmpty(),
                        ) {
                            scope.launch {
                                busyAction = "upgrade"
                                actionFeedback = "正在检查并更新本机 chroot 内核…"
                                LocalRootServerController.upgradeBinaryFromReleases(
                                    context = context,
                                    onStatus = { msg -> actionFeedback = msg },
                                ).fold(
                                    onSuccess = { (ver, nextStatus) ->
                                        status = nextStatus
                                        actionFeedback = "本机内核已升级到 $ver 并重启完成"
                                        onEndpointsChanged()
                                        Toast.makeText(context, "本机内核已升级到 $ver", Toast.LENGTH_SHORT).show()
                                    },
                                    onFailure = { err ->
                                        actionFeedback = err.message ?: "更新本机内核失败"
                                    },
                                )
                                busyAction = ""
                            }
                        }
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
    if (parseAstmoraMeshGroupInput(clean) != null) {
        val localBase = LocalMeshClient.resolveLocalBaseUrl()
        return LocalMeshClient.joinMeshGroup(localBase, clean).map { group ->
            group.name to ServerEndpointStore.endpoints(context)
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
            parseAstmoraMeshGroupInput(clean) != null ||
            isAstmoraMeshPairUri(clean) ||
            (target != null && target.baseUrl.isNotBlank() && clean.isNotEmpty() && clean.none { it.isWhitespace() })
        if (validScan) {
            submitPairing(clean)
        } else {
            errorMessage = "未识别为有效的分组邀请二维码（MG-... / astmora://mesh-group?...）或主机配对链接"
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
    val themeVariants = listOf(
        WorkbenchThemeMode.Ivory to WorkbenchThemeMode.Ivory.label,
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
                        text = "主题配色变体",
                        color = colors.foreground,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.Normal,
                    )
                    Text(
                        text = "支持暖纸浅色、默认青松深色，以及冷灰、午夜、暖陶、雾蓝与纯黑",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                    )
                }
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    themeVariants.forEach { (option, label) ->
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
    val typo = LocalWorkbenchTypography.current
    Text(
        text = text,
        color = colors.mutedForeground,
        style = typo.sectionTitle,
        modifier = Modifier.padding(start = 6.dp, top = 2.dp),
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
private fun ControlProjectionCard(context: Context) {
    val colors = LocalWorkbenchColors.current
    val projectionActive by ControlMediaProjectionService.projectionActiveFlow.collectAsState()
    var shellPrivileged by remember { mutableStateOf(AndroidControlExecutor.isShellAlive()) }
    OnResumeEffect {
        shellPrivileged = AndroidControlExecutor.isShellAlive()
    }
    val projectionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        val data = result.data
        if (result.resultCode == Activity.RESULT_OK && data != null) {
            ControlMediaProjectionService.startWithConsent(context, result.resultCode, data)
        } else {
            ControlMediaProjectionService.recordUserCancelled()
            Toast.makeText(context, "已取消流畅投屏授权", Toast.LENGTH_SHORT).show()
        }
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
                    text = "流畅远控投屏 (H.264)",
                    color = colors.foreground,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.Medium,
                )
                Text(
                    text = when {
                        shellPrivileged -> "已处于 Root / Shizuku 特权模式，支持免弹窗高帧率远控"
                        projectionActive -> "免 Root 硬件 H.264 投屏已就绪，电脑端连接将自动启用流畅画面"
                        else -> "无 Root / Shizuku 手机远控必开：点一次授权即可开启 60fps 硬件 H.264 流畅画面"
                    },
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 2.dp),
                )
            }
            TextButton(
                label = when {
                    shellPrivileged -> "特权已开"
                    projectionActive -> "停止投屏"
                    else -> "开启授权"
                },
                enabled = !shellPrivileged,
            ) {
                if (projectionActive) {
                    ControlMediaProjectionService.stopService(context)
                    Toast.makeText(context, "已关闭流畅投屏授权", Toast.LENGTH_SHORT).show()
                } else {
                    val mgr = context.getSystemService(MediaProjectionManager::class.java)
                    if (mgr == null) {
                        Toast.makeText(context, "当前设备不支持 MediaProjection 投屏", Toast.LENGTH_SHORT).show()
                    } else {
                        runCatching {
                            projectionLauncher.launch(ControlMediaProjectionService.createCaptureIntent(mgr))
                        }.onFailure {
                            Toast.makeText(context, "无法拉起系统投屏授权框", Toast.LENGTH_SHORT).show()
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun AstmoraCoreOverlayCard(context: Context) {
    val colors = LocalWorkbenchColors.current
    var canDraw by remember { mutableStateOf(AstmoraOverlayService.canDraw(context)) }
    var running by remember { mutableStateOf(AstmoraOverlayService.running()) }
    var coreEnabled by remember { mutableStateOf(OverlayPreferences.isCoreRobotEnabled(context)) }
    var tapOpensHub by remember {
        mutableStateOf(
            OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_TAP) ==
                OverlayPreferences.ACTION_LIVE_PET,
        )
    }

    OnResumeEffect {
        canDraw = AstmoraOverlayService.canDraw(context)
        running = AstmoraOverlayService.running()
        coreEnabled = OverlayPreferences.isCoreRobotEnabled(context)
        tapOpensHub = OverlayPreferences.getGestureAction(context, OverlayPreferences.KEY_TAP) ==
            OverlayPreferences.ACTION_LIVE_PET
    }

    CardShell {
        Column(modifier = Modifier.fillMaxWidth()) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 13.dp),
            ) {
                AstmoraCoreAvatar(
                    mood = if (running) AstmoraCoreMood.Standby else AstmoraCoreMood.Drive,
                    modifier = Modifier.size(44.dp),
                )
                Spacer(modifier = Modifier.width(10.dp))
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = "全局「智能中枢」悬浮核心",
                        color = colors.foreground,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "陶瓷黑曜石机器人核心常驻边缘，在任意应用内一键呼出智能中枢与控屏",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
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
                                running = started
                            }
                        },
                    )
                } else {
                    SmallButton(label = "去授权", enabled = true) {
                        runCatching {
                            context.startActivity(
                                Intent(
                                    Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                                    Uri.fromParts("package", context.packageName, null),
                                ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                            )
                        }
                    }
                }
            }

            CopilotDivider(colors)
            CopilotSwitchRow(
                title = "机器人核心外观",
                subtitle = "关闭后切换为极简磨砂玻璃微球",
                checked = coreEnabled,
                colors = colors,
            ) { next ->
                coreEnabled = next
                OverlayPreferences.setCoreRobotEnabled(context, next)
                AstmoraOverlayService.onCoreStyleChanged()
            }

            CopilotDivider(colors)
            CopilotSwitchRow(
                title = "单击直开智能中枢",
                subtitle = "开启后轻点直接唤起统一智能中枢半屏；关闭恢复最近任务",
                checked = tapOpensHub,
                colors = colors,
            ) { next ->
                tapOpensHub = next
                OverlayPreferences.setGestureAction(
                    context,
                    OverlayPreferences.KEY_TAP,
                    if (next) OverlayPreferences.ACTION_LIVE_PET else OverlayPreferences.ACTION_RECENTS,
                )
            }

            CopilotDivider(colors)
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 11.dp),
            ) {
                SmallButton(label = "呼出智能中枢", enabled = canDraw) {
                    AstmoraOverlayService.openHubOverlay(context, false)
                }
                SmallButton(label = "语音指令", enabled = canDraw) {
                    AstmoraOverlayService.openHubOverlay(context, true)
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AiSystemLauncherCard(context: Context) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    var homeState by remember { mutableStateOf(AstmoraLauncherController.getHomeState(context)) }
    var diag by remember { mutableStateOf(AstmoraLauncherController.diagnoseHomeRegistration(context)) }
    var launcherCfg by remember { mutableStateOf(AstmoraLauncherPreferences.read(context)) }
    val aliasEnabled = homeState != LauncherHomeState.Disabled

    fun refreshState() {
        homeState = AstmoraLauncherController.getHomeState(context)
        diag = AstmoraLauncherController.diagnoseHomeRegistration(context)
        launcherCfg = AstmoraLauncherPreferences.read(context)
    }

    val roleHomeLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        refreshState()
        if (result.resultCode == Activity.RESULT_OK || homeState == LauncherHomeState.ActiveDefault) {
            Toast.makeText(context, "已将 Astmora 设为默认系统桌面", Toast.LENGTH_SHORT).show()
        } else if (!AstmoraLauncherController.openHomeSettings(context)) {
            Toast.makeText(context, "系统未授权默认桌面，请到系统设置手动切换", Toast.LENGTH_SHORT).show()
        }
    }

    OnResumeEffect {
        refreshState()
    }

    val stateBadge = when (homeState) {
        LauncherHomeState.ActiveDefault -> "已设为默认桌面"
        LauncherHomeState.EnabledNotDefault -> "已注册系统桌面候选，待设为默认"
        LauncherHomeState.Disabled -> "已隐藏候选入口（不影响原桌面）"
    }
    val badgeColor = when (homeState) {
        LauncherHomeState.ActiveDefault -> colors.statusOnline
        LauncherHomeState.EnabledNotDefault -> colors.statusWarning
        LauncherHomeState.Disabled -> colors.mutedForeground
    }

    val diagText = buildString {
        if (!diag.componentEnabled) {
            append("候选入口已关闭，打开上方开关即可重新注册。")
        } else if (diag.roleHomeHeld || homeState == LauncherHomeState.ActiveDefault) {
            append("系统校验通过：Astmora 当前已持有默认主屏幕角色 (ROLE_HOME)。")
        } else if (diag.registeredInSystemQuery) {
            append("系统已发现 Astmora 桌面候选（共 ${diag.candidateCount} 个桌面")
            diag.currentDefaultPackage?.let { append("，当前默认：$it") }
            append("）。如系统「默认主屏幕应用」仍只显示原厂桌面，属于 ColorOS/国行 ROM 屏蔽三方桌面列表，可点「设为默认桌面」尝试系统 Role 弹窗。")
        } else {
            append("桌面入口已启用但尚未被系统索引，请重新打开系统默认应用页或重启一次应用。")
        }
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
                    verticalArrangement = Arrangement.spacedBy(3.dp),
                    modifier = Modifier.weight(1f).padding(end = 10.dp),
                ) {
                    Text(
                        text = "Astmora AI 系统桌面 (HOME)",
                        color = colors.foreground,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = stateBadge,
                        color = badgeColor,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
                WorkbenchSwitch(
                    checked = aliasEnabled,
                    onCheckedChange = { next ->
                        scope.launch {
                            val ok = withContext(Dispatchers.IO) {
                                AstmoraLauncherController.setHomeAliasEnabled(context, next)
                            }
                            if (!ok) {
                                Toast.makeText(context, "切换桌面入口失败", Toast.LENGTH_SHORT).show()
                            }
                            refreshState()
                        }
                    },
                )
            }

            CopilotDivider(colors)
            Text(
                text = "原生旗舰级 AI 智能中枢桌面（零 WebView 秒开）：负一屏为机器人智能中枢总控台（实时任务进度流 + Actions / Skills / Remote 跨端远控），主屏极简清爽配底部黑曜石面罩核心胶囊，支持离线原子秒控与独立视觉/无障碍自动控屏。关闭上方开关即可随时无痕退回原厂桌面。",
                color = colors.mutedForeground,
                fontSize = 12.sp,
                lineHeight = 17.sp,
                modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
            )

            CopilotDivider(colors)
            Text(
                text = diagText,
                color = if (diag.registeredInSystemQuery) colors.brand else colors.mutedForeground,
                fontSize = 11.5.sp,
                lineHeight = 16.sp,
                modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
            )

            CopilotDivider(colors)
            Column(
                verticalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 10.dp),
            ) {
                Text(
                    text = "按 Home 键默认主屏",
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    listOf(0 to "智能中枢", 1 to "极简主屏", 2 to "小组件屏").forEach { (pageIdx, label) ->
                        val selected = launcherCfg.defaultHomePage == pageIdx
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .clip(RoundedCornerShape(10.dp))
                                .background(if (selected) colors.brand.copy(alpha = 0.16f) else colors.muted.copy(alpha = 0.45f))
                                .border(
                                    1.dp,
                                    if (selected) colors.brand else colors.border,
                                    RoundedCornerShape(10.dp),
                                )
                                .clickable {
                                    AstmoraLauncherPreferences.setDefaultHomePage(context, pageIdx)
                                    launcherCfg = AstmoraLauncherPreferences.read(context)
                                }
                                .padding(vertical = 8.dp),
                        ) {
                            Text(
                                text = label,
                                color = if (selected) colors.brand else colors.foreground,
                                fontSize = 12.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            )
                        }
                    }
                }

                Text(
                    text = "壁纸遮罩风格",
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                )
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                    LauncherBackdropStyle.entries.forEach { style ->
                        val selected = launcherCfg.backdropStyle == style
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .clip(RoundedCornerShape(10.dp))
                                .background(if (selected) colors.brand.copy(alpha = 0.16f) else colors.muted.copy(alpha = 0.45f))
                                .border(
                                    1.dp,
                                    if (selected) colors.brand else colors.border,
                                    RoundedCornerShape(10.dp),
                                )
                                .clickable {
                                    AstmoraLauncherPreferences.setBackdropStyle(context, style)
                                    launcherCfg = AstmoraLauncherPreferences.read(context)
                                }
                                .padding(vertical = 7.dp),
                        ) {
                            Text(
                                text = style.label,
                                color = if (selected) colors.brand else colors.foreground,
                                fontSize = 11.5.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            )
                        }
                    }
                }
            }

            CopilotDivider(colors)
            CopilotSwitchRow(
                title = "工位摆件：充电时保持亮屏",
                subtitle = "备用机或平板插电留在桌面时自动常亮，随时语音唤醒智能中枢",
                checked = launcherCfg.keepScreenOnCharging,
                colors = colors,
            ) { next ->
                AstmoraLauncherPreferences.setKeepScreenOnCharging(context, next)
                launcherCfg = AstmoraLauncherPreferences.read(context)
            }

            CopilotDivider(colors)
            CopilotSwitchRow(
                title = "双击桌面时钟/空白处锁屏",
                subtitle = "需启用 Astmora 无障碍服务",
                checked = launcherCfg.doubleTapToLock,
                colors = colors,
            ) { next ->
                AstmoraLauncherPreferences.setDoubleTapToLock(context, next)
                launcherCfg = AstmoraLauncherPreferences.read(context)
            }

            CopilotDivider(colors)
            CopilotSwitchRow(
                title = "桌面下滑展开系统通知栏",
                subtitle = "在主页顶部下滑直接拉下通知中心",
                checked = launcherCfg.swipeDownNotifications,
                colors = colors,
            ) { next ->
                AstmoraLauncherPreferences.setSwipeDownNotifications(context, next)
                launcherCfg = AstmoraLauncherPreferences.read(context)
            }

            CopilotDivider(colors)
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 11.dp),
            ) {
                SmallButton(
                    label = "设为默认桌面",
                    enabled = aliasEnabled,
                ) {
                    val roleIntent = AstmoraLauncherController.buildRoleHomeRequestIntent(context)
                    if (roleIntent != null) {
                        val launched = runCatching {
                            roleHomeLauncher.launch(roleIntent)
                            true
                        }.getOrDefault(false)
                        if (!launched && !AstmoraLauncherController.openHomeSettings(context)) {
                            Toast.makeText(context, "无法打开默认主屏幕设置", Toast.LENGTH_SHORT).show()
                        }
                    } else if (!AstmoraLauncherController.openHomeSettings(context)) {
                        Toast.makeText(context, "无法打开默认主屏幕设置", Toast.LENGTH_SHORT).show()
                    }
                }
                SmallButton(
                    label = "系统默认应用页",
                    enabled = aliasEnabled,
                ) {
                    if (!AstmoraLauncherController.openHomeSettings(context)) {
                        Toast.makeText(context, "无法打开默认主屏幕设置", Toast.LENGTH_SHORT).show()
                    }
                }
                SmallButton(
                    label = "立即预览",
                    enabled = true,
                ) {
                    if (!AstmoraLauncherController.openHomePreview(context)) {
                        Toast.makeText(context, "无法启动 AI 桌面预览", Toast.LENGTH_SHORT).show()
                    }
                }
                SmallButton(
                    label = "更换壁纸",
                    enabled = true,
                ) {
                    if (!AstmoraLauncherController.openWallpaperPicker(context)) {
                        Toast.makeText(context, "无法打开壁纸选择器", Toast.LENGTH_SHORT).show()
                    }
                }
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
                subtitle = "默认打开系统最近任务列表（可改为直开智能中枢）",
                selectedAction = tapAction,
                options = listOf(
                    OverlayPreferences.ACTION_LIVE_PET,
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
                    OverlayPreferences.ACTION_LIVE_PET,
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
                    OverlayPreferences.ACTION_LIVE_PET,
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
                    OverlayPreferences.ACTION_LIVE_PET,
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
                    OverlayPreferences.ACTION_LIVE_PET,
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
            .padding(start = 62.dp, end = 14.dp)
            .fillMaxWidth()
            .height(0.6.dp)
            .background(colors.border.copy(alpha = 0.52f)),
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
private fun AboutAppInfoCard(context: Context) {
    val colors = LocalWorkbenchColors.current
    val releaseBase = BuildConfig.RELEASES_BASE_URL.trim().trimEnd('/').ifEmpty { "https://dl.astmora.ai" }
    val releaseSlug = BuildConfig.RELEASES_APP_SLUG.trim().ifEmpty { "astmora" }
    val isDevTrack = BuildConfig.RELEASES_CHANNEL.equals("dev", ignoreCase = true)
    val releasePageUrl = "$releaseBase/apps/$releaseSlug"
    val siblingSlug = if (isDevTrack) "astmora" else "astmora-dev"
    val siblingPageUrl = "$releaseBase/apps/$siblingSlug"
    val openUrl: (String) -> Unit = { target ->
        runCatching {
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(target)).apply {
                if (context !is Activity) addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(intent)
        }.onFailure {
            Toast.makeText(context, "无法打开发布中心：$target", Toast.LENGTH_SHORT).show()
        }
    }

    CardShell {
        Column(modifier = Modifier.fillMaxWidth()) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 14.dp),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(42.dp)
                        .clip(RoundedCornerShape(11.dp))
                        .background(colors.brand.copy(alpha = 0.14f)),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_stat_astmora),
                        contentDescription = null,
                        tint = colors.brandBright,
                        modifier = Modifier.size(22.dp),
                    )
                }
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text(
                            text = if (isDevTrack) "Astmora Dev" else "Astmora",
                            color = colors.foreground,
                            fontSize = 16.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Box(
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(colors.muted)
                                .padding(horizontal = 8.dp, vertical = 2.dp),
                        ) {
                            Text(
                                text = "v${BuildConfig.VERSION_NAME}",
                                color = colors.mutedForeground,
                                fontSize = 11.sp,
                                fontFamily = FontFamily.Monospace,
                                fontWeight = FontWeight.Medium,
                            )
                        }
                        Box(
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(
                                    if (isDevTrack) Color(0x26F59E0B) else Color(0x2610B981),
                                )
                                .padding(horizontal = 7.dp, vertical = 2.dp),
                        ) {
                            Text(
                                text = BuildConfig.RELEASE_TRACK_LABEL,
                                color = if (isDevTrack) Color(0xFFF59E0B) else Color(0xFF10B981),
                                fontSize = 10.5f.sp,
                                fontWeight = FontWeight.Medium,
                            )
                        }
                    }
                    Text(
                        text = "跨端 AI 智能体工作台 · 多设备协同与自托管中枢",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            CopilotDivider(colors)
            AboutInfoRow(
                label = "当前版本",
                value = "v${BuildConfig.VERSION_NAME} (${BuildConfig.VERSION_CODE})",
                colors = colors,
            )
            CopilotDivider(colors)
            AboutInfoRow(
                label = "包名与更新通道",
                value = "${BuildConfig.APPLICATION_ID} · ${BuildConfig.RELEASES_CHANNEL}",
                colors = colors,
            )
            CopilotDivider(colors)
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable { openUrl(releasePageUrl) }
                    .padding(horizontal = 14.dp, vertical = 12.dp),
            ) {
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Text(
                        text = if (isDevTrack) "开发版发布中心" else "正式版发布中心",
                        color = colors.foreground,
                        fontSize = 13.5f.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    Text(
                        text = releasePageUrl,
                        color = colors.mutedForeground,
                        fontSize = 11.5f.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_chevron_right),
                    contentDescription = null,
                    tint = colors.extraMuted,
                    modifier = Modifier.size(16.dp),
                )
            }
            CopilotDivider(colors)
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable { openUrl(siblingPageUrl) }
                    .padding(horizontal = 14.dp, vertical = 12.dp),
            ) {
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Text(
                        text = if (isDevTrack) "获取正式版（可共存安装）" else "获取开发版（可共存安装）",
                        color = colors.foreground,
                        fontSize = 13.5f.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    Text(
                        text = siblingPageUrl,
                        color = colors.mutedForeground,
                        fontSize = 11.5f.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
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
    }
}

@Composable
private fun AboutInfoRow(
    label: String,
    value: String,
    colors: WorkbenchColors,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 14.dp, vertical = 11.dp),
    ) {
        Text(
            text = label,
            color = colors.mutedForeground,
            fontSize = 13.sp,
        )
        Text(
            text = value,
            color = colors.foreground,
            fontSize = 12.5f.sp,
            fontFamily = FontFamily.Monospace,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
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
