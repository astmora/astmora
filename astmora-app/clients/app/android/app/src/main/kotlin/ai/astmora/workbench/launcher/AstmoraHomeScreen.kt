package ai.astmora.workbench.launcher

import android.Manifest
import android.appwidget.AppWidgetHostView
import android.appwidget.AppWidgetProviderInfo
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Outline
import android.graphics.Rect
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewOutlineProvider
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
import androidx.compose.foundation.pager.PagerState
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
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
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
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.math.absoluteValue
import kotlin.math.hypot
import kotlin.math.roundToInt

internal const val PAGER_SETTLE_EPSILON = 0.005f
internal const val PAGER_ALIGNED_FOR_VERTICAL_GESTURE_MAX_OFFSET = 0.06f

/**
 * Resolves the integer page that [HorizontalPager] should snap back to whenever a gesture is
 * interrupted mid-transition (e.g., system bottom swipe-up / Recents / ACTION_CANCEL, App Drawer
 * open, or window focus handoff). Returns `null` if the pager is already cleanly aligned.
 */
internal fun resolveSettledPagerPage(
    currentPage: Int,
    currentPageOffsetFraction: Float,
    pageCount: Int,
): Int? {
    if (pageCount <= 0) return null
    val clampedCurrent = currentPage.coerceIn(0, pageCount - 1)
    if (!currentPageOffsetFraction.isFinite()) return clampedCurrent
    if (currentPageOffsetFraction.absoluteValue <= PAGER_SETTLE_EPSILON) return null
    return (clampedCurrent + currentPageOffsetFraction).roundToInt().coerceIn(0, pageCount - 1)
}

/**
 * Returns true when the horizontal pager is aligned closely enough to an integer page that
 * vertical gestures (App Drawer pull-up / Notification pull-down) can engage without fighting
 * an active horizontal page transition.
 */
internal fun isPagerAlignedForVerticalGesture(
    currentPageOffsetFraction: Float,
    isPagerScrolling: Boolean,
): Boolean {
    if (!currentPageOffsetFraction.isFinite()) return false
    if (isPagerScrolling && currentPageOffsetFraction.absoluteValue > PAGER_ALIGNED_FOR_VERTICAL_GESTURE_MAX_OFFSET) {
        return false
    }
    return currentPageOffsetFraction.absoluteValue <= PAGER_ALIGNED_FOR_VERTICAL_GESTURE_MAX_OFFSET
}

internal fun resolveLiveContextPillLabel(
    phoneAgentState: PhoneAgentRunState,
    hasVirtualBg: Boolean,
    topUnreadAppLabel: String?,
    topUnreadCount: Int,
    totalUnreadCount: Int,
    isCharging: Boolean,
    batteryPercent: Int,
    hostConnected: Boolean,
): String = when {
    phoneAgentState.running && hasVirtualBg -> "后台 ${phoneAgentState.progressPercent}% · ${phoneAgentState.statusText}"
    phoneAgentState.running -> "${phoneAgentState.progressPercent}% · ${phoneAgentState.statusText}"
    hasVirtualBg -> "${phoneAgentState.virtualLabel.ifBlank { "后台任务" }}就绪"
    topUnreadCount > 0 && !topUnreadAppLabel.isNullOrBlank() ->
        if (totalUnreadCount > topUnreadCount) "$topUnreadAppLabel $topUnreadCount · 共 $totalUnreadCount 条未读"
        else "$topUnreadAppLabel $topUnreadCount 条未读 · 问 Astmora"
    isCharging && batteryPercent in 0..100 -> "充电中 $batteryPercent% · 问 Astmora"
    hostConnected -> "主机在线 · 问 Astmora"
    else -> "问 Astmora"
}

private data class SelectedAppMenuState(
    val app: LauncherAppEntry,
    val fromHomeGrid: Boolean,
    val anchorBounds: Rect? = null,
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
    hasWindowFocus: Boolean = true,
    batteryPercent: Int,
    isCharging: Boolean,
    wallpaperAccentArgb: Int?,
    wallpaperLightHint: Boolean,
    widgetManager: LauncherWidgetManager,
    widgetRevision: Int,
    onRequestAddWidget: (AppWidgetProviderInfo) -> Unit,
    onLauncherConfigChanged: () -> Unit,
    onBackdropBlurRequested: (Int) -> Unit,
    onWallpaperOffsetChanged: (Float) -> Unit = {},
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
    var drawerAutoFocusSearch by remember { mutableStateOf(false) }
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
    var dockManagerOpen by remember { mutableStateOf(false) }

    var hasEverPaused by remember { mutableStateOf(false) }
    val homeMotionScale = remember { Animatable(1f) }
    val homeMotionAlpha = remember { Animatable(1f) }

    val pagerState = rememberPagerState(
        initialPage = launcherConfig.defaultHomePage.coerceIn(0, 2),
        pageCount = { 3 },
    )

    val drawerOpen by remember { derivedStateOf { drawerProgress.value > 0.01f } }
    val drawerVisible by remember { derivedStateOf { drawerProgress.value > 0.005f } }
    val drawerBlurActive by remember { derivedStateOf { drawerProgress.value > 0.08f } }
    val modalOverlayOpen = aiSheetOpen || customizeSheetOpen || widgetPickerOpen ||
        appMenuState != null || expandedFolderId != null || addToFolderState != null ||
        standByModeOpen || dockManagerOpen
    val modalRecessionState = animateFloatAsState(
        targetValue = if (modalOverlayOpen) 1f else 0f,
        animationSpec = spring(dampingRatio = 0.86f, stiffness = 400f),
        label = "modalRecession",
    )

    // Discrete hardware wallpaper blur toggle: avoids 120Hz WindowManager Binder IPC relayouts
    // while dragging the App Drawer; the drawer's own translucent scrim handles 1:1 finger fade.
    val hardwareBlurActive = drawerBlurActive || modalOverlayOpen
    LaunchedEffect(hardwareBlurActive) {
        onBackdropBlurRequested(if (hardwareBlurActive) 64 else 0)
    }

    val drawerSpring = remember { spring<Float>(dampingRatio = 0.88f, stiffness = 380f) }
    val pagerSettleSpring = remember { spring<Float>(dampingRatio = 0.86f, stiffness = 460f) }

    suspend fun settlePagerToAlignedPage(animate: Boolean = true) {
        val target = resolveSettledPagerPage(
            currentPage = pagerState.currentPage,
            currentPageOffsetFraction = pagerState.currentPageOffsetFraction,
            pageCount = pagerState.pageCount,
        ) ?: return
        if (animate) {
            runCatching {
                pagerState.animateScrollToPage(page = target, animationSpec = pagerSettleSpring)
            }
            if (!pagerState.isScrollInProgress &&
                pagerState.currentPageOffsetFraction.absoluteValue > PAGER_SETTLE_EPSILON
            ) {
                runCatching { pagerState.scrollToPage(target) }
            }
        } else {
            runCatching { pagerState.scrollToPage(target) }
        }
    }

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

    fun buildContinuousVoiceContext(): ContinuousDialogueContext = ContinuousDialogueContext(
        installedApps = { installedApps },
        batteryPercent = { batteryPercent },
        isCharging = { isCharging },
        hasRemoteServerConnected = { ui.wsConnected },
        onDelegateToRemoteServer = { cmd -> liveClient.sendCommand(cmd) },
    )

    val robotMicLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) {
            robotVoiceEngine.toggleContinuousDialogue(buildContinuousVoiceContext())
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
            robotVoiceEngine.toggleContinuousDialogue(buildContinuousVoiceContext())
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

    fun handleSwipeDownGesture() {
        when (launcherConfig.swipeDownAction) {
            LauncherSwipeDownAction.Notifications -> AstmoraLauncherController.expandNotifications(context)
            LauncherSwipeDownAction.Search -> {
                drawerAutoFocusSearch = true
                openDrawerAnimated(withHaptic = true)
            }
            LauncherSwipeDownAction.Disabled -> Unit
        }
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

    LaunchedEffect(installedApps) {
        if (installedApps.isEmpty()) return@LaunchedEffect
        delay(350L)
        LauncherAppRepository.preloadAppIcons(
            context = context,
            packages = installedApps.take(36).map { it.packageName },
        )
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
            dockManagerOpen = false
            widgetEditMode = false
            pinnedPackages = OverlayPreferences.pinnedPackages(context)
            recentPackages = OverlayPreferences.recentPackages(context)
            launcherConfig = AstmoraLauncherPreferences.read(context)
            launch { drawerProgress.animateTo(0f, drawerSpring) }
            val targetHomePage = launcherConfig.defaultHomePage.coerceIn(0, 2)
            if (pagerState.currentPage != targetHomePage ||
                pagerState.currentPageOffsetFraction.absoluteValue > PAGER_SETTLE_EPSILON
            ) {
                runCatching {
                    pagerState.animateScrollToPage(
                        page = targetHomePage,
                        animationSpec = pagerSettleSpring,
                    )
                }
                if (!pagerState.isScrollInProgress &&
                    (pagerState.currentPage != targetHomePage ||
                        pagerState.currentPageOffsetFraction.absoluteValue > PAGER_SETTLE_EPSILON)
                ) {
                    runCatching { pagerState.scrollToPage(targetHomePage) }
                }
            }
        }
    }

    // Smooth subtle wallpaper parallax across Page 0 <-> Page 1 <-> Page 2 (zero recomposition;
    // throttled in AstmoraHomeActivity to >= 0.008f delta).
    LaunchedEffect(pagerState) {
        snapshotFlow {
            ((pagerState.currentPage + pagerState.currentPageOffsetFraction) / 2f).coerceIn(0f, 1f)
        }.collect { offsetX ->
            onWallpaperOffsetChanged(offsetX)
        }
    }

    // Idle self-healing watchdog: if system bottom swipe-up / Recents / ACTION_CANCEL interrupts
    // a HorizontalPager drag mid-transition, automatically snap cleanly back to an integer page.
    // Short-circuits on !isScrollInProgress so currentPageOffsetFraction is NOT observed at 120Hz
    // during active horizontal swipes (zero per-frame coroutine churn).
    LaunchedEffect(pagerState) {
        snapshotFlow {
            !pagerState.isScrollInProgress &&
                pagerState.currentPageOffsetFraction.absoluteValue > PAGER_SETTLE_EPSILON
        }.collectLatest { needsSettle ->
            if (needsSettle) {
                delay(48L)
                if (!pagerState.isScrollInProgress) {
                    settlePagerToAlignedPage(animate = true)
                }
            }
        }
    }

    // Whenever the App Drawer or a modal overlay opens, settle any fractional horizontal offset
    // so the desktop underneath never freezes halfway between the Negative-One Hub and Home.
    LaunchedEffect(drawerOpen, modalOverlayOpen) {
        if (drawerOpen || modalOverlayOpen) {
            settlePagerToAlignedPage(animate = true)
        }
    }

    // Re-align pager & abandoned drawer drags across Recents / system gesture focus handoffs.
    LaunchedEffect(isResumed, hasWindowFocus) {
        if (!hasWindowFocus || !isResumed) {
            delay(60L)
            // Once the Activity is paused or SystemUI owns the touch stream (Recents / edge nav),
            // no finger is driving our pager: snap immediately so any stalled fling is cancelled.
            settlePagerToAlignedPage(animate = false)
            if (drawerProgress.value in 0.01f..0.99f && !drawerProgress.isRunning) {
                drawerProgress.snapTo(if (drawerProgress.value >= 0.5f) 1f else 0f)
            }
        } else {
            delay(48L)
            if (!pagerState.isScrollInProgress) {
                settlePagerToAlignedPage(animate = true)
            }
            if (drawerProgress.value in 0.01f..0.99f && !drawerProgress.isRunning) {
                settleDrawerAfterDrag(0f)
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

    LaunchedEffect(pagerState.currentPage, isResumed, standByModeOpen) {
        if (!isResumed || (pagerState.currentPage != 0 && !standByModeOpen)) {
            if (robotState.continuousActive) {
                robotVoiceEngine.stopContinuousDialogue(playExitSfx = false)
            } else if (robotState.phase == RobotVoicePhase.Listening) {
                robotVoiceEngine.stopListening()
            }
        }
    }

    BackHandler {
        when {
            standByModeOpen -> standByModeOpen = false
            dockManagerOpen -> dockManagerOpen = false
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

    val effectiveDockPages = maxOf(
        launcherConfig.dockPageCount.coerceIn(1, 4),
        ((pinnedPackages.size + LauncherCircularDockMath.DOCK_PAGE_SIZE - 1) / LauncherCircularDockMath.DOCK_PAGE_SIZE)
            .coerceIn(1, 4),
    )
    val maxDockSlots = effectiveDockPages * LauncherCircularDockMath.DOCK_PAGE_SIZE
    val primaryDockApps = remember(installedApps, pinnedPackages, context.packageName) {
        LauncherAppRepository.resolveDockApps(installedApps, pinnedPackages, context.packageName, 5)
    }
    val primaryDockExcludedSet = remember(primaryDockApps, pinnedPackages) {
        primaryDockApps.map { it.packageName }.toSet() + pinnedPackages.toSet()
    }
    val page0WidgetCount = if (launcherConfig.widgets.size >= 2 &&
        launcherConfig.widgets[0].size == LauncherWidgetSize.HalfSquare &&
        launcherConfig.widgets[1].size == LauncherWidgetSize.HalfSquare
    ) 2 else 1
    val page0Widgets = remember(launcherConfig.widgets, page0WidgetCount) {
        launcherConfig.widgets.take(page0WidgetCount)
    }
    val page1Widgets = remember(launcherConfig.widgets, page0WidgetCount) {
        launcherConfig.widgets.drop(page0WidgetCount)
    }
    val gridColumns = launcherConfig.gridColumns.coerceIn(4, 5)
    val homeIconSize = if (gridColumns >= 5) 48.dp else 55.dp
    val page0Cap = if (page0Widgets.isEmpty()) gridColumns * 4 else gridColumns * 3

    val appsByPackage = remember(installedApps) { installedApps.associateBy { it.packageName } }
    val visibleFolders = remember(launcherConfig.folders, appsByPackage) {
        launcherConfig.folders
            .map { f -> f.copy(packages = f.packages.filter { appsByPackage.containsKey(it) }) }
            .filter { it.packages.isNotEmpty() }
    }
    val folderPackageSet = remember(visibleFolders) {
        visibleFolders.flatMap { it.packages }.toSet()
    }
    val homeGridApps = remember(installedApps, launcherConfig, primaryDockExcludedSet, folderPackageSet) {
        LauncherAppRepository.resolveHomeGridApps(
            apps = installedApps,
            savedHomePackages = launcherConfig.homeApps,
            dockPackages = primaryDockExcludedSet + folderPackageSet,
            hiddenPackages = launcherConfig.hiddenPackages,
            initialized = launcherConfig.homeAppsInitialized,
            defaultSeedLimit = 20,
        ).filterNot { folderPackageSet.contains(it.packageName) }
    }
    val homeGridPackageList = remember(homeGridApps) { homeGridApps.map { it.packageName } }
    val homeGridPackageSet = remember(homeGridPackageList) { homeGridPackageList.toSet() }
    val dockApps = remember(installedApps, pinnedPackages, context.packageName, maxDockSlots, homeGridPackageSet) {
        LauncherAppRepository.resolveDockApps(
            apps = installedApps,
            pinnedPackages = pinnedPackages,
            selfPackage = context.packageName,
            maxCount = maxDockSlots,
            avoidDefaultFillPackages = homeGridPackageSet,
        )
    }
    val dockPages = remember(dockApps) {
        LauncherCircularDockMath.chunkDockPages(dockApps, LauncherCircularDockMath.DOCK_PAGE_SIZE)
    }
    val dockPageCount = dockPages.size.coerceAtLeast(1)
    val dockPagerState = rememberPagerState(
        initialPage = LauncherCircularDockMath.initialVirtualPage(dockPageCount),
        pageCount = {
            if (dockPageCount > 1) LauncherCircularDockMath.CIRCULAR_VIRTUAL_PAGES else 1
        },
    )
    LaunchedEffect(dockPageCount) {
        val targetVirtual = LauncherCircularDockMath.initialVirtualPage(dockPageCount)
        if (dockPagerState.currentPage != targetVirtual) {
            runCatching { dockPagerState.scrollToPage(targetVirtual) }
        }
    }
    LaunchedEffect(dockPagerState) {
        snapshotFlow {
            !dockPagerState.isScrollInProgress &&
                dockPagerState.currentPageOffsetFraction.absoluteValue > PAGER_SETTLE_EPSILON
        }.collectLatest { needsSettle ->
            if (needsSettle) {
                delay(48L)
                if (!dockPagerState.isScrollInProgress) {
                    val target = resolveSettledPagerPage(
                        currentPage = dockPagerState.currentPage,
                        currentPageOffsetFraction = dockPagerState.currentPageOffsetFraction,
                        pageCount = dockPagerState.pageCount,
                    ) ?: return@collectLatest
                    runCatching {
                        dockPagerState.animateScrollToPage(page = target, animationSpec = pagerSettleSpring)
                    }
                }
            }
        }
    }
    val activeDockLogicalPageState = remember(dockPagerState, dockPageCount) {
        derivedStateOf {
            LauncherCircularDockMath.logicalPageIndex(dockPagerState.currentPage, dockPageCount)
        }
    }
    LaunchedEffect(homeSignalVersion) {
        if (homeSignalVersion > 0 && dockPageCount > 1) {
            val targetVirtual = LauncherCircularDockMath.shortestVirtualTargetForLogicalPage(
                currentVirtualPage = dockPagerState.currentPage,
                targetLogicalPage = 0,
                realPageCount = dockPageCount,
            )
            if (targetVirtual != dockPagerState.currentPage) {
                runCatching {
                    dockPagerState.animateScrollToPage(page = targetVirtual, animationSpec = pagerSettleSpring)
                }
            }
        }
    }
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
        launcherConfig.swipeDownAction,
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

                if (!isPagerAlignedForVerticalGesture(
                        currentPageOffsetFraction = pagerState.currentPageOffsetFraction,
                        isPagerScrolling = pagerState.isScrollInProgress,
                    )
                ) {
                    downAccum = 0f
                    return Offset.Zero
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
                        handleSwipeDownGesture()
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
                if (drawerProgress.value <= 0f &&
                    !isPagerAlignedForVerticalGesture(
                        currentPageOffsetFraction = pagerState.currentPageOffsetFraction,
                        isPagerScrolling = pagerState.isScrollInProgress,
                    )
                ) {
                    downAccum = 0f
                    return Offset.Zero
                }
                if (available.y < -0.5f) {
                    downAccum = 0f
                    val next = (drawerProgress.value - available.y / drawerDragSpanPx).coerceIn(0f, 1f)
                    scope.launch { drawerProgress.snapTo(next) }
                    return Offset(0f, available.y)
                } else if (available.y > 0.5f) {
                    downAccum += available.y
                    if (downAccum >= swipeDownThresholdPx) {
                        downAccum = 0f
                        handleSwipeDownGesture()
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

    val dockHideSpanPx = with(density) { 220.dp.toPx() }
    val drawerOffsetSpanPx = with(density) { 160.dp.toPx() }
    val dragMagneticRadiusPx = with(density) { 78.dp.toPx() }
    val dragEdgeFlipZonePx = with(density) { 42.dp.toPx() }
    val dragGhostHalfPx = with(density) { 32.dp.toPx() }
    val dragGhostLiftPx = with(density) { 42.dp.toPx() }
    val dragController = remember { LauncherDragController() }
    val isDragActive by remember(dragController) { derivedStateOf { dragController.activeDrag != null } }
    val isDraggingFromDrawer by remember(dragController) {
        derivedStateOf { dragController.activeDrag?.source == LauncherDragSource.AppDrawer }
    }
    var rootWidthPx by remember { mutableFloatStateOf(0f) }

    LaunchedEffect(homeGridApps.size, visibleFolders) {
        dragController.pruneHomeSlots(
            validMaxExclusive = homeGridApps.size,
            validFolderIds = visibleFolders.map { it.id }.toSet(),
        )
    }

    // During active drag:
    // 1. Hold near screen edge -> auto-flip Circular Dock pages OR Home Page 1 <-> Page 2
    // 2. Dwell steadily (>= 360ms) over another Home icon's center -> arm MergeIntoNewFolder!
    LaunchedEffect(isDragActive, dockPageCount) {
        if (!isDragActive) {
            dragController.clearRemoveZoneBounds()
            return@LaunchedEffect
        }
        var edgeDir = 0
        var edgeOnDock = false
        var edgeDwellMs = 0L
        var mergeCandidateIdx = -1
        var mergeDwellMs = 0L
        while (dragController.activeDrag != null) {
            delay(80L)
            val drag = dragController.activeDrag ?: break
            val w = rootWidthPx
            if (w <= 1f) continue
            val fx = dragController.fingerX
            val hovered = dragController.hoveredTarget
            val hoveringDock = hovered is LauncherDropTarget.DockSlot && dockPageCount > 1
            val dir = when {
                hoveringDock && fx >= w - dragEdgeFlipZonePx -> 1
                hoveringDock && fx <= dragEdgeFlipZonePx -> -1
                !hoveringDock && !drag.isFolder && fx >= w - dragEdgeFlipZonePx && pagerState.currentPage == 1 -> 1
                !hoveringDock && !drag.isFolder && fx <= dragEdgeFlipZonePx && pagerState.currentPage == 2 -> -1
                else -> 0
            }
            if (dir != 0 && dir == edgeDir && hoveringDock == edgeOnDock) {
                edgeDwellMs += 80L
                val dwellLimit = if (hoveringDock) 420L else 480L
                if (edgeDwellMs >= dwellLimit) {
                    haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                    if (hoveringDock) {
                        val nextDockVirtual = (dockPagerState.currentPage + dir)
                            .coerceIn(0, LauncherCircularDockMath.CIRCULAR_VIRTUAL_PAGES - 1)
                        runCatching {
                            dockPagerState.animateScrollToPage(nextDockVirtual, animationSpec = pagerSettleSpring)
                        }
                    } else {
                        val targetPage = (pagerState.currentPage + dir).coerceIn(1, 2)
                        if (targetPage != pagerState.currentPage) {
                            runCatching { pagerState.animateScrollToPage(targetPage, animationSpec = pagerSettleSpring) }
                        }
                    }
                    edgeDwellMs = 0L
                }
            } else {
                edgeDir = dir
                edgeOnDock = hoveringDock
                edgeDwellMs = 0L
            }

            // Icon-on-Icon dwell to merge into a new smart-named folder
            val draggedApp = drag.app
            if (draggedApp != null && hovered is LauncherDropTarget.HomeAppSlot) {
                val targetApp = homeGridApps.getOrNull(hovered.globalIndex)
                if (targetApp != null &&
                    targetApp.packageName != draggedApp.packageName &&
                    dragController.isFingerInsideHomeSlotCenter(hovered.globalIndex, w)
                ) {
                    if (hovered.globalIndex == mergeCandidateIdx) {
                        mergeDwellMs += 80L
                        if (mergeDwellMs >= 360L) {
                            if (dragController.promoteHoverToMerge(targetApp, hovered.globalIndex, hovered.page)) {
                                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                            }
                        }
                    } else {
                        mergeCandidateIdx = hovered.globalIndex
                        mergeDwellMs = 0L
                    }
                } else {
                    mergeCandidateIdx = -1
                    mergeDwellMs = 0L
                }
            } else if (hovered !is LauncherDropTarget.MergeIntoNewFolder) {
                mergeCandidateIdx = -1
                mergeDwellMs = 0L
            }
        }
    }

    fun updateIconDragHover() {
        val appendIdx = if (pagerState.currentPage == 1) {
            page0AppCap.coerceAtMost(homeGridApps.size)
        } else {
            homeGridApps.size
        }
        val changed = dragController.refreshHoverTarget(
            activePage = pagerState.currentPage,
            appendIndexForPage = appendIdx,
            magneticRadiusPx = dragMagneticRadiusPx,
            rootWidthPx = rootWidthPx,
        )
        if (changed) {
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        }
    }

    fun beginIconDrag(app: LauncherAppEntry, source: LauncherDragSource) {
        widgetEditMode = false
        dragController.startDrag(app, source)
        if (source == LauncherDragSource.AppDrawer) {
            // Keep drawerQuery untouched until drop/cancel so LazyVerticalGrid never disposes
            // the actively dragged item mid-gesture when searching in App Drawer.
            scope.launch { drawerProgress.animateTo(0f, drawerSpring) }
            if (pagerState.currentPage == 0) {
                scope.launch { pagerState.animateScrollToPage(1, animationSpec = pagerSettleSpring) }
            }
        }
        updateIconDragHover()
    }

    fun beginFolderDrag(folder: LauncherFolderEntry) {
        widgetEditMode = false
        dragController.startFolderDrag(folder)
        updateIconDragHover()
    }

    fun commitIconDrag() {
        val (drag, target) = dragController.finishDrag() ?: return
        if (drag.source == LauncherDragSource.AppDrawer) {
            drawerQuery = ""
        }
        val draggedFolder = drag.folder
        if (draggedFolder != null) {
            when (target) {
                is LauncherDropTarget.RemoveFromHome -> {
                    val restoredPkgs = draggedFolder.packages
                    AstmoraLauncherPreferences.deleteFolder(context, draggedFolder.id)
                    var curGrid = homeGridPackageList
                    restoredPkgs.forEach { pkg ->
                        curGrid = AstmoraLauncherPreferences.placeHomeAppAt(context, pkg, curGrid.size, curGrid)
                    }
                    launcherConfig = AstmoraLauncherPreferences.read(context)
                    Toast.makeText(context, "已解散文件夹「${draggedFolder.name}」，应用已回到桌面", Toast.LENGTH_SHORT).show()
                }
                is LauncherDropTarget.FolderTile -> {
                    val targetIdx = visibleFolders.indexOfFirst { it.id == target.folderId }
                    if (targetIdx >= 0 && target.folderId != draggedFolder.id) {
                        AstmoraLauncherPreferences.reorderFolder(context, draggedFolder.id, targetIdx)
                        launcherConfig = AstmoraLauncherPreferences.read(context)
                    }
                }
                else -> Unit
            }
            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            return
        }

        val draggedApp = drag.app ?: return
        val pkg = draggedApp.packageName
        when (target) {
            is LauncherDropTarget.RemoveFromHome -> {
                when (drag.source) {
                    LauncherDragSource.HomeGrid -> {
                        AstmoraLauncherPreferences.removeHomeApp(context, pkg, homeGridPackageList)
                        launcherConfig = AstmoraLauncherPreferences.read(context)
                        Toast.makeText(context, "已从主屏移出「${draggedApp.label}」", Toast.LENGTH_SHORT).show()
                    }
                    LauncherDragSource.Dock -> {
                        val updatedDock = dockApps.map { it.packageName }.filterNot { it == pkg }
                        OverlayPreferences.setPinnedPackages(context, updatedDock)
                        pinnedPackages = OverlayPreferences.pinnedPackages(context)
                        Toast.makeText(context, "已从底栏移出「${draggedApp.label}」", Toast.LENGTH_SHORT).show()
                    }
                    else -> Unit
                }
            }
            is LauncherDropTarget.MergeIntoNewFolder -> {
                if (pkg != target.targetApp.packageName) {
                    val smartName = LauncherCircularDockMath.inferSmartFolderName(target.targetApp, draggedApp)
                    AstmoraLauncherPreferences.createFolder(
                        context = context,
                        name = smartName,
                        initialPackages = listOf(target.targetApp.packageName, pkg),
                    )
                    AstmoraLauncherPreferences.removeHomeApp(context, target.targetApp.packageName, homeGridPackageList)
                    if (drag.source == LauncherDragSource.HomeGrid) {
                        AstmoraLauncherPreferences.removeHomeApp(context, pkg, homeGridPackageList)
                    } else if (drag.source == LauncherDragSource.Dock) {
                        val updatedDock = dockApps.map { it.packageName }.filterNot { it == pkg }
                        OverlayPreferences.setPinnedPackages(context, updatedDock)
                        pinnedPackages = OverlayPreferences.pinnedPackages(context)
                    }
                    launcherConfig = AstmoraLauncherPreferences.read(context)
                    Toast.makeText(context, "已合并创建文件夹「$smartName」", Toast.LENGTH_SHORT).show()
                }
            }
            is LauncherDropTarget.FolderTile -> {
                AstmoraLauncherPreferences.addAppToFolder(context, target.folderId, pkg)
                if (drag.source == LauncherDragSource.HomeGrid) {
                    AstmoraLauncherPreferences.removeHomeApp(context, pkg, homeGridPackageList)
                } else if (drag.source == LauncherDragSource.Dock) {
                    val updatedDock = dockApps.map { it.packageName }.filterNot { it == pkg }
                    OverlayPreferences.setPinnedPackages(context, updatedDock)
                    pinnedPackages = OverlayPreferences.pinnedPackages(context)
                }
                launcherConfig = AstmoraLauncherPreferences.read(context)
                Toast.makeText(context, "已放入文件夹「${target.folderName}」", Toast.LENGTH_SHORT).show()
            }
            is LauncherDropTarget.DockSlot -> {
                val activeDockPage = activeDockLogicalPageState.value
                val globalDockIndex = activeDockPage * LauncherCircularDockMath.DOCK_PAGE_SIZE + target.index
                val res = LauncherDragMath.resolveDockDrop(
                    currentDockPackages = dockApps.map { it.packageName },
                    packageName = pkg,
                    targetIndex = globalDockIndex,
                    maxDockCount = maxDockSlots,
                )
                OverlayPreferences.setPinnedPackages(context, res.updatedDockPackages)
                pinnedPackages = OverlayPreferences.pinnedPackages(context)
                if (drag.source == LauncherDragSource.HomeGrid) {
                    AstmoraLauncherPreferences.removeHomeApp(context, pkg, homeGridPackageList)
                }
                val evicted = res.evictedPackage
                if (evicted != null && evicted != pkg) {
                    AstmoraLauncherPreferences.placeHomeAppAt(
                        context = context,
                        packageName = evicted,
                        targetIndex = homeGridPackageList.size,
                        currentVisibleGridPackages = homeGridPackageList,
                    )
                }
                launcherConfig = AstmoraLauncherPreferences.read(context)
                if (drag.source != LauncherDragSource.Dock) {
                    val pageHint = if (dockPageCount > 1) "底栏第 ${activeDockPage + 1} 页" else "底栏"
                    Toast.makeText(context, "已固定「${draggedApp.label}」到$pageHint", Toast.LENGTH_SHORT).show()
                }
            }
            is LauncherDropTarget.HomeAppSlot -> {
                if (drag.source == LauncherDragSource.Dock) {
                    val updatedDock = dockApps.map { it.packageName }.filterNot { it == pkg }
                    OverlayPreferences.setPinnedPackages(context, updatedDock)
                    pinnedPackages = OverlayPreferences.pinnedPackages(context)
                }
                AstmoraLauncherPreferences.placeHomeAppAt(
                    context = context,
                    packageName = pkg,
                    targetIndex = target.globalIndex,
                    currentVisibleGridPackages = homeGridPackageList,
                )
                launcherConfig = AstmoraLauncherPreferences.read(context)
                if (drag.source == LauncherDragSource.AppDrawer) {
                    Toast.makeText(context, "已添加「${draggedApp.label}」到桌面", Toast.LENGTH_SHORT).show()
                }
            }
            is LauncherDropTarget.HomePageAppend -> {
                if (drag.source == LauncherDragSource.Dock) {
                    val updatedDock = dockApps.map { it.packageName }.filterNot { it == pkg }
                    OverlayPreferences.setPinnedPackages(context, updatedDock)
                    pinnedPackages = OverlayPreferences.pinnedPackages(context)
                }
                AstmoraLauncherPreferences.placeHomeAppAt(
                    context = context,
                    packageName = pkg,
                    targetIndex = target.appendIndex,
                    currentVisibleGridPackages = homeGridPackageList,
                )
                launcherConfig = AstmoraLauncherPreferences.read(context)
                if (drag.source == LauncherDragSource.AppDrawer) {
                    Toast.makeText(context, "已添加「${draggedApp.label}」到桌面", Toast.LENGTH_SHORT).show()
                }
            }
            null -> Unit
        }
        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
    }

    val backdropBrush = remember(glass.backdropColors) {
        Brush.verticalGradient(colors = glass.backdropColors)
    }
    val dockVisible by remember(pagerState) {
        derivedStateOf {
            pagerState.currentPage > 0 || pagerState.currentPageOffsetFraction > 0.04f
        }
    }
    val hubSettledActive by remember(pagerState) {
        derivedStateOf { pagerState.settledPage == 0 }
    }
    val page2SettledActive by remember(pagerState) {
        derivedStateOf { pagerState.settledPage == 2 }
    }

    val phoneUnreadTotal = remember(badgeCounts) { badgeCounts.values.sum() }
    val liveUserTurns = remember(robotState.turns) { robotState.turns.count { it.isUser } }
    val hubVisibleForDuty = isResumed && (hubSettledActive || standByModeOpen)

    // Rising-edge auto-StandBy on charging plug-in (fires once per plug-in; dismiss stays dismissed until replugged)
    var lastChargingObserved by remember { mutableStateOf(isCharging) }
    LaunchedEffect(isCharging, isResumed, launcherConfig.autoStandByOnCharge) {
        val pluggedInEdge = isCharging && !lastChargingObserved
        lastChargingObserved = isCharging
        if (pluggedInEdge &&
            isResumed &&
            launcherConfig.autoStandByOnCharge &&
            !standByModeOpen &&
            !dockManagerOpen &&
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

    val pinchMinSpanPx = with(density) { 108.dp.toPx() }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(backdropBrush)
            .onSizeChanged { rootWidthPx = it.width.toFloat() }
            .pointerInput(dragController, pinchMinSpanPx) {
                awaitPointerEventScope {
                    var pinchStartSpan = 0f
                    var pinchTriggered = false
                    while (true) {
                        val ev = awaitPointerEvent(PointerEventPass.Initial)
                        val pt = ev.changes.firstOrNull()?.position
                        if (pt != null) {
                            dragController.recordRootPointer(pt.x, pt.y)
                        }
                        val pressed = ev.changes.filter { it.pressed }
                        if (pressed.size == 2 &&
                            pagerState.currentPage != 0 &&
                            !drawerOpen &&
                            !modalOverlayOpen &&
                            !isDragActive
                        ) {
                            val p0 = pressed[0].position
                            val p1 = pressed[1].position
                            val span = hypot((p1.x - p0.x).toDouble(), (p1.y - p0.y).toDouble()).toFloat()
                            if (pinchStartSpan <= 0f) {
                                pinchStartSpan = span
                            } else if (!pinchTriggered &&
                                pinchStartSpan >= pinchMinSpanPx &&
                                span <= pinchStartSpan * 0.78f
                            ) {
                                pinchTriggered = true
                                pressed.forEach { it.consume() }
                                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                                customizeSheetOpen = true
                            } else if (pinchTriggered) {
                                pressed.forEach { it.consume() }
                            }
                        } else if (pressed.size < 2) {
                            pinchStartSpan = 0f
                            pinchTriggered = false
                        }
                    }
                }
            },
    ) {
        // 1. Main Home & Full-Screen Living Robot Canvas
        Box(
            modifier = Modifier
                .fillMaxSize()
                .graphicsLayer {
                    val drawerFrac = drawerProgress.value
                    val modalRec = modalRecessionState.value
                    val combinedDepth = maxOf(drawerFrac, modalRec * 0.72f)
                    val s = homeMotionScale.value * (1f - combinedDepth * 0.09f)
                    // Fade Home cleanly all the way to 0f as App Drawer opens -> ZERO double-icon ghosting!
                    val drawerFade = (1f - (drawerFrac * 1.45f)).coerceIn(0f, 1f)
                    scaleX = s
                    scaleY = s
                    alpha = (homeMotionAlpha.value * drawerFade * (1f - modalRec * 0.36f)).coerceIn(0f, 1f)
                    translationY = -drawerFrac * 30f
                },
        ) {
            HorizontalPager(
                state = pagerState,
                userScrollEnabled = !drawerOpen && !modalOverlayOpen && !isDragActive,
                beyondViewportPageCount = 1,
                pageSpacing = 0.dp,
                modifier = Modifier.fillMaxSize(),
            ) { page ->
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .graphicsLayer {
                            val pageOffset = ((pagerState.currentPage - page) + pagerState.currentPageOffsetFraction)
                                .absoluteValue
                                .coerceIn(0f, 1f)
                            val pageScale = if (page == 0) 1f else (1f - (pageOffset * 0.045f))
                            scaleX = pageScale
                            scaleY = pageScale
                            alpha = 1f - (pageOffset * 0.25f)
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
                            isActivePage = isResumed && hubSettledActive,
                            onRefreshDuty = refreshDutySnapshot,
                            onClearToolTrace = { robotVoiceEngine.clearToolTrace() },
                            onSkillsChanged = { skills = LauncherSkillsStore.loadSkills(context) },
                            onSelectAgent = { id, name -> robotVoiceEngine.selectAgent(id, name) },
                            onTapRobot = {
                                robotVoiceEngine.greetOnTouch(batteryPercent, isCharging)
                            },
                            onToggleVoice = { toggleRobotVoice() },
                            onStopContinuous = { robotVoiceEngine.stopContinuousDialogue(playExitSfx = false) },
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
                                    onClick = { if (widgetEditMode) widgetEditMode = false },
                                    onDoubleClick = { handleDoubleTapLock() },
                                    onLongClick = { customizeSheetOpen = true },
                                ),
                        ) {
                            // Sculpted Editorial Clock Header (Optionally hidden when user prefers a custom clock widget)
                            if (launcherConfig.showHomeClock) {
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
                            } else {
                                Spacer(modifier = Modifier.height(14.dp))
                            }

                            // Optional Primary System Widgets (supports 2×2 side-by-side HalfSquare or full-width!)
                            if (widgetEditMode) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Text(
                                        text = "小组件编辑中",
                                        color = Color(0xE8FFFFFF),
                                        fontSize = 13.sp,
                                        fontWeight = FontWeight.Medium,
                                        modifier = Modifier.weight(1f),
                                    )
                                    GlassActionPill(label = "+ 添加小组件", accent = glass.accent) { widgetPickerOpen = true }
                                    GlassActionPill(label = "完成") { widgetEditMode = false }
                                }
                            }
                            HostedWidgetRows(
                                widgets = page0Widgets,
                                context = context,
                                widgetManager = widgetManager,
                                editMode = widgetEditMode,
                                glass = glass,
                                onRequestEditMode = { widgetEditMode = true },
                                onDoneEditMode = { widgetEditMode = false },
                                onAddCompanionWidget = { widgetPickerOpen = true },
                                onCycleSize = { widgetId ->
                                    AstmoraLauncherPreferences.cycleWidgetSize(context, widgetId)
                                    launcherConfig = AstmoraLauncherPreferences.read(context)
                                },
                                onRemove = { widgetId ->
                                    widgetManager.deleteWidgetId(widgetId)
                                    AstmoraLauncherPreferences.removeWidget(context, widgetId)
                                    launcherConfig = AstmoraLauncherPreferences.read(context)
                                },
                            )

                            // Balanced Floating Retina App & Folder Grid (4 or 5 columns, merge-to-folder, draggable folders)
                            FloatingHomeSlotGrid(
                                context = context,
                                slots = page0Slots,
                                columns = gridColumns,
                                iconSize = homeIconSize,
                                showLabels = launcherConfig.showHomeLabels,
                                appsByPackage = appsByPackage,
                                badgeCounts = badgeCounts,
                                badgeStyle = launcherConfig.badgeStyle,
                                dragController = dragController,
                                onLaunchApp = { app, anchorView, bounds ->
                                    launchAppWithChoreography(app, anchorView, bounds, fromDrawer = false)
                                },
                                onLongPressApp = { app, bounds ->
                                    appMenuState = SelectedAppMenuState(
                                        app = app,
                                        fromHomeGrid = true,
                                        anchorBounds = bounds,
                                    )
                                },
                                onStartDragApp = { app -> beginIconDrag(app, LauncherDragSource.HomeGrid) },
                                onStartDragFolder = { folder -> beginFolderDrag(folder) },
                                onDragMoveApp = { updateIconDragHover() },
                                onEndDragApp = { commitIconDrag() },
                                onCancelDragApp = { dragController.cancelDrag() },
                                onOpenFolder = { folder -> expandedFolderId = folder.id },
                            )

                            Spacer(modifier = Modifier.height(6.dp))
                        }
                    } else {
                        // Page 2: Clean Frameless Extended Desktop Screen (no permanent Settings-style header!)
                        Column(
                            verticalArrangement = Arrangement.spacedBy(20.dp),
                            modifier = Modifier
                                .fillMaxSize()
                                .nestedScroll(homeNestedScrollConnection)
                                .statusBarsPadding()
                                .navigationBarsPadding()
                                .padding(start = 20.dp, end = 20.dp, top = 16.dp, bottom = 166.dp)
                                .verticalScroll(page1ScrollState)
                                .combinedClickable(
                                    interactionSource = remember { MutableInteractionSource() },
                                    indication = null,
                                    onClick = { if (widgetEditMode) widgetEditMode = false },
                                    onDoubleClick = { handleDoubleTapLock() },
                                    onLongClick = { customizeSheetOpen = true },
                                ),
                        ) {
                            if (widgetEditMode) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Text(
                                        text = "小组件编辑中",
                                        color = Color(0xE8FFFFFF),
                                        fontSize = 13.5.sp,
                                        fontWeight = FontWeight.Medium,
                                        modifier = Modifier.weight(1f),
                                    )
                                    GlassActionPill(label = "+ 添加小组件", accent = glass.accent) { widgetPickerOpen = true }
                                    GlassActionPill(label = "完成") { widgetEditMode = false }
                                }
                            }

                            if (launcherConfig.showAstmoraMeshCard) {
                                AstmoraNativeDesktopCard(
                                    context = context,
                                    glass = glass,
                                    hostConnected = ui.wsConnected,
                                    skills = skills,
                                    active = isResumed && page2SettledActive,
                                    onRunSkill = { cmd -> submitCommand(cmd) },
                                    onOpenAiAssistant = { openAiSheet(startVoice = false) },
                                    onOpenStandBy = { standByModeOpen = true },
                                )
                            }

                            if (page1Widgets.isEmpty() && page1Apps.isEmpty() && !launcherConfig.showAstmoraMeshCard) {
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
                                            Text("添加系统小组件或拖入应用", color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.Medium)
                                            Text("长按小组件可切换大小或移除，双指捏合随时定制桌面", color = Color(0xA8E2E8F0), fontSize = 11.5.sp)
                                        }
                                    }
                                }
                            } else if (page1Widgets.isNotEmpty()) {
                                HostedWidgetRows(
                                    widgets = page1Widgets,
                                    context = context,
                                    widgetManager = widgetManager,
                                    editMode = widgetEditMode,
                                    glass = glass,
                                    onRequestEditMode = { widgetEditMode = true },
                                    onDoneEditMode = { widgetEditMode = false },
                                    onAddCompanionWidget = { widgetPickerOpen = true },
                                    onCycleSize = { widgetId ->
                                        AstmoraLauncherPreferences.cycleWidgetSize(context, widgetId)
                                        launcherConfig = AstmoraLauncherPreferences.read(context)
                                    },
                                    onRemove = { widgetId ->
                                        widgetManager.deleteWidgetId(widgetId)
                                        AstmoraLauncherPreferences.removeWidget(context, widgetId)
                                        launcherConfig = AstmoraLauncherPreferences.read(context)
                                    },
                                )
                            }

                            if (page1Apps.isNotEmpty()) {
                                FloatingAppGrid(
                                    context = context,
                                    apps = page1Apps,
                                    columns = gridColumns,
                                    iconSize = homeIconSize,
                                    showLabels = launcherConfig.showHomeLabels,
                                    baseGlobalIndex = page0AppCap,
                                    page = 2,
                                    badgeCounts = badgeCounts,
                                    badgeStyle = launcherConfig.badgeStyle,
                                    dragController = dragController,
                                    onLaunch = { app, anchorView, bounds ->
                                        launchAppWithChoreography(app, anchorView, bounds, fromDrawer = false)
                                    },
                                    onLongPress = { app, bounds ->
                                        appMenuState = SelectedAppMenuState(
                                            app = app,
                                            fromHomeGrid = true,
                                            anchorBounds = bounds,
                                        )
                                    },
                                    onStartDrag = { app -> beginIconDrag(app, LauncherDragSource.HomeGrid) },
                                    onDragMove = { updateIconDragHover() },
                                    onEndDrag = { commitIconDrag() },
                                    onCancelDrag = { dragController.cancelDrag() },
                                )
                            }

                            Spacer(modifier = Modifier.height(12.dp))
                        }
                    }
                }
            }

            // 2. Floating Bottom Architecture (1:1 Finger-Tracked Glide-Out on Page 0 Living Robot Hub!)
            if (dockVisible) {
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
                            val immersion = (1f - (pagerState.currentPage + pagerState.currentPageOffsetFraction))
                                .coerceIn(0f, 1f)
                            translationY = dockHideSpanPx * immersion
                            alpha = (1f - immersion * 1.45f).coerceIn(0f, 1f)
                        }
                        .pointerInput(drawerDragSpanPx) {
                            var lastVelocity = 0f
                            var verticalDragEngaged = false
                            detectVerticalDragGestures(
                                onDragStart = {
                                    lastVelocity = 0f
                                    verticalDragEngaged = drawerProgress.value > 0.005f ||
                                        isPagerAlignedForVerticalGesture(
                                            currentPageOffsetFraction = pagerState.currentPageOffsetFraction,
                                            isPagerScrolling = pagerState.isScrollInProgress,
                                        )
                                },
                                onVerticalDrag = { _, dragAmount ->
                                    if (!verticalDragEngaged) return@detectVerticalDragGestures
                                    lastVelocity = dragAmount * 45f
                                    val next = (drawerProgress.value - dragAmount / drawerDragSpanPx).coerceIn(0f, 1f)
                                    scope.launch { drawerProgress.snapTo(next) }
                                },
                                onDragEnd = {
                                    if (verticalDragEngaged) settleDrawerAfterDrag(lastVelocity)
                                    verticalDragEngaged = false
                                },
                                onDragCancel = {
                                    if (verticalDragEngaged) settleDrawerAfterDrag(0f)
                                    verticalDragEngaged = false
                                },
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
                    HomePageIndicatorDots(
                        pagerState = pagerState,
                        onOpenDrawer = { openDrawerAnimated() },
                        onSelectPage = { idx -> scope.launch { pagerState.animateScrollToPage(idx) } },
                    )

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
                            val topUnreadEntry = remember(badgeCounts, appsByPackage) {
                                badgeCounts.entries
                                    .filter { it.value > 0 }
                                    .maxByOrNull { it.value }
                            }
                            val livePillText = resolveLiveContextPillLabel(
                                phoneAgentState = phoneAgentState,
                                hasVirtualBg = hasVirtualBg,
                                topUnreadAppLabel = topUnreadEntry?.key?.let { appsByPackage[it]?.label },
                                topUnreadCount = topUnreadEntry?.value ?: 0,
                                totalUnreadCount = phoneUnreadTotal,
                                isCharging = isCharging,
                                batteryPercent = batteryPercent,
                                hostConnected = ui.wsConnected,
                            )
                            Text(
                                text = livePillText,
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

                // Isolated Infinite Circular Multi-Page Floating Dock:
                // Recomposition is strictly scoped inside LauncherCircularDock so swiping Dock pages
                // or hovering Dock slots NEVER recomposes AstmoraHomeScreen or HostedAppWidgetCard!
                LauncherCircularDock(
                    context = context,
                    dockPagerState = dockPagerState,
                    dockPages = dockPages,
                    dockPageCount = dockPageCount,
                    activeDockLogicalPageState = activeDockLogicalPageState,
                    showDockLabels = launcherConfig.showDockLabels,
                    badgeCounts = badgeCounts,
                    badgeStyle = launcherConfig.badgeStyle,
                    glass = glass,
                    dragController = dragController,
                    onLaunchApp = { entry, anchorView, bounds ->
                        launchAppWithChoreography(entry, anchorView, bounds, fromDrawer = false)
                    },
                    onLongPressApp = { entry, bounds ->
                        appMenuState = SelectedAppMenuState(
                            app = entry,
                            fromHomeGrid = false,
                            anchorBounds = bounds,
                        )
                    },
                    onStartDragApp = { entry -> beginIconDrag(entry, LauncherDragSource.Dock) },
                    onDragMoveApp = { updateIconDragHover() },
                    onEndDragApp = { commitIconDrag() },
                    onCancelDragApp = { dragController.cancelDrag() },
                    onSelectDockPage = { pageIdx ->
                        val targetVirtual = LauncherCircularDockMath.shortestVirtualTargetForLogicalPage(
                            currentVirtualPage = dockPagerState.currentPage,
                            targetLogicalPage = pageIdx,
                            realPageCount = dockPageCount,
                        )
                        scope.launch {
                            dockPagerState.animateScrollToPage(
                                page = targetVirtual,
                                animationSpec = pagerSettleSpring,
                            )
                        }
                    },
                )
            }
            }
        }

        // 3. Real 1:1 Finger-Tracked Frosted App Drawer Overlay (Zero Ghost Bleed!)
        // Kept mounted while an App Drawer icon is being dragged onto Home so its pointer stream
        // stays uninterrupted even after the drawer fades out to reveal the Home grid underneath.
        if (drawerVisible || isDraggingFromDrawer) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .graphicsLayer {
                        val frac = drawerProgress.value
                        val drawerScale = 0.94f + 0.06f * frac
                        alpha = (frac * 1.45f).coerceIn(0f, 1f)
                        translationY = drawerOffsetSpanPx * (1f - frac)
                        scaleX = drawerScale
                        scaleY = drawerScale
                    },
            ) {
                LauncherAppDrawerOverlay(
                    context = context,
                    apps = installedApps,
                    skills = skills,
                    pinnedDockPackages = pinnedPackages,
                    pinnedHomePackages = homeGridPackageList,
                    recentPackages = recentPackages,
                    hiddenPackages = launcherConfig.hiddenPackages,
                    glass = glass,
                    query = drawerQuery,
                    autoFocusSearch = drawerAutoFocusSearch,
                    onAutoFocusConsumed = { drawerAutoFocusSearch = false },
                    draggingPackage = if (isDraggingFromDrawer) dragController.activeDrag?.app?.packageName else null,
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
                    onLongPressApp = { app, bounds ->
                        appMenuState = SelectedAppMenuState(
                            app = app,
                            fromHomeGrid = false,
                            anchorBounds = bounds,
                        )
                    },
                    onStartDragAppToHome = { app -> beginIconDrag(app, LauncherDragSource.AppDrawer) },
                    onDragMoveAppToHome = { updateIconDragHover() },
                    onEndDragAppToHome = { commitIconDrag() },
                    onCancelDragAppToHome = {
                        dragController.cancelDrag()
                        drawerQuery = ""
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

        // 6. Desktop Customize Sheet (Long-press blank desktop or 2-finger pinch-in)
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
                pinnedDockPackages = pinnedPackages,
                glass = glass,
                onDismiss = { customizeSheetOpen = false },
                onOpenWidgetPicker = { widgetPickerOpen = true },
                onOpenNewFolder = { addToFolderState = AddToFolderDialogState(app = null) },
                onOpenStandBy = { standByModeOpen = true },
                onOpenDockManager = { dockManagerOpen = true },
                onRestoreDockPackages = { restored ->
                    OverlayPreferences.setPinnedPackages(context, restored)
                    pinnedPackages = OverlayPreferences.pinnedPackages(context)
                },
                onConfigUpdated = { updated ->
                    launcherConfig = updated
                    onLauncherConfigChanged()
                },
            )
        }

        // 6b. Visual Multi-Page Circular Dock Manager Sheet
        AnimatedVisibility(
            visible = dockManagerOpen,
            enter = fadeIn() + slideInVertically(
                animationSpec = spring(dampingRatio = 0.86f, stiffness = 420f),
                initialOffsetY = { it / 3 },
            ),
            exit = fadeOut() + slideOutVertically { it / 3 },
        ) {
            LauncherDockManagerSheet(
                context = context,
                dockApps = dockApps,
                allApps = installedApps,
                dockPageCount = effectiveDockPages,
                glass = glass,
                onDismiss = { dockManagerOpen = false },
                onUpdateDockPackages = { nextPackages ->
                    OverlayPreferences.setPinnedPackages(context, nextPackages)
                    pinnedPackages = OverlayPreferences.pinnedPackages(context)
                },
            )
        }

        // 7. Anchored Liquid-Glass Context Popover & Native Shortcuts Menu
        AnimatedVisibility(
            visible = appMenuState != null,
            enter = fadeIn(spring(stiffness = 560f)) + scaleIn(
                initialScale = 0.88f,
                animationSpec = spring(dampingRatio = 0.78f, stiffness = 500f),
            ),
            exit = fadeOut(spring(stiffness = 620f)) + scaleOut(targetScale = 0.92f),
        ) {
            appMenuState?.let { menu ->
                val pkg = menu.app.packageName
                LauncherAppActionSheet(
                    context = context,
                    app = menu.app,
                    anchorBounds = menu.anchorBounds,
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
                        AstmoraLauncherPreferences.placeHomeAppAt(context, pkg, homeGridPackageList.size, homeGridPackageList)
                        launcherConfig = AstmoraLauncherPreferences.read(context)
                        val removedLabel = appsByPackage[pkg]?.label ?: pkg
                        Toast.makeText(context, "已将「$removedLabel」移回桌面", Toast.LENGTH_SHORT).show()
                        if (launcherConfig.folders.none { it.id == folder.id }) {
                            expandedFolderId = null
                        }
                    },
                    onDissolveFolder = {
                        val restoredPkgs = folder.packages
                        AstmoraLauncherPreferences.deleteFolder(context, folder.id)
                        var curGrid = homeGridPackageList
                        restoredPkgs.forEach { pkg ->
                            curGrid = AstmoraLauncherPreferences.placeHomeAppAt(context, pkg, curGrid.size, curGrid)
                        }
                        launcherConfig = AstmoraLauncherPreferences.read(context)
                        Toast.makeText(context, "已解散文件夹「${folder.name}」，应用已回到桌面", Toast.LENGTH_SHORT).show()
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
        // 11. Isolated Floating Drag-and-Drop HUD (never recomposes AstmoraHomeScreen during drag!)
        if (isDragActive) {
            LauncherDragHudOverlay(
                context = context,
                dragController = dragController,
                appsByPackage = appsByPackage,
                dockPageCount = dockPageCount,
                activeDockLogicalPageState = activeDockLogicalPageState,
                dragGhostHalfPx = dragGhostHalfPx,
                dragGhostLiftPx = dragGhostLiftPx,
            )
        }
    }
}

@Composable
private fun HomePageIndicatorDots(
    pagerState: PagerState,
    onOpenDrawer: () -> Unit,
    onSelectPage: (Int) -> Unit,
) {
    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .clip(CircleShape)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) { onOpenDrawer() }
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
                    .clickable { onSelectPage(idx) },
            )
        }
    }
}

@Composable
private fun LauncherCircularDock(
    context: Context,
    dockPagerState: PagerState,
    dockPages: List<List<LauncherAppEntry>>,
    dockPageCount: Int,
    activeDockLogicalPageState: State<Int>,
    showDockLabels: Boolean,
    badgeCounts: Map<String, Int>,
    badgeStyle: LauncherBadgeStyle,
    glass: LauncherGlassPalette,
    dragController: LauncherDragController,
    onLaunchApp: (LauncherAppEntry, View, Rect?) -> Unit,
    onLongPressApp: (LauncherAppEntry, Rect?) -> Unit,
    onStartDragApp: (LauncherAppEntry) -> Unit,
    onDragMoveApp: () -> Unit,
    onEndDragApp: () -> Unit,
    onCancelDragApp: () -> Unit,
    onSelectDockPage: (Int) -> Unit,
) {
    val dockShape = remember { RoundedCornerShape(28.dp) }
    val activeDrag = dragController.activeDrag
    val hoveredTarget = dragController.hoveredTarget
    val dockHovered = hoveredTarget is LauncherDropTarget.DockSlot
    val hoveredRim = remember { Brush.verticalGradient(listOf(Color(0xCC7DD3FC), Color(0x8838BDF8))) }

    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(if (dockPageCount > 1) 6.dp else 0.dp),
        modifier = Modifier
            .fillMaxWidth()
            .onGloballyPositioned { coords ->
                dragController.registerDockContainerCoords(coords)
            }
            .liquidGlassSurface(
                shape = dockShape,
                brush = glass.dockBrush,
                rimBrush = if (dockHovered) hoveredRim else glass.rimBrush,
                borderWidth = if (dockHovered) 1.2.dp else 0.55.dp,
            )
            .padding(
                top = 11.dp,
                bottom = if (dockPageCount > 1) 7.dp else 12.dp,
            ),
    ) {
        HorizontalPager(
            state = dockPagerState,
            userScrollEnabled = dockPageCount > 1 && activeDrag == null,
            beyondViewportPageCount = if (dockPageCount > 1) 1 else 0,
            pageSpacing = 0.dp,
            modifier = Modifier.fillMaxWidth(),
        ) { virtualPage ->
            val logicalPage = LauncherCircularDockMath.logicalPageIndex(virtualPage, dockPageCount)
            val pageApps = dockPages.getOrElse(logicalPage) { emptyList() }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceEvenly,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp)
                    .graphicsLayer {
                        if (dockPageCount > 1) {
                            val off = ((dockPagerState.currentPage - virtualPage) +
                                dockPagerState.currentPageOffsetFraction)
                                .absoluteValue
                                .coerceIn(0f, 1f)
                            val s = 1f - off * 0.05f
                            scaleX = s
                            scaleY = s
                            alpha = 1f - off * 0.35f
                        }
                    },
            ) {
                pageApps.forEachIndexed { slotInPage, app ->
                    val slotHovered = dockHovered &&
                        virtualPage == dockPagerState.currentPage &&
                        (hoveredTarget as? LauncherDropTarget.DockSlot)?.index == slotInPage
                    InteractiveAppIconTile(
                        context = context,
                        entry = app,
                        showLabel = showDockLabels,
                        iconSize = 50.dp,
                        badgeCount = badgeCounts[app.packageName] ?: 0,
                        badgeStyle = badgeStyle,
                        isBeingDragged = activeDrag?.source == LauncherDragSource.Dock &&
                            activeDrag.app?.packageName == app.packageName,
                        isDropTargetHighlighted = slotHovered,
                        dragEnabled = true,
                        modifier = Modifier
                            .weight(1f)
                            .onGloballyPositioned { coords ->
                                if (virtualPage == dockPagerState.currentPage) {
                                    dragController.registerDockSlotCoords(slotInPage, coords)
                                }
                            },
                        onLaunch = onLaunchApp,
                        onLongPress = { entry -> onLongPressApp(entry, null) },
                        onLongPressWithBounds = onLongPressApp,
                        onDragStart = onStartDragApp,
                        onDragMove = onDragMoveApp,
                        onDragEnd = onEndDragApp,
                        onDragCancel = onCancelDragApp,
                    )
                }
                repeat((LauncherCircularDockMath.DOCK_PAGE_SIZE - pageApps.size).coerceAtLeast(0)) {
                    Spacer(modifier = Modifier.weight(1f))
                }
            }
        }

        if (dockPageCount > 1) {
            val activeLogical = activeDockLogicalPageState.value
            Row(
                horizontalArrangement = Arrangement.spacedBy(5.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                repeat(dockPageCount) { pageIdx ->
                    val active = activeLogical == pageIdx
                    val dotW by animateDpAsState(
                        targetValue = if (active) 12.dp else 4.dp,
                        animationSpec = spring(dampingRatio = 0.75f, stiffness = 480f),
                        label = "dockDotW",
                    )
                    Box(
                        modifier = Modifier
                            .height(3.5.dp)
                            .width(dotW)
                            .clip(CircleShape)
                            .background(if (active) Color(0xEBFFFFFF) else Color(0x45FFFFFF))
                            .clickable(
                                interactionSource = remember { MutableInteractionSource() },
                                indication = null,
                            ) { onSelectDockPage(pageIdx) },
                    )
                }
            }
        }
    }
}

@Composable
private fun LauncherDragHudOverlay(
    context: Context,
    dragController: LauncherDragController,
    appsByPackage: Map<String, LauncherAppEntry>,
    dockPageCount: Int,
    activeDockLogicalPageState: State<Int>,
    dragGhostHalfPx: Float,
    dragGhostLiftPx: Float,
) {
    val activeDrag = dragController.activeDrag ?: return
    val hovered = dragController.hoveredTarget
    val isOverRemove = hovered is LauncherDropTarget.RemoveFromHome
    val canRemoveFromHome = activeDrag.source != LauncherDragSource.AppDrawer
    val removeLabel = if (activeDrag.isFolder) {
        if (isOverRemove) "松手解散文件夹" else "拖到此处解散文件夹"
    } else {
        if (isOverRemove) "松手移出主屏" else "拖到此处移出主屏"
    }
    val guideText = when (hovered) {
        is LauncherDropTarget.RemoveFromHome -> if (activeDrag.isFolder) {
            "松手解散文件夹「${activeDrag.displayLabel}」并恢复应用"
        } else {
            "松手从主屏移出「${activeDrag.displayLabel}」"
        }
        is LauncherDropTarget.MergeIntoNewFolder -> "松手与「${hovered.targetApp.label}」合并为新文件夹"
        is LauncherDropTarget.FolderTile -> if (activeDrag.isFolder) {
            "松手与「${hovered.folderName}」交换文件夹顺序"
        } else {
            "松手放入文件夹「${hovered.folderName}」"
        }
        is LauncherDropTarget.DockSlot -> if (dockPageCount > 1) {
            "松手固定到底栏第 ${activeDockLogicalPageState.value + 1} 页第 ${hovered.index + 1} 位"
        } else {
            "松手固定到底栏第 ${hovered.index + 1} 位"
        }
        is LauncherDropTarget.HomeAppSlot -> "松手放到桌面第 ${hovered.globalIndex + 1} 位（停顿可合建文件夹）"
        is LauncherDropTarget.HomePageAppend -> "松手添加到桌面"
        null -> if (canRemoveFromHome) "拖到顶部可移出，停顿在另一图标上可合并建夹" else "拖动到桌面、文件夹或底栏松手放置"
    }

    Box(modifier = Modifier.fillMaxSize()) {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier
                .align(Alignment.TopCenter)
                .statusBarsPadding()
                .padding(top = 10.dp, start = 20.dp, end = 20.dp),
        ) {
            if (canRemoveFromHome) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier
                        .onGloballyPositioned { coords ->
                            dragController.registerRemoveZoneCoords(coords)
                        }
                        .clip(CircleShape)
                        .background(if (isOverRemove) Color(0xE0DC2626) else Color(0xC0121826))
                        .border(
                            width = if (isOverRemove) 1.2.dp else 0.7.dp,
                            color = if (isOverRemove) Color(0xFFFCA5A5) else Color(0x45FFFFFF),
                            shape = CircleShape,
                        )
                        .padding(horizontal = 16.dp, vertical = 8.dp),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_trash_2),
                        contentDescription = removeLabel,
                        tint = if (isOverRemove) Color.White else Color(0xFFFCA5A5),
                        modifier = Modifier.size(14.dp),
                    )
                    Text(
                        text = removeLabel,
                        color = Color.White,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }
            Box(
                modifier = Modifier
                    .clip(CircleShape)
                    .background(
                        if (hovered is LauncherDropTarget.MergeIntoNewFolder) Color(0xD80F2E4E) else Color(0xB80A1020),
                    )
                    .border(
                        width = if (hovered is LauncherDropTarget.MergeIntoNewFolder) 1.dp else 0.6.dp,
                        color = if (hovered is LauncherDropTarget.MergeIntoNewFolder) Color(0xCC7DD3FC) else Color(0x367DD3FC),
                        shape = CircleShape,
                    )
                    .padding(horizontal = 14.dp, vertical = 5.dp),
            ) {
                Text(
                    text = guideText,
                    color = Color(0xF0E0F2FE),
                    fontSize = 11.5.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }

        // 120Hz zero-recomposition floating lifted ghost icon or folder tracking fingerX/fingerY in graphicsLayer
        Box(
            modifier = Modifier
                .graphicsLayer {
                    translationX = dragController.fingerX - dragGhostHalfPx
                    translationY = dragController.fingerY - dragGhostHalfPx - dragGhostLiftPx
                    scaleX = 1.15f
                    scaleY = 1.15f
                    alpha = 0.96f
                },
        ) {
            val app = activeDrag.app
            val folder = activeDrag.folder
            if (app != null) {
                HomeAppIconTile(
                    context = context,
                    entry = app,
                    showLabel = false,
                    iconSize = 62.dp,
                    floatingOnWallpaper = true,
                    badgeStyle = LauncherBadgeStyle.Hidden,
                )
            } else if (folder != null) {
                HomeFolderIconTile(
                    context = context,
                    folder = folder,
                    appsByPackage = appsByPackage,
                    badgeCounts = emptyMap(),
                    badgeStyle = LauncherBadgeStyle.Hidden,
                    showLabel = false,
                    iconSize = 62.dp,
                    onOpen = {},
                    onLongPress = {},
                )
            }
        }
    }
}

@Composable
private fun FloatingHomeSlotGrid(
    context: Context,
    slots: List<HomeGridSlot>,
    columns: Int,
    iconSize: androidx.compose.ui.unit.Dp,
    showLabels: Boolean,
    appsByPackage: Map<String, LauncherAppEntry>,
    badgeCounts: Map<String, Int>,
    badgeStyle: LauncherBadgeStyle,
    dragController: LauncherDragController,
    onLaunchApp: (LauncherAppEntry, View, Rect?) -> Unit,
    onLongPressApp: (LauncherAppEntry, Rect?) -> Unit,
    onStartDragApp: (LauncherAppEntry) -> Unit,
    onStartDragFolder: (LauncherFolderEntry) -> Unit,
    onDragMoveApp: () -> Unit,
    onEndDragApp: () -> Unit,
    onCancelDragApp: () -> Unit,
    onOpenFolder: (LauncherFolderEntry) -> Unit,
) {
    if (slots.isEmpty()) return
    val cols = columns.coerceIn(4, 5)
    val indexedSlots = remember(slots) {
        var appIdx = 0
        slots.map { slot ->
            when (slot) {
                is HomeGridSlot.FolderSlot -> slot to -1
                is HomeGridSlot.AppSlot -> slot to (appIdx++)
            }
        }
    }
    val rows = remember(indexedSlots, cols) { indexedSlots.chunked(cols) }
    val activeDrag = dragController.activeDrag
    val hovered = dragController.hoveredTarget
    val rowGap = if (cols >= 5) 18.dp else 22.dp
    val colGap = if (cols >= 5) 6.dp else 10.dp
    Column(verticalArrangement = Arrangement.spacedBy(rowGap), modifier = Modifier.fillMaxWidth()) {
        rows.forEach { rowItems ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(colGap),
                modifier = Modifier.fillMaxWidth(),
            ) {
                rowItems.forEach { (slot, globalAppIdx) ->
                    when (slot) {
                        is HomeGridSlot.FolderSlot -> {
                            val folderHovered = (hovered as? LauncherDropTarget.FolderTile)?.folderId == slot.folder.id
                            val folderBeingDragged = activeDrag?.source == LauncherDragSource.HomeFolder &&
                                activeDrag.folder?.id == slot.folder.id
                            HomeFolderIconTile(
                                context = context,
                                folder = slot.folder,
                                appsByPackage = appsByPackage,
                                badgeCounts = badgeCounts,
                                badgeStyle = badgeStyle,
                                showLabel = showLabels,
                                iconSize = iconSize,
                                isBeingDragged = folderBeingDragged,
                                isDropTargetHighlighted = folderHovered && !folderBeingDragged,
                                dragEnabled = true,
                                modifier = Modifier
                                    .weight(1f)
                                    .onGloballyPositioned { coords ->
                                        dragController.registerFolderSlotCoords(
                                            folderId = slot.folder.id,
                                            folderName = slot.folder.name,
                                            coords = coords,
                                        )
                                    },
                                onOpen = onOpenFolder,
                                onLongPress = onOpenFolder,
                                onDragStart = onStartDragFolder,
                                onDragMove = onDragMoveApp,
                                onDragEnd = onEndDragApp,
                                onDragCancel = onCancelDragApp,
                            )
                        }
                        is HomeGridSlot.AppSlot -> {
                            val slotHovered = (hovered as? LauncherDropTarget.HomeAppSlot)?.let {
                                it.page == 1 && it.globalIndex == globalAppIdx
                            } == true
                            val mergeHovered = (hovered as? LauncherDropTarget.MergeIntoNewFolder)?.let {
                                it.page == 1 && it.globalIndex == globalAppIdx
                            } == true
                            val beingDragged = activeDrag?.source == LauncherDragSource.HomeGrid &&
                                activeDrag.app?.packageName == slot.app.packageName
                            InteractiveAppIconTile(
                                context = context,
                                entry = slot.app,
                                showLabel = showLabels,
                                iconSize = iconSize,
                                floatingOnWallpaper = true,
                                badgeCount = badgeCounts[slot.app.packageName] ?: 0,
                                badgeStyle = badgeStyle,
                                isBeingDragged = beingDragged,
                                isDropTargetHighlighted = slotHovered && !beingDragged,
                                isMergeTargetHighlighted = mergeHovered && !beingDragged,
                                dragEnabled = true,
                                modifier = Modifier
                                    .weight(1f)
                                    .onGloballyPositioned { coords ->
                                        dragController.registerHomeSlotCoords(
                                            globalIndex = globalAppIdx,
                                            page = 1,
                                            coords = coords,
                                        )
                                    },
                                onLaunch = onLaunchApp,
                                onLongPress = { entry -> onLongPressApp(entry, null) },
                                onLongPressWithBounds = onLongPressApp,
                                onDragStart = onStartDragApp,
                                onDragMove = onDragMoveApp,
                                onDragEnd = onEndDragApp,
                                onDragCancel = onCancelDragApp,
                            )
                        }
                    }
                }
                repeat(cols - rowItems.size) {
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
    columns: Int = 4,
    iconSize: androidx.compose.ui.unit.Dp = 55.dp,
    showLabels: Boolean = true,
    baseGlobalIndex: Int = 0,
    page: Int = 2,
    badgeCounts: Map<String, Int> = emptyMap(),
    badgeStyle: LauncherBadgeStyle = LauncherBadgeStyle.Count,
    dragController: LauncherDragController,
    onLaunch: (LauncherAppEntry, View, Rect?) -> Unit,
    onLongPress: (LauncherAppEntry, Rect?) -> Unit,
    onStartDrag: (LauncherAppEntry) -> Unit,
    onDragMove: () -> Unit,
    onEndDrag: () -> Unit,
    onCancelDrag: () -> Unit,
) {
    if (apps.isEmpty()) return
    val cols = columns.coerceIn(4, 5)
    val indexed = remember(apps, baseGlobalIndex) {
        apps.mapIndexed { idx, app -> (baseGlobalIndex + idx) to app }
    }
    val rows = remember(indexed, cols) { indexed.chunked(cols) }
    val activeDrag = dragController.activeDrag
    val hovered = dragController.hoveredTarget
    val rowGap = if (cols >= 5) 18.dp else 22.dp
    val colGap = if (cols >= 5) 6.dp else 10.dp
    Column(verticalArrangement = Arrangement.spacedBy(rowGap), modifier = Modifier.fillMaxWidth()) {
        rows.forEach { rowItems ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(colGap),
                modifier = Modifier.fillMaxWidth(),
            ) {
                rowItems.forEach { (globalIdx, app) ->
                    val slotHovered = (hovered as? LauncherDropTarget.HomeAppSlot)?.let {
                        it.page == page && it.globalIndex == globalIdx
                    } == true
                    val mergeHovered = (hovered as? LauncherDropTarget.MergeIntoNewFolder)?.let {
                        it.page == page && it.globalIndex == globalIdx
                    } == true
                    val beingDragged = activeDrag?.source == LauncherDragSource.HomeGrid &&
                        activeDrag.app?.packageName == app.packageName
                    InteractiveAppIconTile(
                        context = context,
                        entry = app,
                        showLabel = showLabels,
                        iconSize = iconSize,
                        floatingOnWallpaper = true,
                        badgeCount = badgeCounts[app.packageName] ?: 0,
                        badgeStyle = badgeStyle,
                        isBeingDragged = beingDragged,
                        isDropTargetHighlighted = slotHovered && !beingDragged,
                        isMergeTargetHighlighted = mergeHovered && !beingDragged,
                        dragEnabled = true,
                        modifier = Modifier
                            .weight(1f)
                            .onGloballyPositioned { coords ->
                                dragController.registerHomeSlotCoords(
                                    globalIndex = globalIdx,
                                    page = page,
                                    coords = coords,
                                )
                            },
                        onLaunch = onLaunch,
                        onLongPress = { entry -> onLongPress(entry, null) },
                        onLongPressWithBounds = onLongPress,
                        onDragStart = onStartDrag,
                        onDragMove = onDragMove,
                        onDragEnd = onEndDrag,
                        onDragCancel = onCancelDrag,
                    )
                }
                repeat(cols - rowItems.size) {
                    Spacer(modifier = Modifier.weight(1f))
                }
            }
        }
    }
}

/**
 * Custom FrameLayout wrapper for native Android AppWidgetHostViews:
 * - Hardware-clips cleanly to flagship 26dp rounded corners (zero nested frame/double bezel).
 * - Detects steady long-press (~460ms) without breaking internal widget taps or scrolling,
 *   letting users enter widget resize/remove mode directly on Home Page 1 or Page 2.
 */
private class WidgetLongPressFrameLayout(
    context: Context,
    cornerRadiusPx: Float,
    var onLongPressWidget: () -> Unit,
) : FrameLayout(context) {
    var lastAppliedWidthDp: Int = -1
    var lastAppliedHeightDp: Int = -1
    private val touchSlop = ViewConfiguration.get(context).scaledTouchSlop.toFloat()
    private var downX = 0f
    private var downY = 0f
    private var longPressFired = false
    private val longPressRunnable = Runnable {
        longPressFired = true
        performHapticFeedback(android.view.HapticFeedbackConstants.LONG_PRESS)
        onLongPressWidget()
    }

    init {
        clipChildren = true
        clipToPadding = true
        clipToOutline = true
        outlineProvider = object : ViewOutlineProvider() {
            override fun getOutline(view: View, outline: Outline) {
                outline.setRoundRect(0, 0, view.width, view.height, cornerRadiusPx)
            }
        }
    }

    override fun onInterceptTouchEvent(ev: MotionEvent): Boolean {
        when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                downX = ev.x
                downY = ev.y
                longPressFired = false
                removeCallbacks(longPressRunnable)
                postDelayed(longPressRunnable, 460L)
            }
            MotionEvent.ACTION_MOVE -> {
                if (hypot((ev.x - downX).toDouble(), (ev.y - downY).toDouble()) > touchSlop) {
                    removeCallbacks(longPressRunnable)
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                removeCallbacks(longPressRunnable)
                if (longPressFired) {
                    longPressFired = false
                    return true
                }
            }
        }
        return false
    }

    override fun onDetachedFromWindow() {
        removeCallbacks(longPressRunnable)
        super.onDetachedFromWindow()
    }
}

/**
 * Renders desktop widgets in rows, pairing consecutive [LauncherWidgetSize.HalfSquare]
 * widgets cleanly side-by-side (2×2 + 2×2) while keeping full-width widgets edge-to-edge.
 */
@Composable
private fun HostedWidgetRows(
    widgets: List<LauncherWidgetEntry>,
    context: Context,
    widgetManager: LauncherWidgetManager,
    editMode: Boolean,
    glass: LauncherGlassPalette,
    onRequestEditMode: () -> Unit,
    onDoneEditMode: () -> Unit,
    onAddCompanionWidget: () -> Unit,
    onCycleSize: (Int) -> Unit,
    onRemove: (Int) -> Unit,
) {
    val rows = remember(widgets) { groupWidgetsIntoRows(widgets) }
    if (rows.isEmpty()) return
    Column(
        verticalArrangement = Arrangement.spacedBy(14.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        rows.forEach { rowEntries ->
            if (rowEntries.size == 2) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    rowEntries.forEach { entry ->
                        key(entry.appWidgetId, entry.size) {
                            HostedAppWidgetCard(
                                context = context,
                                entry = entry,
                                widgetManager = widgetManager,
                                editMode = editMode,
                                glass = glass,
                                modifier = Modifier.weight(1f),
                                onRequestEditMode = onRequestEditMode,
                                onDoneEditMode = onDoneEditMode,
                                onCycleSize = { onCycleSize(entry.appWidgetId) },
                                onRemove = { onRemove(entry.appWidgetId) },
                            )
                        }
                    }
                }
            } else {
                val entry = rowEntries.first()
                if (entry.size == LauncherWidgetSize.HalfSquare) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        verticalAlignment = Alignment.Bottom,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        key(entry.appWidgetId, entry.size) {
                            HostedAppWidgetCard(
                                context = context,
                                entry = entry,
                                widgetManager = widgetManager,
                                editMode = editMode,
                                glass = glass,
                                modifier = Modifier.weight(1f),
                                onRequestEditMode = onRequestEditMode,
                                onDoneEditMode = onDoneEditMode,
                                onCycleSize = { onCycleSize(entry.appWidgetId) },
                                onRemove = { onRemove(entry.appWidgetId) },
                            )
                        }
                        if (editMode) {
                            val addShape = remember { RoundedCornerShape(26.dp) }
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .weight(1f)
                                    .height(entry.size.heightDp.dp)
                                    .clip(addShape)
                                    .background(Color(0x280E1525))
                                    .border(1.dp, Color(0x527DD3FC), addShape)
                                    .clickable { onAddCompanionWidget() }
                                    .padding(12.dp),
                            ) {
                                Column(
                                    horizontalAlignment = Alignment.CenterHorizontally,
                                    verticalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    Icon(
                                        painter = painterResource(R.drawable.ic_lucide_plus),
                                        contentDescription = "添加并排小组件",
                                        tint = Color(0xFF7DD3FC),
                                        modifier = Modifier.size(22.dp),
                                    )
                                    Text(
                                        text = "添加并排 2×2",
                                        color = Color(0xE8FFFFFF),
                                        fontSize = 12.sp,
                                        fontWeight = FontWeight.Medium,
                                    )
                                }
                            }
                        } else {
                            Spacer(modifier = Modifier.weight(1f))
                        }
                    }
                } else {
                    key(entry.appWidgetId, entry.size) {
                        HostedAppWidgetCard(
                            context = context,
                            entry = entry,
                            widgetManager = widgetManager,
                            editMode = editMode,
                            glass = glass,
                            modifier = Modifier.fillMaxWidth(),
                            onRequestEditMode = onRequestEditMode,
                            onDoneEditMode = onDoneEditMode,
                            onCycleSize = { onCycleSize(entry.appWidgetId) },
                            onRemove = { onRemove(entry.appWidgetId) },
                        )
                    }
                }
            }
        }
    }
}

/**
 * Frameless Flagship System Widget Host:
 * Renders modern Material You / ColorOS widgets directly onto the OLED wallpaper with ZERO
 * outer gray box or double-bezel padding. Long-press any widget to cycle size (紧凑/半宽 2×2/标准/宽大) or remove.
 */
@Composable
private fun HostedAppWidgetCard(
    context: Context,
    entry: LauncherWidgetEntry,
    widgetManager: LauncherWidgetManager,
    editMode: Boolean,
    glass: LauncherGlassPalette,
    modifier: Modifier = Modifier,
    onRequestEditMode: () -> Unit,
    onDoneEditMode: () -> Unit,
    onCycleSize: () -> Unit,
    onRemove: () -> Unit,
) {
    val density = LocalDensity.current
    val cornerRadiusDp = 26.dp
    val cornerRadiusPx = with(density) { cornerRadiusDp.toPx() }
    val widgetShape = remember { RoundedCornerShape(cornerRadiusDp) }
    val isHalfWidth = entry.size == LauncherWidgetSize.HalfSquare

    Column(
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = modifier,
    ) {
        if (editMode) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(CircleShape)
                    .background(Color(0xB80E1525))
                    .border(0.6.dp, Color(0x38FFFFFF), CircleShape)
                    .padding(horizontal = if (isHalfWidth) 8.dp else 12.dp, vertical = 5.dp),
            ) {
                if (isHalfWidth) {
                    GlassActionPill(label = "2×2 切换", accent = glass.accent) { onCycleSize() }
                    Spacer(modifier = Modifier.weight(1f))
                    GlassActionPill(label = "移除", accent = Color(0xFFEF4444)) { onRemove() }
                } else {
                    Text(
                        text = "尺寸：${entry.size.label}",
                        color = Color(0xE8FFFFFF),
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier.weight(1f),
                    )
                    GlassActionPill(label = "切换大小", accent = glass.accent) { onCycleSize() }
                    GlassActionPill(label = "移除", accent = Color(0xFFEF4444)) { onRemove() }
                    GlassActionPill(label = "完成") { onDoneEditMode() }
                }
            }
        }
        BoxWithConstraints(
            modifier = Modifier
                .fillMaxWidth()
                .height(entry.size.heightDp.dp)
                .shadow(
                    elevation = 10.dp,
                    shape = widgetShape,
                    ambientColor = Color(0x52000000),
                    spotColor = Color(0x6E000000),
                    clip = false,
                )
                .clip(widgetShape)
                .then(
                    if (editMode) {
                        Modifier.border(1.5.dp, glass.accent.copy(alpha = 0.85f), widgetShape)
                    } else {
                        Modifier
                    },
                ),
        ) {
            val widthDp = maxWidth.value.toInt().coerceAtLeast(120)
            val heightDp = entry.size.heightDp
            AndroidView(
                factory = { ctx ->
                    WidgetLongPressFrameLayout(
                        context = ctx,
                        cornerRadiusPx = cornerRadiusPx,
                        onLongPressWidget = onRequestEditMode,
                    ).apply {
                        val hostView = widgetManager.createHostView(
                            context = ctx,
                            appWidgetId = entry.appWidgetId,
                            widthDp = widthDp,
                            heightDp = heightDp,
                        )
                        if (hostView != null) {
                            lastAppliedWidthDp = widthDp
                            lastAppliedHeightDp = heightDp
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
                update = { container ->
                    container.onLongPressWidget = onRequestEditMode
                    if (container.lastAppliedWidthDp != widthDp || container.lastAppliedHeightDp != heightDp) {
                        val hostView = container.getChildAt(0) as? AppWidgetHostView
                        if (hostView != null) {
                            hostView.setPadding(0, 0, 0, 0)
                            widgetManager.applyWidgetSize(hostView, widthDp, heightDp)
                            container.lastAppliedWidthDp = widthDp
                            container.lastAppliedHeightDp = heightDp
                        }
                    }
                },
                modifier = Modifier.fillMaxSize(),
            )
        }
    }
}
