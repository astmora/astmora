package ai.astmora.workbench.launcher

import android.Manifest
import android.appwidget.AppWidgetProviderInfo
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Rect
import android.view.View
import android.widget.FrameLayout
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Velocity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import ai.astmora.workbench.AstmoraCoreAvatar
import ai.astmora.workbench.AstmoraNotificationListenerService
import ai.astmora.workbench.MeshLiveVoiceClient
import ai.astmora.workbench.OverlayPreferences
import ai.astmora.workbench.R
import ai.astmora.workbench.ServerEndpointStore
import ai.astmora.workbench.resolveAstmoraCoreMood
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.math.absoluteValue

private data class SelectedAppMenuState(
    val app: LauncherAppEntry,
    val fromHomeGrid: Boolean,
)

private data class AddToFolderDialogState(
    val app: LauncherAppEntry?,
)

private sealed interface HomeGridSlot {
    data class FolderSlot(val folder: LauncherFolderEntry) : HomeGridSlot
    data class AppSlot(val app: LauncherAppEntry) : HomeGridSlot
}

/**
 * Flagship iOS 18 / OriginOS 5 / ColorOS 15 inspired AI System Desktop:
 * - Sculpted editorial Light-weight clock + monochrome status glance + balanced 4x4 floating retina grid.
 * - Centered jewel-like frosted AI Pill (inspired by iOS Search pill) — eliminates "two stacked sausages".
 * - Uniform frosted floating Dock with generous corner breathing room.
 * - Real 1:1 finger-tracking App Drawer physics with zero ghosting & continuous hardware wallpaper blur.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun AstmoraHomeScreen(
    context: Context,
    previewMode: Boolean,
    homeSignalVersion: Int,
    isResumed: Boolean,
    batteryPercent: Int,
    isCharging: Boolean,
    wallpaperAccentArgb: Int?,
    wallpaperLightHint: Boolean,
    widgetManager: LauncherWidgetManager,
    widgetRevision: Int,
    onRequestAddWidget: (AppWidgetProviderInfo) -> Unit,
    onLauncherConfigChanged: () -> Unit,
    onBackdropBlurRequested: (Int) -> Unit,
    onExitPreview: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val density = LocalDensity.current
    val haptics = LocalHapticFeedback.current
    val liveClient = remember(context.applicationContext) { MeshLiveVoiceClient(context) }
    val robotVoiceEngine = remember(context.applicationContext) { AstmoraRobotVoiceEngine(context) }
    val ui by liveClient.state.collectAsState()
    val robotState by robotVoiceEngine.state.collectAsState()
    val phoneAgentState by OnDevicePhoneAgent.state.collectAsState()
    val mood = remember(ui, phoneAgentState) { resolveAstmoraCoreMood(ui, phoneAgentState) }

    var launcherConfig by remember { mutableStateOf(AstmoraLauncherPreferences.read(context)) }
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
    var installedApps by remember { mutableStateOf<List<LauncherAppEntry>>(emptyList()) }
    var skills by remember { mutableStateOf(LauncherSkillsStore.loadSkills(context)) }
    var badgeCounts by remember { mutableStateOf<Map<String, Int>>(AstmoraNotificationListenerService.currentBadgeCounts()) }
    var pinnedPackages by remember { mutableStateOf(OverlayPreferences.pinnedPackages(context)) }
    var recentPackages by remember { mutableStateOf(OverlayPreferences.recentPackages(context)) }

    // Continuous 1:1 finger-driven App Drawer progress (0f = closed, 1f = fully open)
    val drawerProgress = remember { Animatable(0f) }
    var pendingDrawerCollapse by remember { mutableStateOf(false) }
    var drawerQuery by remember { mutableStateOf("") }
    var aiSheetOpen by remember { mutableStateOf(false) }
    var aiSheetAutoVoice by remember { mutableStateOf(false) }
    var aiSheetOpenConfig by remember { mutableStateOf(false) }
    var customizeSheetOpen by remember { mutableStateOf(false) }
    var widgetPickerOpen by remember { mutableStateOf(false) }
    var widgetEditMode by remember { mutableStateOf(false) }
    var appMenuState by remember { mutableStateOf<SelectedAppMenuState?>(null) }
    var expandedFolderId by remember { mutableStateOf<String?>(null) }
    var addToFolderState by remember { mutableStateOf<AddToFolderDialogState?>(null) }
    var standByModeOpen by remember { mutableStateOf(false) }

    var hasEverPaused by remember { mutableStateOf(false) }
    val homeMotionScale = remember { Animatable(1f) }
    val homeMotionAlpha = remember { Animatable(1f) }

    val pagerState = rememberPagerState(
        initialPage = launcherConfig.defaultHomePage.coerceIn(0, 2),
        pageCount = { 3 },
    )

    val drawerOpen = drawerProgress.value > 0.01f
    val modalOverlayOpen = aiSheetOpen || customizeSheetOpen || widgetPickerOpen ||
        appMenuState != null || expandedFolderId != null || addToFolderState != null || standByModeOpen
    val modalRecession by animateFloatAsState(
        targetValue = if (modalOverlayOpen) 1f else 0f,
        animationSpec = spring(dampingRatio = 0.86f, stiffness = 400f),
        label = "modalRecession",
    )

    val targetBlurPx = (maxOf(drawerProgress.value, modalRecession) * 72f).toInt().coerceIn(0, 76)
    LaunchedEffect(targetBlurPx / 4) {
        onBackdropBlurRequested(targetBlurPx)
    }

    val drawerSpring = remember { spring<Float>(dampingRatio = 0.88f, stiffness = 380f) }

    fun openDrawerAnimated(withHaptic: Boolean = true) {
        pinnedPackages = OverlayPreferences.pinnedPackages(context)
        recentPackages = OverlayPreferences.recentPackages(context)
        if (withHaptic) haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        scope.launch { drawerProgress.animateTo(1f, drawerSpring) }
    }

    fun closeDrawerAnimated() {
        drawerQuery = ""
        scope.launch { drawerProgress.animateTo(0f, drawerSpring) }
    }

    fun settleDrawerAfterDrag(velocityY: Float = 0f) {
        val cur = drawerProgress.value
        val shouldOpen = when {
            velocityY < -620f -> true
            velocityY > 620f -> false
            else -> cur >= 0.24f
        }
        if (shouldOpen) {
            openDrawerAnimated(withHaptic = cur < 0.85f)
        } else {
            closeDrawerAnimated()
        }
    }

    fun launchAppWithChoreography(
        app: LauncherAppEntry,
        anchorView: View,
        bounds: Rect?,
        fromDrawer: Boolean = false,
    ) {
        if (fromDrawer) pendingDrawerCollapse = true
        scope.launch {
            homeMotionScale.animateTo(
                targetValue = 1.04f,
                animationSpec = spring(dampingRatio = 0.90f, stiffness = 600f),
            )
        }
        LauncherAppRepository.launchApp(context, app, anchorView, bounds)
        scope.launch {
            delay(420L)
            if (pendingDrawerCollapse) {
                drawerProgress.snapTo(0f)
                drawerQuery = ""
                pendingDrawerCollapse = false
            }
            if (isResumed) {
                homeMotionScale.animateTo(1f, spring(dampingRatio = 0.82f, stiffness = 360f))
            }
        }
    }

    val micLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) {
            liveClient.toggleVoiceListening(context)
        } else {
            Toast.makeText(context, "需要麦克风权限才能语音操控智能中枢", Toast.LENGTH_SHORT).show()
        }
    }

    fun sendToLivingRobot(rawText: String) {
        robotVoiceEngine.submitUserInput(
            rawText = rawText,
            installedApps = installedApps,
            batteryPercent = batteryPercent,
            isCharging = isCharging,
            hasRemoteServerConnected = ui.wsConnected,
            onDelegateToRemoteServer = { cmd -> liveClient.sendCommand(cmd) },
        )
    }

    val robotMicLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) {
            robotVoiceEngine.toggleListening { spoken -> sendToLivingRobot(spoken) }
        } else {
            Toast.makeText(context, "需要麦克风权限才能与机器人语音对话", Toast.LENGTH_SHORT).show()
        }
    }

    fun toggleRobotVoice() {
        val granted = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.RECORD_AUDIO,
        ) == PackageManager.PERMISSION_GRANTED
        if (granted) {
            robotVoiceEngine.toggleListening { spoken -> sendToLivingRobot(spoken) }
        } else {
            robotMicLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    fun openAiSheet(startVoice: Boolean, openConfig: Boolean = false) {
        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        aiSheetAutoVoice = startVoice
        aiSheetOpenConfig = openConfig
        aiSheetOpen = true
    }

    fun toggleVoice() {
        val granted = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.RECORD_AUDIO,
        ) == PackageManager.PERMISSION_GRANTED
        if (granted) {
            liveClient.toggleVoiceListening(context)
        } else {
            micLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    fun handleDoubleTapLock() {
        if (!launcherConfig.doubleTapToLock) return
        if (AstmoraLauncherController.lockScreen()) return
        scope.launch {
            val rootOk = withContext(Dispatchers.IO) { RootSystemBridge.lockScreenBlocking().ok }
            if (!rootOk) {
                Toast.makeText(context, "请先开启 Astmora 无障碍服务或授予 Root 权限以启用双击锁屏", Toast.LENGTH_SHORT).show()
            }
        }
    }

    fun handleSwipeDownNotifications() {
        if (!launcherConfig.swipeDownNotifications) return
        AstmoraLauncherController.expandNotifications(context)
    }

    fun tryDispatchSmartCommand(rawCommand: String): Boolean {
        val cmd = rawCommand.trim()
        if (cmd.isEmpty()) return false

        val localAction = LauncherLocalCommandRouter.parseLocalAction(cmd, installedApps)
        if (localAction != null) {
            if (localAction is LocalLauncherAction.OpenApp) {
                val outcome = LauncherLocalCommandRouter.execute(context, localAction)
                liveClient.recordLocalAction(cmd, outcome.message, outcome.ok)
                if (outcome.ok) aiSheetOpen = false
            } else {
                scope.launch {
                    val outcome = LauncherLocalCommandRouter.executeAsync(context, localAction)
                    liveClient.recordLocalAction(cmd, outcome.message, outcome.ok)
                }
            }
            return true
        }

        val onDeviceCfg = OnDeviceLlmStore.read(context)
        if (onDeviceCfg.configured) {
            OnDevicePhoneAgent.startGoal(context, cmd, installedApps)
            scope.launch {
                delay(240L)
                if (OnDevicePhoneAgent.state.value.running) {
                    aiSheetOpen = false
                }
            }
            return true
        }

        if (ui.wsConnected) {
            return false
        }

        liveClient.recordLocalAction(
            commandText = cmd,
            replyText = "要自动操作手机完成复杂任务，请点右上角 ⚙️ 配置本机大模型 API Key（支持 DeepSeek/方舟/千问/OpenAI），或在工作台连接 Astmora 主机。",
            ok = false,
        )
        return true
    }

    fun submitCommand(rawCommand: String) {
        val cmd = rawCommand.trim()
        if (cmd.isEmpty()) return
        if (tryDispatchSmartCommand(cmd)) return
        liveClient.sendCommand(cmd)
    }

    LaunchedEffect(installedApps, ui.wsConnected) {
        liveClient.localCommandInterceptor = { spoken -> tryDispatchSmartCommand(spoken) }
    }

    DisposableEffect(context) {
        val unregister = LauncherAppRepository.observePackageChanges(context) {
            scope.launch {
                installedApps = LauncherAppRepository.loadInstalledApps(context)
                widgetManager.pruneMissingWidgets(context)
                launcherConfig = AstmoraLauncherPreferences.read(context)
            }
        }
        onDispose { unregister() }
    }

    DisposableEffect(Unit) {
        val listener = AstmoraNotificationListenerService.BadgeListener { counts ->
            badgeCounts = counts
        }
        AstmoraNotificationListenerService.addBadgeListener(listener)
        onDispose {
            AstmoraNotificationListenerService.removeBadgeListener(listener)
        }
    }

    LaunchedEffect(Unit) {
        if (ServerEndpointStore.activeHostSpace(context) != null) {
            liveClient.connect(deviceId = "local", deviceName = "本机", isPhone = true)
        }
        installedApps = LauncherAppRepository.loadInstalledApps(context)
        skills = LauncherSkillsStore.loadSkills(context)
    }

    LaunchedEffect(widgetRevision) {
        launcherConfig = AstmoraLauncherPreferences.read(context)
    }

    LaunchedEffect(homeSignalVersion) {
        if (homeSignalVersion > 0) {
            drawerQuery = ""
            aiSheetOpen = false
            customizeSheetOpen = false
            widgetPickerOpen = false
            appMenuState = null
            expandedFolderId = null
            addToFolderState = null
            standByModeOpen = false
            widgetEditMode = false
            pinnedPackages = OverlayPreferences.pinnedPackages(context)
            recentPackages = OverlayPreferences.recentPackages(context)
            launcherConfig = AstmoraLauncherPreferences.read(context)
            launch { drawerProgress.animateTo(0f, drawerSpring) }
            val targetHomePage = launcherConfig.defaultHomePage.coerceIn(0, 2)
            if (pagerState.currentPage != targetHomePage) {
                pagerState.animateScrollToPage(targetHomePage)
            }
        }
    }

    LaunchedEffect(isResumed) {
        if (!isResumed) {
            hasEverPaused = true
            if (pendingDrawerCollapse) {
                drawerProgress.snapTo(0f)
                drawerQuery = ""
                pendingDrawerCollapse = false
            }
            return@LaunchedEffect
        }
        if (hasEverPaused) {
            launch {
                homeMotionScale.snapTo(0.92f)
                homeMotionScale.animateTo(
                    targetValue = 1f,
                    animationSpec = spring(dampingRatio = 0.80f, stiffness = 340f),
                )
            }
            launch {
                homeMotionAlpha.snapTo(0.76f)
                homeMotionAlpha.animateTo(
                    targetValue = 1f,
                    animationSpec = spring(dampingRatio = 0.90f, stiffness = 420f),
                )
            }
        }
        nowMs = System.currentTimeMillis()
        launcherConfig = AstmoraLauncherPreferences.read(context)
        pinnedPackages = OverlayPreferences.pinnedPackages(context)
        recentPackages = OverlayPreferences.recentPackages(context)
        skills = LauncherSkillsStore.loadSkills(context)
        if (ServerEndpointStore.activeHostSpace(context) != null) {
            liveClient.refreshEndpointsAndReconnect(force = false)
        }
        while (true) {
            delay(15_000L)
            nowMs = System.currentTimeMillis()
        }
    }

    DisposableEffect(liveClient, robotVoiceEngine) {
        onDispose {
            liveClient.close()
            robotVoiceEngine.close()
        }
    }

    // Mirror finished remote WS replies & OnDevicePhoneAgent outcomes into the Living Robot's voice
    var lastSpokenAgentResult by remember { mutableStateOf("") }
    LaunchedEffect(phoneAgentState.running, phoneAgentState.lastResult) {
        if (!phoneAgentState.running &&
            phoneAgentState.lastResult.isNotBlank() &&
            phoneAgentState.lastResult != lastSpokenAgentResult
        ) {
            lastSpokenAgentResult = phoneAgentState.lastResult
            if (pagerState.currentPage == 0) {
                robotVoiceEngine.onExternalReplyReceived(phoneAgentState.lastResult, phoneAgentState.lastOk)
            }
        }
    }

    var lastMirroredFeedId by remember { mutableLongStateOf(0L) }
    LaunchedEffect(ui.feed.size) {
        val last = ui.feed.lastOrNull() ?: return@LaunchedEffect
        if (last.id != lastMirroredFeedId && (last.role == "hub" || last.role == "err")) {
            lastMirroredFeedId = last.id
            if (pagerState.currentPage == 0 && robotState.phase == RobotVoicePhase.Thinking) {
                robotVoiceEngine.onExternalReplyReceived(last.text, last.ok)
            }
        }
    }

    LaunchedEffect(pagerState.currentPage, isResumed) {
        if (pagerState.currentPage != 0 || !isResumed) {
            if (robotState.phase == RobotVoicePhase.Listening) {
                robotVoiceEngine.stopListening()
            }
        }
    }

    BackHandler {
        when {
            standByModeOpen -> standByModeOpen = false
            addToFolderState != null -> addToFolderState = null
            expandedFolderId != null -> expandedFolderId = null
            appMenuState != null -> appMenuState = null
            widgetPickerOpen -> widgetPickerOpen = false
            customizeSheetOpen -> customizeSheetOpen = false
            aiSheetOpen -> aiSheetOpen = false
            widgetEditMode -> widgetEditMode = false
            drawerOpen -> closeDrawerAnimated()
            pagerState.currentPage != launcherConfig.defaultHomePage.coerceIn(0, 2) -> {
                scope.launch { pagerState.animateScrollToPage(launcherConfig.defaultHomePage.coerceIn(0, 2)) }
            }
            previewMode -> onExitPreview()
            else -> Unit
        }
    }

    val dockApps = remember(installedApps, pinnedPackages, context.packageName) {
        LauncherAppRepository.resolveDockApps(installedApps, pinnedPackages, context.packageName, 5)
    }
    val dockPackageSet = remember(dockApps) { dockApps.map { it.packageName }.toSet() }
    val page0Widgets = remember(launcherConfig.widgets) { launcherConfig.widgets.take(1) }
    val page1Widgets = remember(launcherConfig.widgets) { launcherConfig.widgets.drop(1) }
    val page0Cap = if (page0Widgets.isEmpty()) 16 else 12

    val appsByPackage = remember(installedApps) { installedApps.associateBy { it.packageName } }
    val visibleFolders = remember(launcherConfig.folders, appsByPackage) {
        launcherConfig.folders
            .map { f -> f.copy(packages = f.packages.filter { appsByPackage.containsKey(it) }) }
            .filter { it.packages.isNotEmpty() }
    }
    val folderPackageSet = remember(visibleFolders) {
        visibleFolders.flatMap { it.packages }.toSet()
    }
    val homeGridApps = remember(installedApps, launcherConfig, dockPackageSet, folderPackageSet) {
        LauncherAppRepository.resolveHomeGridApps(
            apps = installedApps,
            savedHomePackages = launcherConfig.homeApps,
            dockPackages = dockPackageSet + folderPackageSet,
            hiddenPackages = launcherConfig.hiddenPackages,
            initialized = launcherConfig.homeAppsInitialized,
            defaultSeedLimit = 20,
        ).filterNot { folderPackageSet.contains(it.packageName) }
    }
    val homeGridPackageSet = remember(homeGridApps) { homeGridApps.map { it.packageName }.toSet() }
    val page0AppCap = (page0Cap - visibleFolders.size).coerceAtLeast(4)
    val page0Slots = remember(visibleFolders, homeGridApps, page0AppCap) {
        visibleFolders.map { HomeGridSlot.FolderSlot(it) } +
            homeGridApps.take(page0AppCap).map { HomeGridSlot.AppSlot(it) }
    }
    val page1Apps = remember(homeGridApps, page0AppCap) { homeGridApps.drop(page0AppCap) }

    val timeText = remember(nowMs / 60_000L) {
        SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date(nowMs))
    }
    val dateText = remember(nowMs / 60_000L) {
        SimpleDateFormat("M月d日  EEEE", Locale.CHINA).format(Date(nowMs))
    }

    val accentColor = Color(mood.accentArgb)
    val glass = remember(launcherConfig.backdropStyle, accentColor, wallpaperAccentArgb, previewMode, wallpaperLightHint) {
        buildLauncherGlassPalette(
            backdropStyle = launcherConfig.backdropStyle,
            moodAccent = accentColor,
            wallpaperAccentArgb = wallpaperAccentArgb,
            previewMode = previewMode,
        )
    }

    val hubScrollState = rememberScrollState()
    val page0ScrollState = rememberScrollState()
    val page1ScrollState = rememberScrollState()
    val drawerDragSpanPx = with(density) { 250.dp.toPx() }
    val swipeDownThresholdPx = with(density) { 52.dp.toPx() }

    val homeNestedScrollConnection = remember(
        drawerDragSpanPx,
        swipeDownThresholdPx,
        launcherConfig.swipeDownNotifications,
        pagerState,
        hubScrollState,
        page0ScrollState,
        page1ScrollState,
    ) {
        object : NestedScrollConnection {
            private var downAccum = 0f

            override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
                if (source != NestedScrollSource.UserInput) return Offset.Zero
                val activeScroll = when (pagerState.currentPage) {
                    0 -> hubScrollState
                    1 -> page0ScrollState
                    else -> page1ScrollState
                }
                val atBottom = activeScroll.value >= activeScroll.maxValue
                val atTop = activeScroll.value <= 0

                if (drawerProgress.value > 0f) {
                    val next = (drawerProgress.value - available.y / drawerDragSpanPx).coerceIn(0f, 1f)
                    scope.launch { drawerProgress.snapTo(next) }
                    return Offset(0f, available.y)
                }

                if (available.y < -0.5f && atBottom) {
                    downAccum = 0f
                    val next = (drawerProgress.value - available.y / drawerDragSpanPx).coerceIn(0f, 1f)
                    scope.launch { drawerProgress.snapTo(next) }
                    return Offset(0f, available.y)
                } else if (available.y > 0.5f && atTop) {
                    downAccum += available.y
                    if (downAccum >= swipeDownThresholdPx) {
                        downAccum = 0f
                        handleSwipeDownNotifications()
                    }
                }
                return Offset.Zero
            }

            override fun onPostScroll(
                consumed: Offset,
                available: Offset,
                source: NestedScrollSource,
            ): Offset {
                if (source != NestedScrollSource.UserInput) return Offset.Zero
                if (available.y < -0.5f) {
                    downAccum = 0f
                    val next = (drawerProgress.value - available.y / drawerDragSpanPx).coerceIn(0f, 1f)
                    scope.launch { drawerProgress.snapTo(next) }
                    return Offset(0f, available.y)
                } else if (available.y > 0.5f) {
                    downAccum += available.y
                    if (downAccum >= swipeDownThresholdPx) {
                        downAccum = 0f
                        handleSwipeDownNotifications()
                    }
                }
                return Offset.Zero
            }

            override suspend fun onPostFling(consumed: Velocity, available: Velocity): Velocity {
                if (drawerProgress.value > 0.005f || available.y < -520f) {
                    settleDrawerAfterDrag(available.y)
                }
                downAccum = 0f
                return Velocity.Zero
            }
        }
    }

    val drawerFrac = drawerProgress.value
    val combinedDepth = maxOf(drawerFrac, modalRecession * 0.72f)
    val canvasScale = homeMotionScale.value * (1f - combinedDepth * 0.09f)
    // Fade Home cleanly all the way to 0f as App Drawer opens -> ZERO double-icon ghosting!
    val drawerFade = (1f - (drawerFrac * 1.45f)).coerceIn(0f, 1f)
    val canvasAlpha = (homeMotionAlpha.value * drawerFade * (1f - modalRecession * 0.36f)).coerceIn(0f, 1f)
    // 1:1 finger-tracked immersion into Full-Screen Living Robot Hub (1f on Page 0, 0f on Page 1 & 2)
    val hubImmersion = (1f - (pagerState.currentPage + pagerState.currentPageOffsetFraction)).coerceIn(0f, 1f)
    val dockHideOffsetPx = with(density) { 220.dp.toPx() } * hubImmersion

    val phoneUnreadTotal = remember(badgeCounts) { badgeCounts.values.sum() }
    val liveUserTurns = remember(robotState.turns) { robotState.turns.count { it.isUser } }
    val hubVisibleForDuty = isResumed && (hubImmersion > 0.01f || standByModeOpen)

    // Rising-edge auto-StandBy on charging plug-in (fires once per plug-in; dismiss stays dismissed until replugged)
    var lastChargingObserved by remember { mutableStateOf(isCharging) }
    LaunchedEffect(isCharging, isResumed, launcherConfig.autoStandByOnCharge) {
        val pluggedInEdge = isCharging && !lastChargingObserved
        lastChargingObserved = isCharging
        if (pluggedInEdge &&
            isResumed &&
            launcherConfig.autoStandByOnCharge &&
            !standByModeOpen &&
            drawerProgress.value < 0.08f &&
            !aiSheetOpen &&
            !customizeSheetOpen &&
            !widgetPickerOpen
        ) {
            standByModeOpen = true
        }
    }
    val (dutySnapshot, refreshDutySnapshot) = rememberHubDutyState(
        context = context,
        active = hubVisibleForDuty,
        phoneUnreadCount = phoneUnreadTotal,
        liveTurnCount = liveUserTurns,
    )
    val currentHour = remember(nowMs / 60_000L) { currentHourOfDay(nowMs) }
    val aliveStatus = remember(
        robotState.phase,
        robotState.activeToolNote,
        phoneAgentState,
        dutySnapshot,
        batteryPercent,
        isCharging,
        currentHour,
    ) {
        resolveRobotAliveStatus(
            voicePhase = robotState.phase,
            activeToolNote = robotState.activeToolNote,
            phoneAgentState = phoneAgentState,
            duty = dutySnapshot,
            batteryPercent = batteryPercent,
            isCharging = isCharging,
            hourOfDay = currentHour,
        )
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Brush.verticalGradient(colors = glass.backdropColors)),
    ) {
        // 1. Main Home & Full-Screen Living Robot Canvas
        Box(
            modifier = Modifier
                .fillMaxSize()
                .graphicsLayer {
                    scaleX = canvasScale
                    scaleY = canvasScale
                    alpha = canvasAlpha
                    translationY = -drawerFrac * 30f
                },
        ) {
            HorizontalPager(
                state = pagerState,
                beyondViewportPageCount = 1,
                pageSpacing = 0.dp,
                modifier = Modifier.fillMaxSize(),
            ) { page ->
                val pageOffset = ((pagerState.currentPage - page) + pagerState.currentPageOffsetFraction).absoluteValue
                val pageScale = if (page == 0) 1f else (1f - (pageOffset.coerceIn(0f, 1f) * 0.045f))
                val pageAlpha = 1f - (pageOffset.coerceIn(0f, 1f) * 0.25f)

                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .graphicsLayer {
                            scaleX = pageScale
                            scaleY = pageScale
                            alpha = pageAlpha
                        },
                ) {
                    if (page == 0) {
                        // Page 0 (Negative-One Screen): Full-Bleed Pure Living Robot Intelligence Hub
                        AstmoraHubPage(
                            context = context,
                            glass = glass,
                            mood = mood,
                            ui = ui,
                            robotState = robotState,
                            phoneAgentState = phoneAgentState,
                            duty = dutySnapshot,
                            aliveStatus = aliveStatus,
                            skills = skills,
                            batteryPercent = batteryPercent,
                            isCharging = isCharging,
                            isActivePage = isResumed && hubImmersion > 0.01f,
                            onRefreshDuty = refreshDutySnapshot,
                            onClearToolTrace = { robotVoiceEngine.clearToolTrace() },
                            onSkillsChanged = { skills = LauncherSkillsStore.loadSkills(context) },
                            onSelectAgent = { id, name -> robotVoiceEngine.selectAgent(id, name) },
                            onTapRobot = {
                                robotVoiceEngine.greetOnTouch(batteryPercent, isCharging)
                            },
                            onToggleVoice = { toggleRobotVoice() },
                            onToggleMute = { robotVoiceEngine.toggleMuted() },
                            onSendRobotMessage = { msg -> sendToLivingRobot(msg) },
                            onClearChatHistory = { robotVoiceEngine.clearHistory() },
                            onOpenEngineSettings = { openAiSheet(startVoice = false, openConfig = true) },
                            onStopAgent = {
                                OnDevicePhoneAgent.stop(context, "已手动停止")
                                robotVoiceEngine.stopAll()
                            },
                            onBringVirtualToFront = { OnDevicePhoneAgent.bringVirtualToForeground(context) },
                            onOpenStandBy = { standByModeOpen = true },
                            onOpenCustomize = { customizeSheetOpen = true },
                            onSwipeToHome = { scope.launch { pagerState.animateScrollToPage(1) } },
                        )
                    } else if (page == 1) {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(24.dp),
                            modifier = Modifier
                                .fillMaxSize()
                                .nestedScroll(homeNestedScrollConnection)
                                .statusBarsPadding()
                                .navigationBarsPadding()
                                .padding(start = 20.dp, end = 20.dp, top = 6.dp, bottom = 166.dp)
                                .verticalScroll(page0ScrollState)
                                .combinedClickable(
                                    interactionSource = remember { MutableInteractionSource() },
                                    indication = null,
                                    onClick = {},
                                    onDoubleClick = { handleDoubleTapLock() },
                                    onLongClick = { customizeSheetOpen = true },
                                ),
                        ) {
                            // Sculpted Editorial Clock Header (Crisp Light weight, high legibility, refined monochrome glance)
                            Row(
                                verticalAlignment = Alignment.Bottom,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(top = 26.dp, start = 4.dp, end = 4.dp),
                            ) {
                                Column(
                                    verticalArrangement = Arrangement.spacedBy(4.dp),
                                    modifier = Modifier.weight(1f),
                                ) {
                                    Text(
                                        text = timeText,
                                        color = Color.White,
                                        fontSize = 62.sp,
                                        fontWeight = FontWeight.Light,
                                        letterSpacing = (-2.2).sp,
                                        lineHeight = 64.sp,
                                        style = TextStyle(
                                            shadow = glass.textShadow,
                                            fontFeatureSettings = "tnum",
                                        ),
                                    )
                                    Text(
                                        text = dateText,
                                        color = Color(0xECFFFFFF),
                                        fontSize = 14.sp,
                                        fontWeight = FontWeight.Medium,
                                        letterSpacing = 0.2.sp,
                                        style = TextStyle(shadow = glass.textShadow),
                                        modifier = Modifier.padding(start = 2.dp),
                                    )
                                }

                                Column(
                                    horizontalAlignment = Alignment.End,
                                    verticalArrangement = Arrangement.spacedBy(8.dp),
                                    modifier = Modifier.padding(bottom = 3.dp),
                                ) {
                                    if (previewMode) {
                                        GlassActionPill(label = "退出预览", accent = Color(0xFFF59E0B)) { onExitPreview() }
                                    }
                                    if (batteryPercent >= 0) {
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                                            modifier = Modifier
                                                .clip(CircleShape)
                                                .background(
                                                    if (isCharging) Color(0x38052E1E) else Color(0x280A0D14),
                                                )
                                                .border(
                                                    0.6.dp,
                                                    if (isCharging) Color(0x7834D399) else Color(0x2EFFFFFF),
                                                    CircleShape,
                                                )
                                                .clickable { standByModeOpen = true }
                                                .padding(horizontal = 10.dp, vertical = 4.dp),
                                        ) {
                                            if (isCharging) {
                                                Icon(
                                                    painter = painterResource(R.drawable.ic_lucide_zap),
                                                    contentDescription = "充电中",
                                                    tint = Color(0xFF6EE7B7),
                                                    modifier = Modifier.size(11.dp),
                                                )
                                            } else {
                                                Box(
                                                    modifier = Modifier
                                                        .size(6.dp)
                                                        .clip(CircleShape)
                                                        .background(Color(0xCCFFFFFF)),
                                                )
                                            }
                                            Text(
                                                text = "$batteryPercent%",
                                                color = if (isCharging) Color(0xFFA7F3D0) else Color(0xF0FFFFFF),
                                                fontSize = 11.5.sp,
                                                fontWeight = FontWeight.Medium,
                                                style = TextStyle(fontFeatureSettings = "tnum"),
                                            )
                                        }
                                    }
                                }
                            }

                            // Optional Primary System Widget
                            page0Widgets.forEach { entry ->
                                key(entry.appWidgetId, entry.size) {
                                    HostedAppWidgetCard(
                                        context = context,
                                        entry = entry,
                                        widgetManager = widgetManager,
                                        editMode = widgetEditMode,
                                        glass = glass,
                                        onCycleSize = {
                                            AstmoraLauncherPreferences.cycleWidgetSize(context, entry.appWidgetId)
                                            launcherConfig = AstmoraLauncherPreferences.read(context)
                                        },
                                        onRemove = {
                                            widgetManager.deleteWidgetId(entry.appWidgetId)
                                            AstmoraLauncherPreferences.removeWidget(context, entry.appWidgetId)
                                            launcherConfig = AstmoraLauncherPreferences.read(context)
                                        },
                                    )
                                }
                            }

                            // Balanced 4x4 Floating Retina App & Folder Grid with Silent Unread Badges
                            FloatingHomeSlotGrid(
                                context = context,
                                slots = page0Slots,
                                appsByPackage = appsByPackage,
                                badgeCounts = badgeCounts,
                                onLaunchApp = { app, anchorView, bounds ->
                                    launchAppWithChoreography(app, anchorView, bounds, fromDrawer = false)
                                },
                                onLongPressApp = { app ->
                                    appMenuState = SelectedAppMenuState(app = app, fromHomeGrid = true)
                                },
                                onOpenFolder = { folder -> expandedFolderId = folder.id },
                            )

                            Spacer(modifier = Modifier.height(6.dp))
                        }
                    } else {
                        // Page 2: Extended System Widgets & Additional Apps
                        Column(
                            verticalArrangement = Arrangement.spacedBy(18.dp),
                            modifier = Modifier
                                .fillMaxSize()
                                .nestedScroll(homeNestedScrollConnection)
                                .statusBarsPadding()
                                .navigationBarsPadding()
                                .padding(start = 20.dp, end = 20.dp, top = 6.dp, bottom = 166.dp)
                                .verticalScroll(page1ScrollState)
                                .combinedClickable(
                                    interactionSource = remember { MutableInteractionSource() },
                                    indication = null,
                                    onClick = {},
                                    onLongClick = { customizeSheetOpen = true },
                                ),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(top = 18.dp, start = 2.dp, end = 2.dp),
                            ) {
                                Text(
                                    text = "小组件",
                                    color = Color(0xF2FFFFFF),
                                    fontSize = 18.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    style = TextStyle(shadow = glass.textShadow),
                                    modifier = Modifier.weight(1f),
                                )
                                if (launcherConfig.widgets.isNotEmpty()) {
                                    GlassActionPill(
                                        label = if (widgetEditMode) "完成" else "编辑",
                                    ) { widgetEditMode = !widgetEditMode }
                                }
                                GlassIconButton(
                                    iconRes = R.drawable.ic_lucide_plus,
                                    contentDescription = "添加小组件",
                                    size = 34.dp,
                                    iconSize = 16.dp,
                                ) { widgetPickerOpen = true }
                            }

                            if (page1Widgets.isEmpty() && launcherConfig.widgets.isEmpty()) {
                                val shape = RoundedCornerShape(22.dp)
                                SpringPressableBox(pressedScale = 0.97f, onClick = { widgetPickerOpen = true }) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(14.dp),
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .liquidGlassSurface(shape, glass.cardBrush, glass.rimBrush)
                                            .padding(horizontal = 18.dp, vertical = 18.dp),
                                    ) {
                                        Box(
                                            contentAlignment = Alignment.Center,
                                            modifier = Modifier
                                                .size(36.dp)
                                                .clip(CircleShape)
                                                .background(Color(0x1EFFFFFF)),
                                        ) {
                                            Icon(
                                                painter = painterResource(R.drawable.ic_lucide_plus),
                                                contentDescription = null,
                                                tint = Color.White,
                                                modifier = Modifier.size(18.dp),
                                            )
                                        }
                                        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                            Text("添加系统小组件", color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.Medium)
                                            Text("天气、日历、音乐或时钟，长按空白处随时定制", color = Color(0xA8E2E8F0), fontSize = 11.5.sp)
                                        }
                                    }
                                }
                            } else {
                                page1Widgets.forEach { entry ->
                                    key(entry.appWidgetId, entry.size) {
                                        HostedAppWidgetCard(
                                            context = context,
                                            entry = entry,
                                            widgetManager = widgetManager,
                                            editMode = widgetEditMode,
                                            glass = glass,
                                            onCycleSize = {
                                                AstmoraLauncherPreferences.cycleWidgetSize(context, entry.appWidgetId)
                                                launcherConfig = AstmoraLauncherPreferences.read(context)
                                            },
                                            onRemove = {
                                                widgetManager.deleteWidgetId(entry.appWidgetId)
                                                AstmoraLauncherPreferences.removeWidget(context, entry.appWidgetId)
                                                launcherConfig = AstmoraLauncherPreferences.read(context)
                                            },
                                        )
                                    }
                                }
                            }

                            if (page1Apps.isNotEmpty()) {
                                FloatingAppGrid(
                                    context = context,
                                    apps = page1Apps,
                                    badgeCounts = badgeCounts,
                                    onLaunch = { app, anchorView, bounds ->
                                        launchAppWithChoreography(app, anchorView, bounds, fromDrawer = false)
                                    },
                                    onLongPress = { app ->
                                        appMenuState = SelectedAppMenuState(app = app, fromHomeGrid = true)
                                    },
                                )
                            }

                            Spacer(modifier = Modifier.height(12.dp))
                        }
                    }
                }
            }

            // 2. Floating Bottom Architecture (1:1 Finger-Tracked Glide-Out on Page 0 Living Robot Hub!)
            if (hubImmersion < 0.96f) {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .fillMaxWidth()
                        .navigationBarsPadding()
                        .imePadding()
                        .padding(start = 20.dp, end = 20.dp, bottom = 16.dp)
                        .graphicsLayer {
                            translationY = dockHideOffsetPx
                            alpha = (1f - hubImmersion * 1.45f).coerceIn(0f, 1f)
                        }
                        .pointerInput(drawerDragSpanPx) {
                            var lastVelocity = 0f
                            detectVerticalDragGestures(
                                onDragStart = { lastVelocity = 0f },
                                onVerticalDrag = { _, dragAmount ->
                                    lastVelocity = dragAmount * 45f
                                    val next = (drawerProgress.value - dragAmount / drawerDragSpanPx).coerceIn(0f, 1f)
                                    scope.launch { drawerProgress.snapTo(next) }
                                },
                                onDragEnd = { settleDrawerAfterDrag(lastVelocity) },
                                onDragCancel = { settleDrawerAfterDrag(0f) },
                            )
                        },
                ) {
                // Symmetrically Centered Page Indicator + Jewel AI Pill (100% centered on vertical axis!)
                val hasVirtualBg = phoneAgentState.displayId > 0 || phoneAgentState.virtualPkg.isNotEmpty()
                val aiActive = phoneAgentState.running || hasVirtualBg
                val auroraRim = rememberSubtleAuroraBrush(accent = glass.accent, active = aiActive)

                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier
                            .clip(CircleShape)
                            .clickable(
                                interactionSource = remember { MutableInteractionSource() },
                                indication = null,
                            ) { openDrawerAnimated() }
                            .padding(horizontal = 10.dp, vertical = 2.dp),
                    ) {
                        repeat(3) { idx ->
                            val active = pagerState.currentPage == idx
                            val dotWidth by animateDpAsState(
                                targetValue = if (active) 16.dp else 5.dp,
                                animationSpec = spring(dampingRatio = 0.72f, stiffness = 480f),
                                label = "pageDotWidth",
                            )
                            Box(
                                modifier = Modifier
                                    .height(4.5.dp)
                                    .width(dotWidth)
                                    .clip(CircleShape)
                                    .background(
                                        when {
                                            active && idx == 0 -> Color(0xFF7DD3FC)
                                            active -> Color(0xF0FFFFFF)
                                            idx == 0 -> Color(0x707DD3FC)
                                            else -> Color(0x4DFFFFFF)
                                        },
                                    )
                                    .clickable { scope.launch { pagerState.animateScrollToPage(idx) } },
                            )
                        }
                    }

                    // Dead-Center Obsidian-Visor Robot Core Jewel Pill
                    SpringPressableBox(
                        pressedScale = 0.94f,
                        onClick = { openAiSheet(startVoice = false) },
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .height(38.dp)
                                .widthIn(max = 290.dp)
                                .liquidGlassSurface(
                                    shape = CircleShape,
                                    brush = glass.aiPillBrush,
                                    rimBrush = if (aiActive) auroraRim else glass.rimBrush,
                                    borderWidth = if (aiActive) 0.9.dp else 0.55.dp,
                                )
                                .padding(start = 7.dp, end = 6.dp),
                        ) {
                            AstmoraCoreAvatar(
                                mood = mood,
                                rms = ui.rmsLevel,
                                animate = isResumed && (mood.isActiveVisual || ui.rmsLevel > 0.01f),
                                modifier = Modifier.size(26.dp),
                            )
                            Text(
                                text = when {
                                    phoneAgentState.running && hasVirtualBg -> "后台 ${phoneAgentState.progressPercent}% · ${phoneAgentState.statusText}"
                                    phoneAgentState.running -> "${phoneAgentState.progressPercent}% · ${phoneAgentState.statusText}"
                                    hasVirtualBg -> "${phoneAgentState.virtualLabel.ifBlank { "后台任务" }}就绪"
                                    else -> "问 Astmora"
                                },
                                color = Color(0xF2FFFFFF),
                                fontSize = 12.5.sp,
                                fontWeight = FontWeight.Medium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            if (hasVirtualBg) {
                                Box(
                                    modifier = Modifier
                                        .clip(CircleShape)
                                        .background(Color(0x3838BDF8))
                                        .clickable { OnDevicePhoneAgent.bringVirtualToForeground(context) }
                                        .padding(horizontal = 8.dp, vertical = 3.dp),
                                ) {
                                    Text("前台", color = Color(0xFFE0F2FE), fontSize = 11.sp, fontWeight = FontWeight.SemiBold)
                                }
                            }
                            if (phoneAgentState.running) {
                                Box(
                                    modifier = Modifier
                                        .clip(CircleShape)
                                        .background(Color(0x44EF4444))
                                        .clickable { OnDevicePhoneAgent.stop(context, "已停止") }
                                        .padding(horizontal = 8.dp, vertical = 3.dp),
                                ) {
                                    Text("停", color = Color(0xFFFECACA), fontSize = 11.sp, fontWeight = FontWeight.SemiBold)
                                }
                            } else {
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .size(26.dp)
                                        .clip(CircleShape)
                                        .background(Color(0x20FFFFFF))
                                        .clickable { openAiSheet(startVoice = true) },
                                ) {
                                    Icon(
                                        painter = painterResource(R.drawable.ic_lucide_mic),
                                        contentDescription = "语音操控",
                                        tint = Color(0xF0FFFFFF),
                                        modifier = Modifier.size(13.5.dp),
                                    )
                                }
                            }
                        }
                    }
                }

                // Uniform Translucent Floating Dock (Generous Corner Breathing Room!)
                val dockShape = RoundedCornerShape(28.dp)
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceEvenly,
                    modifier = Modifier
                        .fillMaxWidth()
                        .liquidGlassSurface(
                            shape = dockShape,
                            brush = glass.dockBrush,
                            rimBrush = glass.rimBrush,
                            borderWidth = 0.55.dp,
                        )
                        .padding(horizontal = 14.dp, vertical = 12.dp),
                ) {
                    dockApps.forEach { app ->
                        InteractiveAppIconTile(
                            context = context,
                            entry = app,
                            showLabel = launcherConfig.showDockLabels,
                            iconSize = 50.dp,
                            badgeCount = badgeCounts[app.packageName] ?: 0,
                            modifier = Modifier.weight(1f),
                            onLaunch = { entry, anchorView, bounds ->
                                launchAppWithChoreography(entry, anchorView, bounds, fromDrawer = false)
                            },
                            onLongPress = { entry ->
                                appMenuState = SelectedAppMenuState(app = entry, fromHomeGrid = false)
                            },
                        )
                    }
                }
            }
            }
        }

        // 3. Real 1:1 Finger-Tracked Frosted App Drawer Overlay (Zero Ghost Bleed!)
        if (drawerFrac > 0.005f) {
            val drawerOffsetPx = with(density) { 160.dp.toPx() } * (1f - drawerFrac)
            val drawerScale = 0.94f + 0.06f * drawerFrac
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .graphicsLayer {
                        alpha = (drawerFrac * 1.45f).coerceIn(0f, 1f)
                        translationY = drawerOffsetPx
                        scaleX = drawerScale
                        scaleY = drawerScale
                    },
            ) {
                LauncherAppDrawerOverlay(
                    context = context,
                    apps = installedApps,
                    skills = skills,
                    pinnedDockPackages = pinnedPackages,
                    pinnedHomePackages = homeGridApps.map { it.packageName },
                    recentPackages = recentPackages,
                    hiddenPackages = launcherConfig.hiddenPackages,
                    glass = glass,
                    query = drawerQuery,
                    onQueryChange = { drawerQuery = it },
                    onDragDeltaPx = { dy ->
                        val next = (drawerProgress.value - dy / drawerDragSpanPx).coerceIn(0f, 1f)
                        scope.launch { drawerProgress.snapTo(next) }
                    },
                    onDragRelease = { vy -> settleDrawerAfterDrag(vy) },
                    onDismiss = { closeDrawerAnimated() },
                    onLaunchApp = { app, anchorView, bounds ->
                        launchAppWithChoreography(app, anchorView, bounds, fromDrawer = true)
                    },
                    onLongPressApp = { app ->
                        appMenuState = SelectedAppMenuState(app = app, fromHomeGrid = false)
                    },
                    onRunCommand = { cmd ->
                        closeDrawerAnimated()
                        submitCommand(cmd)
                    },
                    onOpenCustomize = { customizeSheetOpen = true },
                )
            }
        }

        // 4. Luminous Half-Screen AI Assistant Sheet
        AnimatedVisibility(
            visible = aiSheetOpen,
            enter = fadeIn(spring(stiffness = 460f)) + slideInVertically(
                animationSpec = spring(dampingRatio = 0.88f, stiffness = 380f),
                initialOffsetY = { (it * 0.42f).toInt() },
            ),
            exit = fadeOut(spring(stiffness = 540f)) + slideOutVertically(
                animationSpec = spring(dampingRatio = 0.92f, stiffness = 480f),
                targetOffsetY = { (it * 0.42f).toInt() },
            ),
        ) {
            LauncherAiAssistantSheet(
                context = context,
                ui = ui,
                mood = mood,
                phoneAgentState = phoneAgentState,
                glass = glass,
                autoStartVoice = aiSheetAutoVoice,
                initialShowConfig = aiSheetOpenConfig,
                onVoiceConsumed = { aiSheetAutoVoice = false },
                onDismiss = {
                    aiSheetOpen = false
                    aiSheetOpenConfig = false
                },
                onToggleVoice = { toggleVoice() },
                onSubmitCommand = { cmd -> submitCommand(cmd) },
                onClearHistory = { liveClient.clearFeed() },
                onStopAgent = { OnDevicePhoneAgent.stop(context, "已手动停止") },
                onBringVirtualToFront = { OnDevicePhoneAgent.bringVirtualToForeground(context) },
                onRespondAgentConfirm = { allow -> OnDevicePhoneAgent.respondConfirm(allow) },
                onRespondServerConfirm = { id, allow -> liveClient.respondConfirm(id, allow) },
                onReconnectServer = { liveClient.refreshEndpointsAndReconnect(force = true) },
            )
        }

        // 5. Native Widget Picker Sheet
        AnimatedVisibility(
            visible = widgetPickerOpen,
            enter = fadeIn() + scaleIn(initialScale = 0.95f, animationSpec = spring(dampingRatio = 0.86f, stiffness = 420f)),
            exit = fadeOut() + scaleOut(targetScale = 0.96f),
        ) {
            LauncherWidgetPickerSheet(
                context = context,
                widgetManager = widgetManager,
                glass = glass,
                onDismiss = { widgetPickerOpen = false },
                onPickWidget = { provider -> onRequestAddWidget(provider) },
            )
        }

        // 6. Desktop Customize Sheet (Long-press blank desktop)
        AnimatedVisibility(
            visible = customizeSheetOpen,
            enter = fadeIn() + slideInVertically(
                animationSpec = spring(dampingRatio = 0.86f, stiffness = 420f),
                initialOffsetY = { it / 3 },
            ),
            exit = fadeOut() + slideOutVertically { it / 3 },
        ) {
            LauncherCustomizeSheet(
                context = context,
                config = launcherConfig,
                installedApps = installedApps,
                glass = glass,
                onDismiss = { customizeSheetOpen = false },
                onOpenWidgetPicker = { widgetPickerOpen = true },
                onOpenNewFolder = { addToFolderState = AddToFolderDialogState(app = null) },
                onOpenStandBy = { standByModeOpen = true },
                onConfigUpdated = { updated ->
                    launcherConfig = updated
                    onLauncherConfigChanged()
                },
            )
        }

        // 7. App Context Action & Native Shortcuts Sheet
        AnimatedVisibility(
            visible = appMenuState != null,
            enter = fadeIn() + slideInVertically(
                animationSpec = spring(dampingRatio = 0.86f, stiffness = 440f),
                initialOffsetY = { it / 3 },
            ),
            exit = fadeOut() + slideOutVertically { it / 3 },
        ) {
            appMenuState?.let { menu ->
                val pkg = menu.app.packageName
                LauncherAppActionSheet(
                    context = context,
                    app = menu.app,
                    isPinnedDock = pinnedPackages.contains(pkg),
                    isPinnedHome = homeGridPackageSet.contains(pkg),
                    isHidden = launcherConfig.hiddenPackages.contains(pkg),
                    showReorderControls = menu.fromHomeGrid,
                    glass = glass,
                    onDismiss = { appMenuState = null },
                    onToggleDockPin = {
                        val nowPinned = OverlayPreferences.togglePinnedPackage(context, pkg)
                        pinnedPackages = OverlayPreferences.pinnedPackages(context)
                        Toast.makeText(
                            context,
                            if (nowPinned) "已固定「${menu.app.label}」到底栏" else "已从底栏取消固定「${menu.app.label}」",
                            Toast.LENGTH_SHORT,
                        ).show()
                    },
                    onToggleHomePin = {
                        val currentVisible = homeGridApps.map { it.packageName }
                        val added = AstmoraLauncherPreferences.toggleHomeApp(context, pkg, currentVisible)
                        launcherConfig = AstmoraLauncherPreferences.read(context)
                        Toast.makeText(
                            context,
                            if (added) "已添加到主屏图标网格" else "已从主屏移出",
                            Toast.LENGTH_SHORT,
                        ).show()
                    },
                    onMoveHomeApp = { delta ->
                        val currentVisible = homeGridApps.map { it.packageName }
                        AstmoraLauncherPreferences.moveHomeApp(context, pkg, delta, currentVisible)
                        launcherConfig = AstmoraLauncherPreferences.read(context)
                    },
                    onAddToFolder = {
                        addToFolderState = AddToFolderDialogState(app = menu.app)
                    },
                    onToggleHidden = {
                        val nowHidden = AstmoraLauncherPreferences.toggleHiddenPackage(context, pkg)
                        launcherConfig = AstmoraLauncherPreferences.read(context)
                        Toast.makeText(
                            context,
                            if (nowHidden) "已在应用抽屉中隐藏「${menu.app.label}」" else "已恢复显示「${menu.app.label}」",
                            Toast.LENGTH_SHORT,
                        ).show()
                    },
                )
            }
        }

        // 8. Expanded Frosted Glass App Folder Overlay
        val activeExpandedFolder = remember(expandedFolderId, visibleFolders) {
            expandedFolderId?.let { id -> visibleFolders.firstOrNull { it.id == id } }
        }
        AnimatedVisibility(
            visible = activeExpandedFolder != null,
            enter = fadeIn(spring(stiffness = 460f)) + scaleIn(
                initialScale = 0.90f,
                animationSpec = spring(dampingRatio = 0.82f, stiffness = 420f),
            ),
            exit = fadeOut(spring(stiffness = 540f)) + scaleOut(targetScale = 0.92f),
        ) {
            activeExpandedFolder?.let { folder ->
                LauncherFolderExpandedOverlay(
                    context = context,
                    folder = folder,
                    allApps = installedApps,
                    badgeCounts = badgeCounts,
                    glass = glass,
                    onDismiss = { expandedFolderId = null },
                    onRename = { newName ->
                        AstmoraLauncherPreferences.renameFolder(context, folder.id, newName)
                        launcherConfig = AstmoraLauncherPreferences.read(context)
                    },
                    onLaunchApp = { app, anchor, bounds ->
                        launchAppWithChoreography(app, anchor, bounds, fromDrawer = false)
                    },
                    onAddApp = { pkg ->
                        AstmoraLauncherPreferences.addAppToFolder(context, folder.id, pkg)
                        launcherConfig = AstmoraLauncherPreferences.read(context)
                    },
                    onRemoveApp = { pkg ->
                        AstmoraLauncherPreferences.removeAppFromFolder(context, folder.id, pkg)
                        launcherConfig = AstmoraLauncherPreferences.read(context)
                        if (launcherConfig.folders.none { it.id == folder.id }) {
                            expandedFolderId = null
                        }
                    },
                    onDissolveFolder = {
                        AstmoraLauncherPreferences.deleteFolder(context, folder.id)
                        launcherConfig = AstmoraLauncherPreferences.read(context)
                        Toast.makeText(context, "已解散文件夹「${folder.name}」", Toast.LENGTH_SHORT).show()
                    },
                )
            }
        }

        // 9. Add App to Folder / Create Folder Sheet
        AnimatedVisibility(
            visible = addToFolderState != null,
            enter = fadeIn() + slideInVertically(
                animationSpec = spring(dampingRatio = 0.86f, stiffness = 440f),
                initialOffsetY = { it / 3 },
            ),
            exit = fadeOut() + slideOutVertically { it / 3 },
        ) {
            addToFolderState?.let { state ->
                LauncherAddToFolderSheet(
                    app = state.app,
                    folders = visibleFolders,
                    allApps = homeGridApps.ifEmpty { installedApps },
                    glass = glass,
                    onDismiss = { addToFolderState = null },
                    onAddToExisting = { folderId, pkg ->
                        AstmoraLauncherPreferences.addAppToFolder(context, folderId, pkg)
                        launcherConfig = AstmoraLauncherPreferences.read(context)
                        Toast.makeText(context, "已加入桌面文件夹", Toast.LENGTH_SHORT).show()
                    },
                    onCreateNew = { name, packages ->
                        val created = AstmoraLauncherPreferences.createFolder(context, name, packages)
                        launcherConfig = AstmoraLauncherPreferences.read(context)
                        if (created != null) {
                            Toast.makeText(context, "已创建文件夹「${created.name}」", Toast.LENGTH_SHORT).show()
                            if (state.app == null) {
                                expandedFolderId = created.id
                            }
                        }
                    },
                )
            }
        }

        // 10. Full-Screen StandBy Desk Intelligence Hub Mode
        AnimatedVisibility(
            visible = standByModeOpen,
            enter = fadeIn(spring(stiffness = 380f)) + scaleIn(
                initialScale = 1.03f,
                animationSpec = spring(dampingRatio = 0.88f, stiffness = 340f),
            ),
            exit = fadeOut(spring(stiffness = 480f)),
        ) {
            AstmoraStandByHubOverlay(
                context = context,
                timeText = timeText,
                dateText = dateText,
                batteryPercent = batteryPercent,
                isCharging = isCharging,
                mood = mood,
                ui = ui,
                robotState = robotState,
                phoneAgentState = phoneAgentState,
                duty = dutySnapshot,
                aliveStatus = aliveStatus,
                onDismiss = { standByModeOpen = false },
                onTapRobot = { robotVoiceEngine.greetOnTouch(batteryPercent, isCharging) },
                onVoiceCommand = { toggleRobotVoice() },
                onRefreshDuty = refreshDutySnapshot,
                onStopAgent = {
                    OnDevicePhoneAgent.stop(context, "已手动停止")
                    robotVoiceEngine.stopAll()
                },
                onBringVirtualToFront = { OnDevicePhoneAgent.bringVirtualToForeground(context) },
            )
        }
    }
}

@Composable
private fun FloatingHomeSlotGrid(
    context: Context,
    slots: List<HomeGridSlot>,
    appsByPackage: Map<String, LauncherAppEntry>,
    badgeCounts: Map<String, Int>,
    onLaunchApp: (LauncherAppEntry, View, Rect?) -> Unit,
    onLongPressApp: (LauncherAppEntry) -> Unit,
    onOpenFolder: (LauncherFolderEntry) -> Unit,
) {
    if (slots.isEmpty()) return
    val rows = remember(slots) { slots.chunked(4) }
    Column(verticalArrangement = Arrangement.spacedBy(22.dp), modifier = Modifier.fillMaxWidth()) {
        rows.forEach { rowItems ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                rowItems.forEach { slot ->
                    when (slot) {
                        is HomeGridSlot.FolderSlot -> HomeFolderIconTile(
                            context = context,
                            folder = slot.folder,
                            appsByPackage = appsByPackage,
                            badgeCounts = badgeCounts,
                            iconSize = 55.dp,
                            modifier = Modifier.weight(1f),
                            onOpen = onOpenFolder,
                            onLongPress = onOpenFolder,
                        )
                        is HomeGridSlot.AppSlot -> InteractiveAppIconTile(
                            context = context,
                            entry = slot.app,
                            showLabel = true,
                            iconSize = 55.dp,
                            floatingOnWallpaper = true,
                            badgeCount = badgeCounts[slot.app.packageName] ?: 0,
                            modifier = Modifier.weight(1f),
                            onLaunch = onLaunchApp,
                            onLongPress = onLongPressApp,
                        )
                    }
                }
                repeat(4 - rowItems.size) {
                    Spacer(modifier = Modifier.weight(1f))
                }
            }
        }
    }
}

@Composable
private fun FloatingAppGrid(
    context: Context,
    apps: List<LauncherAppEntry>,
    badgeCounts: Map<String, Int> = emptyMap(),
    onLaunch: (LauncherAppEntry, View, Rect?) -> Unit,
    onLongPress: (LauncherAppEntry) -> Unit,
) {
    if (apps.isEmpty()) return
    val rows = remember(apps) { apps.chunked(4) }
    Column(verticalArrangement = Arrangement.spacedBy(22.dp), modifier = Modifier.fillMaxWidth()) {
        rows.forEach { rowItems ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                rowItems.forEach { app ->
                    InteractiveAppIconTile(
                        context = context,
                        entry = app,
                        showLabel = true,
                        iconSize = 55.dp,
                        floatingOnWallpaper = true,
                        badgeCount = badgeCounts[app.packageName] ?: 0,
                        modifier = Modifier.weight(1f),
                        onLaunch = onLaunch,
                        onLongPress = onLongPress,
                    )
                }
                repeat(4 - rowItems.size) {
                    Spacer(modifier = Modifier.weight(1f))
                }
            }
        }
    }
}

@Composable
private fun HostedAppWidgetCard(
    context: Context,
    entry: LauncherWidgetEntry,
    widgetManager: LauncherWidgetManager,
    editMode: Boolean,
    glass: LauncherGlassPalette,
    onCycleSize: () -> Unit,
    onRemove: () -> Unit,
) {
    val shape = RoundedCornerShape(22.dp)
    val rim = if (editMode) {
        Brush.verticalGradient(listOf(glass.accent.copy(alpha = 0.85f), glass.accent.copy(alpha = 0.35f)))
    } else {
        glass.rimBrush
    }
    Column(
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .fillMaxWidth()
            .liquidGlassSurface(shape, glass.cardBrush, rim)
            .padding(8.dp),
    ) {
        if (editMode) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.fillMaxWidth().padding(horizontal = 4.dp),
            ) {
                Text(
                    text = "高度：${entry.size.label}",
                    color = Color(0xCCFFFFFF),
                    fontSize = 11.5.sp,
                    modifier = Modifier.weight(1f),
                )
                GlassActionPill(label = "切换高度", accent = glass.accent) { onCycleSize() }
                GlassActionPill(label = "移除", accent = Color(0xFFEF4444)) { onRemove() }
            }
        }
        BoxWithConstraints(
            modifier = Modifier
                .fillMaxWidth()
                .height(entry.size.heightDp.dp)
                .clip(RoundedCornerShape(16.dp)),
        ) {
            val widthDp = maxWidth.value.toInt().coerceAtLeast(160)
            val heightDp = entry.size.heightDp
            AndroidView(
                factory = { ctx ->
                    FrameLayout(ctx).apply {
                        val hostView = widgetManager.createHostView(
                            context = ctx,
                            appWidgetId = entry.appWidgetId,
                            widthDp = widthDp,
                            heightDp = heightDp,
                        )
                        if (hostView != null) {
                            addView(
                                hostView,
                                FrameLayout.LayoutParams(
                                    FrameLayout.LayoutParams.MATCH_PARENT,
                                    FrameLayout.LayoutParams.MATCH_PARENT,
                                ),
                            )
                        }
                    }
                },
                modifier = Modifier.fillMaxSize(),
            )
        }
    }
}
