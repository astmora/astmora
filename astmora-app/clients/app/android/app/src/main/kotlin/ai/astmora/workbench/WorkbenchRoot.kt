package ai.astmora.workbench

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.os.SystemClock
import android.provider.OpenableColumns
import androidx.activity.compose.BackHandler
import androidx.activity.compose.PredictiveBackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.expandVertically
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.content.MediaType
import androidx.compose.foundation.content.consume
import androidx.compose.foundation.content.contentReceiver
import androidx.compose.foundation.content.hasMediaType
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.PagerDefaults
import androidx.compose.foundation.pager.PagerSnapDistance
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Clear
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MenuDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.key
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.painter.Painter
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone
import java.util.UUID
import kotlin.coroutines.cancellation.CancellationException
import kotlin.math.roundToInt

internal enum class WorkbenchSection { Messages, Contacts, Apps, Files, Settings }

private data class MenuOption(val value: String, val label: String)

internal enum class MessageSide { Mine, Theirs, Note }

private class MessageFork {
    var action: (String) -> Unit = {}
}

internal data class ThreadLine(
    val id: String,
    val side: MessageSide,
    val text: String,
    val at: String,
    val startedAt: String = "",
    val steps: List<TraceStep> = emptyList(),
    val source: String = "",
    val compaction: Boolean = false,
    val wakeLabel: String = "",
)

private data class PendingAttachment(
    val id: String,
    val name: String,
    val mime: String,
    val bytes: ByteArray,
)

internal fun faceColor(seed: String): Color = resolveAvatarColor(seed)

internal data class PendingComposerPrefill(
    val agentId: String,
    val text: String,
    val uris: List<Uri> = emptyList(),
    val stamp: Long = System.currentTimeMillis(),
)

private data class RootVoiceCallTarget(
    val agentId: String,
    val sessionId: String,
    val agentName: String,
    val callId: String = "",
    val openingLine: String = "",
)

@Composable
@OptIn(ExperimentalLayoutApi::class)
fun WorkbenchRoot(
    context: Context,
    themeMode: WorkbenchThemeMode,
    onThemeModeChange: (WorkbenchThemeMode) -> Unit,
    notificationRoute: WorkbenchNotificationRoute? = null,
    onNotificationRouteHandled: () -> Unit = {},
    incomingShare: WorkbenchIncomingShare? = null,
    onIncomingShareHandled: () -> Unit = {},
) {
    val colors = LocalWorkbenchColors.current
    val focusManager = LocalFocusManager.current
    val haptics = rememberWorkbenchHaptics()
    val imeVisible = WindowInsets.isImeVisible
    val viewModel: WorkbenchViewModel = viewModel()
    val uiState by viewModel.uiState.collectAsStateWithLifecycle()
    val selectedAgent = uiState.agents.firstOrNull { it.id == uiState.selectedAgentId }
    var retainedChatAgent by remember { mutableStateOf<AgentSummary?>(null) }
    var pendingPrefill by remember { mutableStateOf<PendingComposerPrefill?>(null) }
    var pendingFileOpen by remember { mutableStateOf("") }
    var activeSharePrompt by remember { mutableStateOf<WorkbenchIncomingShare?>(null) }
    var bridgeOfflineNotice by remember { mutableStateOf(false) }
    var commandPaletteOpen by remember { mutableStateOf(false) }
    var unreadNoticeCount by remember { mutableIntStateOf(0) }
    var unreadGroupCount by remember { mutableIntStateOf(0) }
    var openCapabilityCenterOnContacts by remember { mutableStateOf(false) }
    var pendingSettingsSubPage by remember { mutableStateOf<SettingsSubPage?>(null) }
    // 工单 #28：浮层打开请求与「来源核心页」统一由 ViewModel 持有（openOverlay），
    // Back 分层回退使用 returnToOverlaySource()，不再固定掉回消息根。
    val overlayRequest by viewModel.overlayRequest.collectAsStateWithLifecycle()
    var globalApprovals by remember { mutableStateOf<List<SecurityApprovalItem>>(emptyList()) }
    var globalChoices by remember { mutableStateOf<List<ChoiceCardItem>>(emptyList()) }
    var minimizedDecisionKeys by remember { mutableStateOf<Set<String>>(emptySet()) }
    var suppressedDecisionKeys by remember { mutableStateOf<Set<String>>(emptySet()) }
    var forcedDecisionKey by remember { mutableStateOf("") }
    val rootScope = rememberCoroutineScope()

    DisposableEffect(uiState.serverConfigRevision) {
        val unsub = GroupWsBus.subscribe { _, _ ->
            rootScope.launch {
                GroupChatApi.listGroups().onSuccess { meta ->
                    unreadGroupCount = meta.loudUnreadCount()
                }
            }
        }
        onDispose { unsub() }
    }

    suspend fun reloadGlobalDecisions() {
        WorkbenchApi.listPendingApprovals().onSuccess { list ->
            globalApprovals = list
        }
        WorkbenchApi.listChoices(pendingOnly = true).onSuccess { list ->
            globalChoices = list.filter { it.status == "pending" }
        }
    }

    LaunchedEffect(selectedAgent) {
        if (selectedAgent != null) {
            retainedChatAgent = selectedAgent
        }
    }

    LaunchedEffect(incomingShare) {
        if (incomingShare != null) {
            activeSharePrompt = incomingShare
            onIncomingShareHandled()
        }
    }

    LaunchedEffect(uiState.serverConfigRevision) {
        delay(2_800)
        while (true) {
            bridgeOfflineNotice = !AstmoraBridgeService.isConnected() && AstmoraBridgeService.isReconnecting()
            delay(2_500)
        }
    }

    LaunchedEffect(uiState.chatOpen, uiState.section) {
        focusManager.clearFocus()
    }

    LaunchedEffect(uiState.serverConfigRevision) {
        viewModel.reloadAgents()
    }

    var activeGroup by remember { mutableStateOf<GroupItemData?>(null) }
    var retainedGroup by remember { mutableStateOf<GroupItemData?>(null) }
    var groupRefreshTrigger by remember { mutableIntStateOf(0) }
    val rootLifecycleOwner = LocalLifecycleOwner.current

    LaunchedEffect(activeGroup) {
        if (activeGroup != null) {
            retainedGroup = activeGroup
        }
    }

    LaunchedEffect(uiState.serverConfigRevision) {
        activeGroup = null
        groupRefreshTrigger += 1
    }

    LaunchedEffect(rootLifecycleOwner, uiState.serverConfigRevision) {
        rootLifecycleOwner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            val globalWatch = WorkbenchApi.watchGlobalEvents(
                context = context,
                onServiceNotices = { count ->
                    if (count >= 0) unreadNoticeCount = count
                },
                onDecisionSignal = { sig ->
                    val key = "${sig.kind}:${sig.id}"
                    if (!sig.created) {
                        minimizedDecisionKeys = minimizedDecisionKeys - key
                        suppressedDecisionKeys = suppressedDecisionKeys - key
                        if (forcedDecisionKey == key) forcedDecisionKey = ""
                    } else if (sig.shouldPopup) {
                        minimizedDecisionKeys = minimizedDecisionKeys - key
                        suppressedDecisionKeys = suppressedDecisionKeys - key
                    } else {
                        suppressedDecisionKeys = suppressedDecisionKeys + key
                    }
                    rootScope.launch { reloadGlobalDecisions() }
                },
            )
            globalWatch.start()
            val pollJob = launch {
                reloadGlobalDecisions()
                while (true) {
                    delay(10_000)
                    reloadGlobalDecisions()
                }
            }
            try {
                kotlinx.coroutines.awaitCancellation()
            } finally {
                pollJob.cancel()
                globalWatch.cancel()
            }
        }
    }

    LaunchedEffect(globalApprovals, globalChoices) {
        val liveKeys = buildSet {
            globalApprovals.forEach { add("approval:${it.id}") }
            globalChoices.forEach { add("choice:${it.id}") }
        }
        minimizedDecisionKeys = minimizedDecisionKeys.intersect(liveKeys)
        suppressedDecisionKeys = suppressedDecisionKeys.intersect(liveKeys)
        if (forcedDecisionKey.isNotEmpty() && forcedDecisionKey !in liveKeys) {
            forcedDecisionKey = ""
        }
    }

    var rootVoiceCallTarget by remember { mutableStateOf<RootVoiceCallTarget?>(null) }
    var rootGroupVoiceTarget by remember { mutableStateOf<Pair<String, String>?>(null) }
    var pendingRootVoiceTarget by remember { mutableStateOf<RootVoiceCallTarget?>(null) }
    val rootVoiceMicLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        val pending = pendingRootVoiceTarget
        pendingRootVoiceTarget = null
        if (granted && pending != null) {
            rootVoiceCallTarget = pending
        }
    }

    fun launchRootVoiceCall(
        agentId: String,
        sessionId: String,
        agentName: String,
        callId: String = "",
        openingLine: String = "",
    ) {
        val target = RootVoiceCallTarget(
            agentId = agentId.ifBlank { INTELLIGENCE_HUB_AGENT_ID },
            sessionId = sessionId.ifBlank { "main" },
            agentName = agentName.ifBlank { "智能中枢" },
            callId = callId.trim(),
            openingLine = openingLine.trim(),
        )
        val granted = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.RECORD_AUDIO,
        ) == PackageManager.PERMISSION_GRANTED
        if (granted) {
            rootVoiceCallTarget = target
        } else {
            pendingRootVoiceTarget = target
            rootVoiceMicLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    fun openAgent(id: String, session: String = "") {
        haptics.tick()
        activeGroup = null
        viewModel.openAgent(id, session)
    }

    LaunchedEffect(
        notificationRoute,
        uiState.agentsLoading,
        uiState.agents.joinToString(",") { it.id },
    ) {
        val route = notificationRoute ?: return@LaunchedEffect
        if (route.decisionId.isNotBlank() && route.decisionKind.isNotBlank()) {
            val key = "${route.decisionKind}:${route.decisionId}"
            minimizedDecisionKeys = minimizedDecisionKeys - key
            suppressedDecisionKeys = suppressedDecisionKeys - key
            forcedDecisionKey = key
            rootScope.launch { reloadGlobalDecisions() }
        }
        if (route.openGroupVoiceCall && route.groupId.isNotBlank()) {
            viewModel.selectSection(WorkbenchSection.Messages)
            viewModel.closeChat()
            val gname = route.groupName.ifBlank { "群语音通话" }
            rootGroupVoiceTarget = route.groupId to gname
            rootScope.launch {
                val found = GroupChatApi.listGroups().getOrNull()?.groups?.firstOrNull {
                    it.id == route.groupId
                }
                activeGroup = found ?: GroupItemData(
                    id = route.groupId,
                    name = gname,
                )
            }
            onNotificationRouteHandled()
            return@LaunchedEffect
        }
        if (route.groupId.isNotBlank()) {
            viewModel.selectSection(WorkbenchSection.Messages)
            viewModel.closeChat()
            rootScope.launch {
                val found = GroupChatApi.listGroups().getOrNull()?.groups?.firstOrNull {
                    it.id == route.groupId
                }
                activeGroup = found ?: GroupItemData(
                    id = route.groupId,
                    name = "群聊 ${route.groupId.take(8)}",
                )
            }
            onNotificationRouteHandled()
            return@LaunchedEffect
        }
        if (route.openVoiceCall) {
            val resolvedId = route.agentId.ifBlank { INTELLIGENCE_HUB_AGENT_ID }
            val target = uiState.agents.firstOrNull { it.id == resolvedId }
            val session = route.sessionId.ifBlank { "main" }
            if (target != null) {
                openAgent(resolvedId, session.takeIf { target.windows.contains(it) }.orEmpty())
            }
            launchRootVoiceCall(
                agentId = resolvedId,
                sessionId = session,
                agentName = route.callerName.ifBlank { target?.let { displayName(it) } ?: "智能中枢" },
                callId = route.callId,
                openingLine = route.openingLine,
            )
            onNotificationRouteHandled()
            return@LaunchedEffect
        }
        if (route.agentId.isNotBlank()) {
            val target = uiState.agents.firstOrNull { it.id == route.agentId }
            if (target != null) {
                val session = route.sessionId.takeIf { target.windows.contains(it) }.orEmpty()
                openAgent(route.agentId, session)
                onNotificationRouteHandled()
            } else if (!uiState.agentsLoading) {
                onNotificationRouteHandled()
            }
        } else {
            onNotificationRouteHandled()
        }
    }

    var activeMiniApp by remember { mutableStateOf<MiniAppSession?>(null) }
    var retainedMiniApp by remember { mutableStateOf<MiniAppSession?>(null) }

    val chatOverlayOpen = uiState.section == WorkbenchSection.Messages &&
        uiState.chatOpen &&
        (selectedAgent != null || retainedChatAgent != null)
    val groupOverlayOpen = uiState.section == WorkbenchSection.Messages && activeGroup != null
    val miniAppOverlayOpen = activeMiniApp != null
    val anyOverlayOpen = chatOverlayOpen || groupOverlayOpen || miniAppOverlayOpen

    var swipingBack by remember { mutableStateOf(false) }
    var swipeBackProgress by remember { mutableFloatStateOf(0f) }
    val smoothSwipeBack by animateFloatAsState(
        targetValue = if (swipingBack) swipeBackProgress else 0f,
        animationSpec = if (swipingBack) tween(0) else spring(stiffness = Spring.StiffnessMedium),
        label = "swipe-back-progress",
    )

    PredictiveBackHandler(enabled = chatOverlayOpen) { progress ->
        try {
            progress.collect { backEvent ->
                swipingBack = true
                swipeBackProgress = backEvent.progress
            }
            haptics.tick()
            viewModel.closeChat()
        } catch (_: CancellationException) {
            swipingBack = false
            swipeBackProgress = 0f
        }
    }

    BackHandler(enabled = groupOverlayOpen && !chatOverlayOpen) {
        haptics.tick()
        focusManager.clearFocus()
        activeGroup = null
        groupRefreshTrigger += 1
    }

    LaunchedEffect(chatOverlayOpen) {
        if (!chatOverlayOpen) {
            swipingBack = false
            swipeBackProgress = 0f
        }
    }

    BackHandler(enabled = !anyOverlayOpen) {
        if (uiState.section != WorkbenchSection.Messages) {
            haptics.tick()
            viewModel.selectSection(WorkbenchSection.Messages)
            return@BackHandler
        }
        (context as? Activity)?.moveTaskToBack(true)
    }

    val parallaxProgress by animateFloatAsState(
        targetValue = if (anyOverlayOpen) 1f else 0f,
        animationSpec = spring(
            dampingRatio = Spring.DampingRatioNoBouncy,
            stiffness = Spring.StiffnessMediumLow,
        ),
        label = "chat-parallax",
    )
    val effectiveParallax = if (swipingBack) (1f - smoothSwipeBack).coerceIn(0f, 1f) else parallaxProgress
    val runningAgentsCount = remember(uiState.agents) { uiState.agents.count { it.status == "running" } }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background)
            .imePadding(),
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .graphicsLayer {
                    translationX = -size.width * 0.22f * effectiveParallax
                    val s = 1f - 0.02f * effectiveParallax
                    scaleX = s
                    scaleY = s
                    alpha = 1f - 0.25f * effectiveParallax
                },
        ) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f),
            ) {
                AnimatedContent(
                    targetState = uiState.section,
                    transitionSpec = {
                        val forward = targetState.ordinal > initialState.ordinal
                        val slideSpec = spring<androidx.compose.ui.unit.IntOffset>(
                            dampingRatio = Spring.DampingRatioNoBouncy,
                            stiffness = Spring.StiffnessMediumLow,
                        )
                        if (forward) {
                            (slideInHorizontally(slideSpec) { (it * 0.16f).toInt() } + fadeIn(tween(180))) togetherWith
                                (slideOutHorizontally(slideSpec) { -(it * 0.10f).toInt() } + fadeOut(tween(120)))
                        } else {
                            (slideInHorizontally(slideSpec) { -(it * 0.16f).toInt() } + fadeIn(tween(180))) togetherWith
                                (slideOutHorizontally(slideSpec) { (it * 0.10f).toInt() } + fadeOut(tween(120)))
                        }
                    },
                    label = "workbench-section",
                ) { current ->
                    when (current) {
                        WorkbenchSection.Messages -> MessagesScreen(
                            agents = uiState.agents,
                            loading = uiState.agentsLoading,
                            error = uiState.agentsError,
                            selectedAgentId = uiState.selectedAgentId,
                            chatOpen = uiState.chatOpen,
                            reconnecting = bridgeOfflineNotice,
                            serverConfigRevision = uiState.serverConfigRevision,
                            previews = uiState.previews,
                            openNoticesRequest = overlayRequest?.kind == WorkbenchOverlayRequest.OverlayKind.Notices,
                            onClearOpenNoticesRequest = { viewModel.consumeOverlayRequest() },
                            openGlobalBoardRequest = overlayRequest?.kind == WorkbenchOverlayRequest.OverlayKind.GlobalBoard,
                            onClearOpenGlobalBoardRequest = { viewModel.consumeOverlayRequest() },
                            onUnreadNoticeCount = { unreadNoticeCount = it },
                            onUnreadGroupCount = { unreadGroupCount = it },
                            onOpenCommandPalette = { commandPaletteOpen = true },
                            onMergePreviews = viewModel::mergePreviews,
                            onRefresh = viewModel::reloadAgents,
                            onOpenAgent = ::openAgent,
                            groupRefreshTrigger = groupRefreshTrigger,
                            overlayReturnTarget = uiState.returnSection,
                            onOverlayReturnToSource = { viewModel.returnToOverlaySource() },
                            onOpenGroup = { grp ->
                                haptics.tick()
                                focusManager.clearFocus()
                                viewModel.closeChat()
                                activeGroup = grp
                            },
                            onServerConfigChanged = { viewModel.notifyServerConfigChanged(context) },
                        )
                        WorkbenchSection.Contacts -> ContactsScreen(
                            agents = uiState.agents,
                            chatOpen = uiState.chatOpen,
                            openCapabilitiesTrigger = openCapabilityCenterOnContacts,
                            onClearOpenCapabilitiesTrigger = { openCapabilityCenterOnContacts = false },
                            onRefresh = viewModel::reloadAgents,
                            onOpenAgent = ::openAgent,
                        )
                        WorkbenchSection.Apps -> AppsScreen(
                            agents = uiState.agents,
                            serverConfigRevision = uiState.serverConfigRevision,
                            onAskAgent = { agentId, message ->
                                pendingPrefill = PendingComposerPrefill(agentId, message)
                                openAgent(agentId, "")
                            },
                            onOpenRemoteDesktopSettings = {
                                pendingSettingsSubPage = SettingsSubPage.Server
                                viewModel.selectSection(WorkbenchSection.Settings)
                            },
                            onOpenAgent = ::openAgent,
                            onOpenMiniApp = { session ->
                                haptics.tick()
                                focusManager.clearFocus()
                                activeMiniApp = session
                                retainedMiniApp = session
                            },
                        )
                        WorkbenchSection.Files -> FilesScreen(
                            agents = uiState.agents,
                            initialPath = pendingFileOpen,
                            onClearInitialPath = { pendingFileOpen = "" },
                            onAskAgentAboutFile = { agentId, message ->
                                pendingPrefill = PendingComposerPrefill(agentId, message)
                                openAgent(agentId, "")
                            },
                        )
                        WorkbenchSection.Settings -> SettingsScreen(
                            context = context,
                            themeMode = themeMode,
                            onThemeModeChange = onThemeModeChange,
                            serverConfigRevision = uiState.serverConfigRevision,
                            onServerConfigChanged = { viewModel.notifyServerConfigChanged(context) },
                            requestedSubPage = pendingSettingsSubPage,
                            onConsumeRequestedSubPage = { pendingSettingsSubPage = null },
                        )
                    }
                }
            }

            AnimatedVisibility(
                visible = !imeVisible && !anyOverlayOpen,
                enter = expandVertically(tween(170)) + fadeIn(tween(150)),
                exit = shrinkVertically(tween(130)) + fadeOut(tween(100)),
            ) {
                WorkbenchTabBar(
                    selected = uiState.section,
                    unreadNotices = unreadNoticeCount + unreadGroupCount,
                    runningAgents = runningAgentsCount,
                    onSelect = viewModel::selectSection,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        }

        androidx.compose.animation.AnimatedVisibility(
            visible = chatOverlayOpen,
            enter = slideInHorizontally(
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            ) { it },
            exit = slideOutHorizontally(
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            ) { it },
            modifier = Modifier
                .fillMaxSize()
                .graphicsLayer {
                    if (swipingBack) {
                        translationX = size.width * smoothSwipeBack
                    }
                }
                .shadow(16.dp),
        ) {
            val activeAgent = selectedAgent ?: retainedChatAgent
            if (activeAgent != null) {
                CompositionLocalProvider(
                    LocalOpenWorkspaceFile provides { relPath ->
                        pendingFileOpen = relPath
                        viewModel.selectSection(WorkbenchSection.Files)
                    },
                ) {
                    key(activeAgent.id) {
                        ChatScreen(
                            context = context,
                            agent = activeAgent,
                            onBack = {
                                haptics.tick()
                                viewModel.closeChat()
                            },
                            initialSession = uiState.selectedSessionId,
                            serverConfigRevision = uiState.serverConfigRevision,
                            incomingPrefill = pendingPrefill?.takeIf { it.agentId == activeAgent.id },
                            onIncomingPrefillConsumed = { pendingPrefill = null },
                            onAgentUpdate = viewModel::updateAgent,
                            onOpenAgentSession = ::openAgent,
                            onOpenCommandPalette = { commandPaletteOpen = true },
                            onNavigateSection = { section ->
                                viewModel.closeChat()
                                viewModel.selectSection(section)
                            },
                            onOpenCapabilities = {
                                viewModel.closeChat()
                                openCapabilityCenterOnContacts = true
                                viewModel.selectSection(WorkbenchSection.Contacts)
                            },
                        )
                    }
                }
            }
        }

        androidx.compose.animation.AnimatedVisibility(
            visible = groupOverlayOpen,
            enter = slideInHorizontally(
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            ) { it },
            exit = slideOutHorizontally(
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            ) { it },
            modifier = Modifier
                .fillMaxSize()
                .shadow(16.dp),
        ) {
            val showingGroup = activeGroup ?: retainedGroup
            if (showingGroup != null) {
                key(showingGroup.id) {
                    GroupChatOverlayScreen(
                        group = showingGroup,
                        onBack = {
                            haptics.tick()
                            focusManager.clearFocus()
                            activeGroup = null
                            groupRefreshTrigger += 1
                        },
                        onGroupsChanged = {
                            groupRefreshTrigger += 1
                        },
                    )
                }
            }
        }

        androidx.compose.animation.AnimatedVisibility(
            visible = miniAppOverlayOpen,
            enter = slideInHorizontally(
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            ) { it },
            exit = slideOutHorizontally(
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            ) { it },
            modifier = Modifier
                .fillMaxSize()
                .shadow(16.dp),
        ) {
            val showingMiniApp = activeMiniApp ?: retainedMiniApp
            if (showingMiniApp != null) {
                key(showingMiniApp.id) {
                    WorkbenchAppRunnerOverlay(
                        session = showingMiniApp,
                        onClose = {
                            haptics.tick()
                            focusManager.clearFocus()
                            activeMiniApp = null
                        },
                        onAskAgent = { prompt ->
                            activeMiniApp = null
                            val defaultAgent = uiState.agents.firstOrNull { it.id == INTELLIGENCE_HUB_AGENT_ID }?.id
                                ?: uiState.agents.firstOrNull()?.id
                                ?: INTELLIGENCE_HUB_AGENT_ID
                            pendingPrefill = PendingComposerPrefill(defaultAgent, prompt)
                            openAgent(defaultAgent, "")
                        },
                        onRestartManagedApp = { appId ->
                            WorkbenchAppsApi.restartWorkbenchApp(appId)
                        },
                    )
                }
            }
        }

        val allDecisions = remember(globalApprovals, globalChoices) {
            buildGlobalDecisionEntries(globalApprovals, globalChoices)
        }
        val activeDecision = remember(
            allDecisions,
            minimizedDecisionKeys,
            suppressedDecisionKeys,
            forcedDecisionKey,
        ) {
            if (allDecisions.isEmpty()) {
                null
            } else if (forcedDecisionKey.isNotEmpty()) {
                allDecisions.firstOrNull { it.key == forcedDecisionKey }
                    ?: allDecisions.firstOrNull {
                        it.key !in minimizedDecisionKeys && it.key !in suppressedDecisionKeys
                    }
            } else {
                allDecisions.firstOrNull {
                    it.key !in minimizedDecisionKeys && it.key !in suppressedDecisionKeys
                }
            }
        }
        if (allDecisions.isNotEmpty() && activeDecision == null && !imeVisible) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(7.dp),
                modifier = Modifier
                    .align(Alignment.BottomEnd)
                    .navigationBarsPadding()
                    .padding(end = 16.dp, bottom = if (anyOverlayOpen) 78.dp else 72.dp)
                    .shadow(8.dp, RoundedCornerShape(20.dp))
                    .clip(RoundedCornerShape(20.dp))
                    .background(colors.card)
                    .border(1.dp, colors.statusWarning.copy(alpha = 0.65f), RoundedCornerShape(20.dp))
                    .bouncyClickable(pressedScale = 0.95f) {
                        haptics.tick()
                        minimizedDecisionKeys = emptySet()
                        suppressedDecisionKeys = emptySet()
                        forcedDecisionKey = allDecisions.first().key
                    }
                    .padding(horizontal = 14.dp, vertical = 9.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(8.dp)
                        .clip(CircleShape)
                        .background(colors.statusWarning),
                )
                Text(
                    text = "待决策 ${allDecisions.size} 项",
                    color = colors.foreground,
                    fontSize = 12.5.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
        }
        RemoteFloatingOverlay()

        if (activeDecision != null) {
            val activeIdx = allDecisions.indexOfFirst { it.key == activeDecision.key }
            GlobalDecisionDialog(
                entry = activeDecision,
                index = activeIdx,
                total = allDecisions.size,
                agents = uiState.agents,
                onStep = { delta ->
                    if (allDecisions.size > 1 && activeIdx >= 0) {
                        val nextIdx = (activeIdx + delta + allDecisions.size) % allDecisions.size
                        val nextKey = allDecisions[nextIdx].key
                        minimizedDecisionKeys = minimizedDecisionKeys - nextKey
                        suppressedDecisionKeys = suppressedDecisionKeys - nextKey
                        forcedDecisionKey = nextKey
                    }
                },
                onMinimize = {
                    forcedDecisionKey = ""
                    minimizedDecisionKeys = minimizedDecisionKeys + activeDecision.key
                },
                onChanged = {
                    forcedDecisionKey = ""
                    rootScope.launch { reloadGlobalDecisions() }
                },
            )
        }
    }

    val activeRootVoice = rootVoiceCallTarget
    if (activeRootVoice != null) {
        VoiceCallSheet(
            agentId = activeRootVoice.agentId,
            agentName = activeRootVoice.agentName,
            sessionId = activeRootVoice.sessionId,
            callId = activeRootVoice.callId,
            openingLine = activeRootVoice.openingLine,
            onDismiss = { rootVoiceCallTarget = null },
            onTurnCompleted = {
                rootScope.launch { viewModel.reloadAgents() }
            },
        )
    }

    val activeGroupVoice = rootGroupVoiceTarget
    if (activeGroupVoice != null) {
        GroupVoiceCallSheet(
            groupId = activeGroupVoice.first,
            groupName = activeGroupVoice.second,
            onDismiss = { rootGroupVoiceTarget = null },
        )
    }

    if (commandPaletteOpen) {
        CommandPaletteDialog(
            agents = uiState.agents,
            themeMode = themeMode,
            onSelectAgent = { targetId -> openAgent(targetId, "") },
            onOpenDestination = { dest ->
                when (dest) {
                    PaletteDestination.Notices -> {
                        viewModel.closeChat()
                        viewModel.openOverlay(WorkbenchOverlayRequest.OverlayKind.Notices)
                    }
                    PaletteDestination.GlobalBoard -> {
                        viewModel.closeChat()
                        viewModel.openOverlay(WorkbenchOverlayRequest.OverlayKind.GlobalBoard)
                    }
                    PaletteDestination.Plugins -> {
                        viewModel.closeChat()
                        openCapabilityCenterOnContacts = true
                        viewModel.selectSection(WorkbenchSection.Contacts)
                    }
                    PaletteDestination.Contacts -> {
                        viewModel.closeChat()
                        viewModel.selectSection(WorkbenchSection.Contacts)
                    }
                    PaletteDestination.Files -> {
                        viewModel.closeChat()
                        viewModel.selectSection(WorkbenchSection.Files)
                    }
                    PaletteDestination.Settings -> {
                        viewModel.closeChat()
                        viewModel.selectSection(WorkbenchSection.Settings)
                    }
                }
            },
            onSelectTheme = onThemeModeChange,
            onDismiss = { commandPaletteOpen = false },
        )
    }

    activeSharePrompt?.let { share ->
        ShareTargetDialog(
            share = share,
            agents = sortAgents(uiState.agents),
            onDismiss = { activeSharePrompt = null },
            onSelectAgent = { agent ->
                activeSharePrompt = null
                pendingPrefill = PendingComposerPrefill(
                    agentId = agent.id,
                    text = share.text,
                    uris = share.uris,
                    stamp = share.stamp,
                )
                openAgent(agent.id, "")
            },
        )
    }
}

private sealed class GlobalDecisionEntry(
    val key: String,
    val agentId: String,
    val sessionId: String,
    val priority: Int,
    val createdAt: String,
) {
    class Approval(val request: SecurityApprovalItem, priority: Int) : GlobalDecisionEntry(
        key = "approval:${request.id}",
        agentId = request.agentId,
        sessionId = request.sessionId.ifBlank { "main" },
        priority = priority,
        createdAt = request.createdAt,
    )

    class Choice(val card: ChoiceCardItem) : GlobalDecisionEntry(
        key = "choice:${card.id}",
        agentId = card.agentId,
        sessionId = card.sessionId.ifBlank { "main" },
        priority = 2,
        createdAt = card.createdAt,
    )
}

private fun approvalPriorityRank(risk: String): Int = when (risk.lowercase(Locale.ROOT)) {
    "critical" -> 4
    "high" -> 3
    "medium" -> 2
    else -> 1
}

private fun buildGlobalDecisionEntries(
    approvals: List<SecurityApprovalItem>,
    choices: List<ChoiceCardItem>,
): List<GlobalDecisionEntry> {
    val entries = mutableListOf<GlobalDecisionEntry>()
    approvals.forEach { entries.add(GlobalDecisionEntry.Approval(it, approvalPriorityRank(it.risk))) }
    choices.forEach { if (it.status == "pending") entries.add(GlobalDecisionEntry.Choice(it)) }
    entries.sortWith(
        compareByDescending<GlobalDecisionEntry> { it.priority }
            .thenByDescending { it.createdAt },
    )
    return entries
}

@Composable
private fun GlobalDecisionDialog(
    entry: GlobalDecisionEntry,
    index: Int,
    total: Int,
    agents: List<AgentSummary>,
    onStep: (Int) -> Unit,
    onMinimize: () -> Unit,
    onChanged: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val agentObj = remember(agents, entry.agentId) { agents.firstOrNull { it.id == entry.agentId } }
    val agentLabel = when {
        entry is GlobalDecisionEntry.Choice && entry.card.agentName.isNotBlank() -> entry.card.agentName
        entry.agentId == "remote-control" -> "远程控制授权"
        agentObj != null -> displayName(agentObj)
        entry.agentId.isNotBlank() -> entry.agentId
        else -> "智能体"
    }
    val sessionLabel = when {
        entry.agentId == "remote-control" || entry.sessionId.startsWith("cross-group:") -> "跨组远程控制"
        entry.sessionId.isBlank() || entry.sessionId == "main" || entry.sessionId == "user:${entry.agentId}" -> "主会话"
        entry.sessionId == "brain-research" -> "情报调研脑"
        entry.sessionId == "brain-dispatch" -> "交付调度脑"
        entry.sessionId == "brain-action" -> "事务行动脑"
        entry.sessionId == "brain-forge" -> "能力锻造脑"
        entry.sessionId == "brain-ops" -> "运维进化脑"
        entry.sessionId.startsWith("fork:") -> "分支 · ${entry.sessionId.removePrefix("fork:").take(8)}"
        else -> entry.sessionId
    }

    Dialog(
        onDismissRequest = onMinimize,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth(0.94f)
                .clip(RoundedCornerShape(20.dp))
                .background(colors.card)
                .border(1.dp, colors.borderAccent, RoundedCornerShape(20.dp))
                .padding(14.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = if (entry is GlobalDecisionEntry.Approval) "待你审批决策" else "待你选择确认",
                        color = colors.foreground,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "$agentLabel · $sessionLabel",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                if (total > 1 && index >= 0) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                        modifier = Modifier
                            .padding(end = 6.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .background(colors.muted)
                            .padding(horizontal = 6.dp, vertical = 3.dp),
                    ) {
                        Text(
                            text = "<",
                            color = colors.foreground,
                            fontSize = 12.sp,
                            modifier = Modifier
                                .bouncyClickable(pressedScale = 0.9f) { haptics.tick(); onStep(-1) }
                                .padding(horizontal = 4.dp),
                        )
                        Text(
                            text = "${index + 1}/$total",
                            color = colors.mutedForeground,
                            fontSize = 11.sp,
                        )
                        Text(
                            text = ">",
                            color = colors.foreground,
                            fontSize = 12.sp,
                            modifier = Modifier
                                .bouncyClickable(pressedScale = 0.9f) { haptics.tick(); onStep(1) }
                                .padding(horizontal = 4.dp),
                        )
                    }
                }
                Text(
                    text = "稍后处理",
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    modifier = Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted)
                        .bouncyClickable(pressedScale = 0.94f) {
                            haptics.tick()
                            onMinimize()
                        }
                        .padding(horizontal = 9.dp, vertical = 5.dp),
                )
            }
            Spacer(modifier = Modifier.height(10.dp))
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(max = 540.dp)
                    .verticalScroll(rememberScrollState()),
            ) {
                when (entry) {
                    is GlobalDecisionEntry.Approval -> ChatApprovalCardItem(
                        request = entry.request,
                        onChanged = onChanged,
                    )
                    is GlobalDecisionEntry.Choice -> ChatChoiceCardItem(
                        card = entry.card,
                        onChanged = onChanged,
                    )
                }
            }
        }
    }
}

internal object ChatTranscriptCache {
    private val entries = mutableMapOf<String, JournalPage>()

    fun get(agentId: String, session: String): JournalPage? {
        val k = key(agentId, session)
        val cached = synchronized(entries) { entries[k] }
        if (cached != null) return cached
        val persisted = WorkbenchCacheDb.readJournal(agentId, session) ?: return null
        synchronized(entries) { entries[k] = persisted }
        return persisted
    }

    fun put(agentId: String, session: String, page: JournalPage) {
        synchronized(entries) { entries[key(agentId, session)] = page }
        WorkbenchCacheDb.writeJournalAsync(agentId, session, page)
    }

    fun searchMemory(query: String, limit: Int = 20): List<TranscriptSearchHit> {
        val needle = query.trim()
        if (needle.isBlank()) return emptyList()
        val snapshot = synchronized(entries) { entries.entries.map { it.key to it.value } }
        val hits = mutableListOf<TranscriptSearchHit>()
        for ((k, page) in snapshot) {
            val parts = k.split("\u0000", limit = 2)
            if (parts.size != 2) continue
            val hit = searchMessagesForKeyword(parts[0], parts[1], page.messages, needle) ?: continue
            hits += hit
            if (hits.size >= limit) break
        }
        return hits
    }

    fun clear() {
        synchronized(entries) { entries.clear() }
        WorkbenchDraftStore.clear()
        WorkbenchCacheDb.clearAllAsync()
    }

    private fun key(agentId: String, session: String) = agentId + "\u0000" + session
}

internal enum class MessageFilter { All, Active, Running }

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun MessagesScreen(
    agents: List<AgentSummary>,
    loading: Boolean,
    error: String,
    selectedAgentId: String,
    chatOpen: Boolean,
    reconnecting: Boolean = false,
    serverConfigRevision: Int,
    previews: Map<String, RosterPreview>,
    openNoticesRequest: Boolean = false,
    onClearOpenNoticesRequest: () -> Unit = {},
    openGlobalBoardRequest: Boolean = false,
    onClearOpenGlobalBoardRequest: () -> Unit = {},
    onUnreadNoticeCount: (Int) -> Unit = {},
    onUnreadGroupCount: (Int) -> Unit = {},
    onOpenCommandPalette: () -> Unit = {},
    onMergePreviews: (Map<String, RosterPreview>) -> Unit,
    onRefresh: suspend () -> Unit,
    onOpenAgent: (String, String) -> Unit,
    groupRefreshTrigger: Int = 0,
    onOpenGroup: (GroupItemData) -> Unit = {},
    onServerConfigChanged: () -> Unit = {},
    overlayReturnTarget: WorkbenchSection? = null,
    onOverlayReturnToSource: () -> Unit = {},
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    var spaceMenuOpen by remember { mutableStateOf(false) }
    val hostSpaces = remember(serverConfigRevision) { ServerEndpointStore.hostSpaces(context) }
    val activeSpace = remember(hostSpaces) {
        hostSpaces.firstOrNull { it.active } ?: hostSpaces.firstOrNull()
    }
    var quickHostOptions by remember { mutableStateOf<List<QuickSwitchHostOption>>(emptyList()) }
    var quickHostsLoading by remember { mutableStateOf(false) }
    var query by remember { mutableStateOf("") }
    var filter by remember { mutableStateOf(MessageFilter.All) }
    var transcriptHits by remember { mutableStateOf<List<TranscriptSearchHit>>(emptyList()) }
    var refreshing by remember { mutableStateOf(false) }

    LaunchedEffect(serverConfigRevision) {
        if (healActiveMeshTunnelIfStale(context)) {
            onServerConfigChanged()
        }
        quickHostsLoading = true
        quickHostOptions = runCatching {
            loadQuickSwitchHostOptions(context, forceRefreshDiscovery = false)
        }.getOrDefault(emptyList())
        quickHostsLoading = false
    }

    LaunchedEffect(spaceMenuOpen) {
        if (!spaceMenuOpen) return@LaunchedEffect
        quickHostsLoading = true
        quickHostOptions = runCatching {
            loadQuickSwitchHostOptions(context, forceRefreshDiscovery = true)
        }.getOrDefault(quickHostOptions)
        quickHostsLoading = false
    }
    LaunchedEffect(query) {
        val needle = query.trim()
        if (needle.length < 2) {
            transcriptHits = emptyList()
            return@LaunchedEffect
        }
        delay(120)
        val localCombined = withContext(Dispatchers.IO) {
            val combined = LinkedHashMap<String, TranscriptSearchHit>()
            ChatTranscriptCache.searchMemory(needle, limit = 12).forEach { hit ->
                combined["${hit.agentId}\u0000${hit.sessionId}"] = hit
            }
            WorkbenchCacheDb.searchTranscripts(needle, limit = 12).forEach { hit ->
                val k = "${hit.agentId}\u0000${hit.sessionId}"
                if (!combined.containsKey(k)) combined[k] = hit
            }
            combined
        }
        transcriptHits = localCombined.values.take(12)
        // Also merge server-side FTS5 full history search results so older/uncached chats are searchable.
        WorkbenchApi.searchServerHistory(needle, limit = 30).onSuccess { remoteHits ->
            if (remoteHits.isEmpty()) return@onSuccess
            val merged = LinkedHashMap(localCombined)
            remoteHits.forEach { row ->
                val hit = toTranscriptSearchHit(row, needle) ?: return@forEach
                val k = "${hit.agentId}\u0000${hit.sessionId}"
                if (!merged.containsKey(k)) {
                    merged[k] = hit
                }
            }
            transcriptHits = merged.values.take(16)
        }
    }
    var refreshTrigger by remember { mutableIntStateOf(0) }
    var notices by remember { mutableStateOf(ServiceNoticeListData(emptyList(), 0, 0)) }
    var noticesLoading by remember { mutableStateOf(false) }
    var noticesOpen by remember { mutableStateOf(false) }
    var globalBoardOpen by remember { mutableStateOf(false) }

    // 工单 #28 / M1-E1：浮层（服务通知 / 全局看板）分层 Back。
    // 以非消息核心页为来源打开的浮层，Back 回「来源核心页」而非固定掉回消息根；
    // 在消息页原地打开（来源 == Messages）时保持旧行为（浮层自身 onBack 关闭即落回消息根）。
    BackHandler(enabled = overlayReturnTarget != null && (noticesOpen || globalBoardOpen)) {
        haptics.tick()
        noticesOpen = false
        globalBoardOpen = false
        onOverlayReturnToSource()
    }
    var groupsMeta by remember { mutableStateOf(GroupListMetaData()) }
    var createGroupOpen by remember { mutableStateOf(false) }
    var joinGroupOpen by remember { mutableStateOf(false) }

    fun reloadGroups() {
        scope.launch {
            GroupChatApi.listGroups().onSuccess { meta ->
                groupsMeta = meta
                onUnreadGroupCount(meta.loudUnreadCount())
            }
        }
    }

    DisposableEffect(serverConfigRevision) {
        val unsub = GroupWsBus.subscribe { _, _ -> reloadGroups() }
        onDispose { unsub() }
    }

    LaunchedEffect(groupRefreshTrigger) {
        if (groupRefreshTrigger > 0) {
            reloadGroups()
        }
    }

    val quickScanGroupQr = rememberQrScanner(
        prompt = "扫描 Astmora 账号分组、主机配对或群聊二维码",
        onScanned = { scanned ->
            val clean = scanned.trim()
            scope.launch {
                if (parseAstmoraMeshGroupInput(clean) != null) {
                    val localBase = LocalMeshClient.resolveLocalBaseUrl()
                    LocalMeshClient.joinMeshGroup(localBase, clean).fold(
                        onSuccess = { grp ->
                            onServerConfigChanged()
                            refreshTrigger += 1
                            android.widget.Toast.makeText(
                                context,
                                "已扫码加入账号分组「${grp.name}」",
                                android.widget.Toast.LENGTH_SHORT,
                            ).show()
                        },
                        onFailure = { err ->
                            android.widget.Toast.makeText(
                                context,
                                err.message ?: "分组二维码无效或加入失败",
                                android.widget.Toast.LENGTH_SHORT,
                            ).show()
                        },
                    )
                    return@launch
                }
                if (parseAstmoraPairingUri(clean) != null || isAstmoraMeshPairUri(clean)) {
                    redeemHostPairingInput(context = context, rawInput = clean).fold(
                        onSuccess = { (hostName, _) ->
                            onServerConfigChanged()
                            refreshTrigger += 1
                            android.widget.Toast.makeText(
                                context,
                                "已配对并切换到主机：$hostName",
                                android.widget.Toast.LENGTH_SHORT,
                            ).show()
                        },
                        onFailure = { err ->
                            android.widget.Toast.makeText(
                                context,
                                err.message ?: "主机配对二维码无效",
                                android.widget.Toast.LENGTH_SHORT,
                            ).show()
                        },
                    )
                    return@launch
                }
                GroupChatApi.joinByInvite(clean, "").fold(
                    onSuccess = { (gid, enteredNow) ->
                        reloadGroups()
                        android.widget.Toast.makeText(
                            context,
                            if (enteredNow) "扫码加入群聊成功" else "已扫码提交入群申请，待群主批准",
                            android.widget.Toast.LENGTH_SHORT,
                        ).show()
                        if (enteredNow) {
                            onOpenGroup(
                                groupsMeta.groups.find { it.id == gid }
                                    ?: GroupItemData(id = gid, name = "群聊 ${gid.take(8)}"),
                            )
                        }
                    },
                    onFailure = { err ->
                        android.widget.Toast.makeText(
                            context,
                            err.message ?: "二维码无效或加入群聊失败",
                            android.widget.Toast.LENGTH_SHORT,
                        ).show()
                    },
                )
            }
        },
    )

    fun reloadNotices() {
        scope.launch {
            noticesLoading = true
            WorkbenchApi.listServiceNotices(200).onSuccess {
                notices = it
                onUnreadNoticeCount(it.unreadCount)
            }
            noticesLoading = false
        }
    }

    LaunchedEffect(serverConfigRevision, refreshTrigger) {
        reloadNotices()
        reloadGroups()
    }
    LaunchedEffect(openNoticesRequest) {
        if (openNoticesRequest) {
            noticesOpen = true
            reloadNotices()
            onClearOpenNoticesRequest()
        }
    }
    LaunchedEffect(openGlobalBoardRequest) {
        if (openGlobalBoardRequest) {
            globalBoardOpen = true
            onClearOpenGlobalBoardRequest()
        }
    }
    var spinCount by remember { mutableIntStateOf(0) }
    val refreshAngle by animateFloatAsState(
        targetValue = spinCount * 360f,
        animationSpec = tween(durationMillis = 560),
        label = "messages-refresh-spin",
    )

    val sorted = remember(agents, previews) { sortConversations(agents, previews) }
    val resolvedPreviews = remember(sorted, previews) {
        sorted.associate { agent ->
            val sessionId = mainSession(agent)
            val polled = previews[agent.id]
            val cached = ChatTranscriptCache.get(agent.id, sessionId)?.messages
            val cachedPreview = cached?.let { messages ->
                val text = previewOf(messages)
                if (text.isBlank()) null else RosterPreview(text, previewAt(messages))
            }
            agent.id to when {
                polled != null && cachedPreview != null ->
                    if (polled.at >= cachedPreview.at) polled else cachedPreview
                polled != null -> polled
                else -> cachedPreview
            }
        }
    }
    fun resolvedPreview(agent: AgentSummary): RosterPreview? = resolvedPreviews[agent.id]

    val runningCount = remember(sorted) { sorted.count { it.status == "running" } }
    val activeCount = remember(sorted, resolvedPreviews) {
        sorted.count { agent ->
            agent.status == "running" || !resolvedPreviews[agent.id]?.text.isNullOrBlank()
        }
    }
    val visible = remember(sorted, resolvedPreviews, query, filter) {
        filterVisibleAgents(sorted, resolvedPreviews, query, filter)
    }
    val (pinnedHub, remainingVisible) = remember(visible) {
        splitPinnedHubAgent(visible)
    }

    LaunchedEffect(
        lifecycleOwner,
        serverConfigRevision,
        refreshTrigger,
        agents.joinToString(",") { it.id },
    ) {
        val roster = agents
        if (roster.isEmpty()) return@LaunchedEffect
        lifecycleOwner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                val next = mutableMapOf<String, RosterPreview>()
                coroutineScope {
                    roster.chunked(4).forEach { group ->
                        group.map { agent ->
                            async {
                                val session = mainSession(agent)
                                WorkbenchApi.journal(agent.id, session, limit = 8).fold(
                                    onSuccess = { page ->
                                        val text = previewOf(page.messages)
                                        val at = previewAt(page.messages)
                                        if (text.isNotBlank()) {
                                            synchronized(next) {
                                                next[agent.id] = RosterPreview(text, at)
                                            }
                                        }
                                    },
                                    onFailure = { },
                                )
                            }
                        }.awaitAll()
                    }
                }
                if (next.isNotEmpty()) {
                    onMergePreviews(next)
                }
                delay(20_000)
            }
        }
    }

    fun triggerRefresh() {
        if (refreshing) return
        haptics.tick()
        spinCount += 1
        refreshing = true
        scope.launch {
            try {
                onRefresh()
                refreshTrigger += 1
            } finally {
                refreshing = false
            }
        }
    }

    var quickMenuOpen by remember { mutableStateOf(false) }

    Box(modifier = Modifier.fillMaxSize()) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background),
    ) {
        PhoneBar(
            largeTitle = true,
            title = "消息",
            subtitle = when {
                runningCount > 0 -> "$runningCount 位正在工作 · 共 ${agents.size} 位成员"
                agents.isNotEmpty() -> "共 ${agents.size} 位智能体待命"
                activeSpace != null -> activeSpace.name
                else -> ""
            },
            actions = {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (hostSpaces.isNotEmpty() || quickHostOptions.isNotEmpty()) {
                        val activeQuickOption = quickHostOptions.firstOrNull { it.active }
                        val activeHostLabel = activeQuickOption?.deviceName?.ifBlank { null }
                            ?: activeSpace?.name?.let { sanitizeHostDisplayName(it) }?.ifBlank { null }
                            ?: "主机"
                        val menuOptions = quickHostOptions.ifEmpty {
                            activeSpace?.let { space ->
                                val cleanName = sanitizeHostDisplayName(space.name).ifBlank { "主机" }
                                listOf(
                                    QuickSwitchHostOption(
                                        key = "space:${space.key}",
                                        deviceName = cleanName,
                                        badge = if (quickHostsLoading) "检测中" else "当前",
                                        active = true,
                                        online = true,
                                        targetSpace = space,
                                    ),
                                )
                            }.orEmpty()
                        }
                        Box {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                modifier = Modifier
                                    .height(34.dp)
                                    .clip(RoundedCornerShape(999.dp))
                                    .background(colors.brand.copy(alpha = 0.11f))
                                    .border(0.75.dp, colors.brand.copy(alpha = 0.22f), RoundedCornerShape(999.dp))
                                    .bouncyClickable(pressedScale = 0.94f) {
                                        haptics.tick()
                                        spaceMenuOpen = true
                                    }
                                    .padding(start = 10.dp, end = 8.dp),
                            ) {
                                Box(
                                    modifier = Modifier
                                        .size(6.5.dp)
                                        .clip(CircleShape)
                                        .background(
                                            if (activeQuickOption?.online != false) colors.statusOnline
                                            else colors.mutedForeground,
                                        ),
                                )
                                Text(
                                    text = activeHostLabel,
                                    color = colors.foreground,
                                    fontSize = 12.5.sp,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.widthIn(max = 104.dp),
                                )
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_chevron_down),
                                    contentDescription = "切换或扫码添加主机",
                                    tint = colors.mutedForeground,
                                    modifier = Modifier.size(13.dp),
                                )
                            }
                            WorkbenchPopoverMenu(
                                expanded = spaceMenuOpen,
                                onDismiss = { spaceMenuOpen = false },
                            ) {
                                menuOptions.forEach { option ->
                                    ThemedMenuItem(
                                        label = option.deviceName,
                                        subtitle = if (option.active) "当前 · ${option.badge}" else option.badge,
                                        statusDotColor = if (option.online) colors.statusOnline else colors.mutedForeground,
                                        selected = option.active,
                                        brand = option.active,
                                    ) {
                                        spaceMenuOpen = false
                                        if (!option.active) {
                                            scope.launch {
                                                switchQuickHostOption(context, option).fold(
                                                    onSuccess = { msg ->
                                                        onServerConfigChanged()
                                                        android.widget.Toast.makeText(
                                                            context,
                                                            msg,
                                                            android.widget.Toast.LENGTH_SHORT,
                                                        ).show()
                                                    },
                                                    onFailure = { err ->
                                                        android.widget.Toast.makeText(
                                                            context,
                                                            err.message ?: "切换主机失败",
                                                            android.widget.Toast.LENGTH_LONG,
                                                        ).show()
                                                    },
                                                )
                                            }
                                        }
                                    }
                                }
                                if (quickHostsLoading && menuOptions.size <= 1) {
                                    Text(
                                        text = "正在检测在线设备…",
                                        color = colors.mutedForeground,
                                        fontSize = 11.sp,
                                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 6.dp),
                                    )
                                }
                                Box(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .padding(vertical = 4.dp)
                                        .height(0.6.dp)
                                        .background(colors.border.copy(alpha = 0.6f)),
                                )
                                ThemedMenuItem(
                                    label = "扫码添加主机",
                                    selected = false,
                                    brand = false,
                                ) {
                                    spaceMenuOpen = false
                                    quickScanGroupQr()
                                }
                            }
                        }
                    }
                    Box {
                        WorkbenchBarIconButton(
                            iconRes = R.drawable.ic_lucide_layout_grid,
                            contentDescription = "快捷工具与看板",
                            active = refreshing,
                            size = 36.dp,
                            iconSize = 17.dp,
                            onClick = {
                                haptics.tick()
                                quickMenuOpen = true
                            },
                        )
                        WorkbenchPopoverMenu(
                            expanded = quickMenuOpen,
                            onDismiss = { quickMenuOpen = false },
                        ) {
                            ThemedMenuItem(
                                label = "全局命令面板",
                                selected = false,
                                brand = false,
                            ) {
                                quickMenuOpen = false
                                haptics.tick()
                                onOpenCommandPalette()
                            }
                            ThemedMenuItem(
                                label = "全局多窗看板",
                                selected = false,
                                brand = false,
                            ) {
                                quickMenuOpen = false
                                haptics.tick()
                                globalBoardOpen = true
                            }
                            ThemedMenuItem(
                                label = "新建端到端群聊",
                                selected = false,
                                brand = false,
                            ) {
                                quickMenuOpen = false
                                haptics.tick()
                                createGroupOpen = true
                            }
                            ThemedMenuItem(
                                label = "扫码加群 / 绑定主机",
                                selected = false,
                                brand = false,
                            ) {
                                quickMenuOpen = false
                                haptics.tick()
                                quickScanGroupQr()
                            }
                            ThemedMenuItem(
                                label = if (refreshing) "正在刷新…" else "刷新消息列表",
                                selected = false,
                                brand = false,
                            ) {
                                quickMenuOpen = false
                                triggerRefresh()
                            }
                        }
                    }
                }
            },
        )
        if (globalBoardOpen) {
            GlobalBoardDialog(
                onOpenWindow = { targetAgentId, targetSessionId ->
                    globalBoardOpen = false
                    onOpenAgent(targetAgentId, targetSessionId)
                },
                onDismiss = { globalBoardOpen = false },
            )
            // 工单 #28：全局看板浮层 Back 同样走分层回退（来源非消息页时回来源核心页）。
            if (overlayReturnTarget != null) {
                BackHandler(enabled = true) {
                    haptics.tick()
                    globalBoardOpen = false
                    onOverlayReturnToSource()
                }
            }
        }
        AnimatedVisibility(
            visible = reconnecting || (error.isNotBlank() && agents.isNotEmpty()),
            enter = expandVertically(tween(180)) + fadeIn(tween(160)),
            exit = shrinkVertically(tween(160)) + fadeOut(tween(120)),
        ) {
            BridgeConnectionBanner(
                text = if (reconnecting) {
                    "实时通道重连中，消息同步可能短暂延迟…"
                } else {
                    error
                },
                warning = reconnecting,
            )
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 6.dp),
        ) {
            SearchField(
                value = query,
                onValueChange = { query = it },
                placeholder = "搜索会话、姓名、角色或聊天记录",
                enabled = !chatOpen,
                bordered = true,
                modifier = Modifier.fillMaxWidth(),
            )
        }
        if (agents.isNotEmpty()) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState())
                    .padding(horizontal = 14.dp, vertical = 6.dp),
            ) {
                AnimatedFilterChip(
                    label = "全部",
                    count = agents.size,
                    selected = filter == MessageFilter.All,
                ) { filter = MessageFilter.All }
                AnimatedFilterChip(
                    label = "活跃会话",
                    count = activeCount,
                    selected = filter == MessageFilter.Active,
                ) { filter = MessageFilter.Active }
                AnimatedFilterChip(
                    label = "运行中",
                    count = runningCount,
                    selected = filter == MessageFilter.Running,
                    highlightDot = if (runningCount > 0) colors.statusRunning else null,
                ) { filter = MessageFilter.Running }
            }
        }
        PullToRefreshBox(
            isRefreshing = refreshing,
            onRefresh = ::triggerRefresh,
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
        ) {
            val showTopExtras = query.isBlank() && filter == MessageFilter.All
            val filteredGroupsMeta = remember(groupsMeta, query) {
                val q = query.trim().lowercase()
                if (q.isEmpty()) {
                    groupsMeta
                } else {
                    groupsMeta.copy(
                        groups = groupsMeta.groups.filter { g ->
                            g.name.lowercase().contains(q) ||
                                g.description.lowercase().contains(q) ||
                                g.id.lowercase().contains(q)
                        },
                    )
                }
            }
            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(start = 14.dp, top = 4.dp, end = 14.dp, bottom = 24.dp),
                verticalArrangement = Arrangement.Top,
            ) {
                if (pinnedHub != null || showTopExtras) {
                    item(key = "pinned-top-group") {
                        WorkbenchGroupedSurface(
                            modifier = Modifier.padding(bottom = 14.dp),
                        ) {
                            if (pinnedHub != null) {
                                val preview = resolvedPreview(pinnedHub)
                                val draftEntry = WorkbenchDraftStore.previewDraftForAgent(pinnedHub, mainSession(pinnedHub))
                                AgentListRow(
                                    agent = pinnedHub,
                                    preview = preview?.text.orEmpty(),
                                    draftPreview = draftEntry?.second.orEmpty(),
                                    at = preview?.at.orEmpty(),
                                    selected = pinnedHub.id == selectedAgentId,
                                    pinned = true,
                                    embedded = true,
                                    onClick = { onOpenAgent(pinnedHub.id, "") },
                                )
                            }
                            if (pinnedHub != null && showTopExtras) {
                                WorkbenchInsetDivider(startIndent = 72.dp)
                            }
                            if (showTopExtras) {
                                ServiceNoticesPinnedRow(
                                    notices = notices,
                                    embedded = true,
                                    onClick = {
                                        haptics.tick()
                                        noticesOpen = true
                                        reloadNotices()
                                    },
                                )
                            }
                        }
                    }
                }
                if (showTopExtras || (query.isNotBlank() && filteredGroupsMeta.groups.isNotEmpty())) {
                    item(key = "e2ee-group-chats") {
                        Box(modifier = Modifier.padding(bottom = 14.dp)) {
                            GroupChatRosterSection(
                                meta = filteredGroupsMeta,
                                onOpenGroup = { grp ->
                                    haptics.tick()
                                    onOpenGroup(grp)
                                },
                                onScanClick = {
                                    haptics.tick()
                                    quickScanGroupQr()
                                },
                                onCreateClick = { createGroupOpen = true },
                                onJoinClick = { joinGroupOpen = true },
                            )
                        }
                    }
                }
                if (loading && agents.isEmpty()) {
                    item(key = "roster-skeleton") { ShimmerSkeletonRows(count = 6, chatMode = false) }
                }
                if (error.isNotBlank() && agents.isEmpty()) {
                    item(key = "roster-error") {
                        RosterEmptyCard(
                            title = "列表暂时无法读取",
                            subtitle = error,
                            destructive = true,
                            actionLabel = "重新连接",
                            onAction = ::triggerRefresh,
                        )
                    }
                }
                if (!loading && error.isBlank() && agents.isEmpty()) {
                    item(key = "roster-empty") {
                        RosterEmptyCard(
                            title = "还没有智能体",
                            subtitle = "检查服务器连接后可点击右上角刷新同步成员列表。",
                        )
                    }
                }
                if (!loading && agents.isNotEmpty() && visible.isEmpty() && transcriptHits.isEmpty()) {
                    item(key = "roster-no-match") {
                        RosterEmptyCard(
                            title = if (filter == MessageFilter.Running) "当前没有正在运行的智能体" else "没有匹配的会话",
                            subtitle = if (query.isNotBlank()) "换个关键词试试，或清除搜索条件。" else "切换到「全部」查看所有智能体。",
                        )
                    }
                }
                if (remainingVisible.isNotEmpty()) {
                    if (showTopExtras || filter != MessageFilter.All) {
                        item(key = "agents-section-header") {
                            WorkbenchSectionHeader(
                                title = when (filter) {
                                    MessageFilter.Running -> "运行中的智能体"
                                    MessageFilter.Active -> "活跃会话"
                                    MessageFilter.All -> "智能体会话"
                                },
                                count = remainingVisible.size,
                                modifier = Modifier.padding(bottom = 6.dp),
                            )
                        }
                    }
                    itemsIndexed(remainingVisible, key = { _, item -> item.id }) { idx, agent ->
                        val isFirst = idx == 0
                        val isLast = idx == remainingVisible.lastIndex
                        val rowShape = when {
                            isFirst && isLast -> RoundedCornerShape(16.dp)
                            isFirst -> RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp)
                            isLast -> RoundedCornerShape(bottomStart = 16.dp, bottomEnd = 16.dp)
                            else -> RectangleShape
                        }
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .animateItem(
                                    fadeInSpec = tween(durationMillis = 180),
                                    fadeOutSpec = tween(durationMillis = 140),
                                    placementSpec = spring(
                                        dampingRatio = Spring.DampingRatioNoBouncy,
                                        stiffness = Spring.StiffnessMediumLow,
                                    ),
                                )
                                .clip(rowShape)
                                .background(colors.card),
                        ) {
                            val preview = resolvedPreview(agent)
                            val draftEntry = WorkbenchDraftStore.previewDraftForAgent(agent, mainSession(agent))
                            AgentListRow(
                                agent = agent,
                                preview = preview?.text.orEmpty(),
                                draftPreview = draftEntry?.second.orEmpty(),
                                at = preview?.at.orEmpty(),
                                selected = agent.id == selectedAgentId,
                                embedded = true,
                                onClick = { onOpenAgent(agent.id, "") },
                            )
                            if (!isLast) {
                                WorkbenchInsetDivider(startIndent = 72.dp)
                            }
                        }
                    }
                }
                if (transcriptHits.isNotEmpty()) {
                    item(key = "transcript-hits-header") {
                        WorkbenchSectionHeader(
                            title = "聊天记录命中",
                            count = transcriptHits.size,
                            modifier = Modifier.padding(top = 14.dp, bottom = 6.dp),
                        )
                    }
                    items(transcriptHits, key = { hit -> "hit-${hit.agentId}-${hit.sessionId}" }) { hit ->
                        val agent = agents.firstOrNull { it.id == hit.agentId }
                        val agentLabel = agent?.let(::displayName) ?: hit.agentId
                        val sessionTitle = agent?.let {
                            sessionLabel(hit.agentId, hit.sessionId, it.windowTitles)
                        }.orEmpty().ifBlank {
                            if (hit.sessionId == "main" || hit.sessionId.startsWith("user:")) "主会话" else hit.sessionId
                        }
                        Box(modifier = Modifier.padding(bottom = 6.dp)) {
                            TranscriptHitRow(
                                agentName = agentLabel,
                                agentSeed = hit.agentId,
                                sessionTitle = sessionTitle,
                                snippet = hit.snippet,
                                at = hit.at,
                                onClick = { onOpenAgent(hit.agentId, hit.sessionId) },
                            )
                        }
                    }
                }
            }
        }
    }
    AnimatedVisibility(
        visible = noticesOpen,
        enter = slideInHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { it } + fadeIn(tween(170)),
        exit = slideOutHorizontally(spring(stiffness = Spring.StiffnessMediumLow)) { it } + fadeOut(tween(130)),
        modifier = Modifier.fillMaxSize(),
    ) {
        ServiceNoticesOverlayScreen(
            notices = notices,
            loading = noticesLoading,
            onBack = {
                noticesOpen = false
                // 工单 #28：通知浮层若以非消息核心页为来源打开，Back 回来源核心页。
                if (overlayReturnTarget != null) onOverlayReturnToSource()
            },
            onRefresh = ::reloadNotices,
            onMarkAllRead = {
                scope.launch {
                    WorkbenchApi.markServiceNoticesRead(all = true).onSuccess { reloadNotices() }
                }
            },
            onClearRead = {
                scope.launch {
                    WorkbenchApi.clearServiceNotices(onlyRead = true).onSuccess { reloadNotices() }
                }
            },
            onClearAll = {
                scope.launch {
                    WorkbenchApi.clearServiceNotices(onlyRead = false).onSuccess { reloadNotices() }
                }
            },
            onDelete = { noticeId ->
                scope.launch {
                    WorkbenchApi.deleteServiceNotice(noticeId).onSuccess { reloadNotices() }
                }
            },
            onOpenAgent = { targetAgent, targetSession ->
                noticesOpen = false
                onOpenAgent(targetAgent, targetSession)
            },
        )
    }
    if (createGroupOpen) {
        CreateGroupDialogAndroid(
            onDismiss = { createGroupOpen = false },
            onCreated = { created ->
                createGroupOpen = false
                reloadGroups()
                onOpenGroup(created)
            },
        )
    }
    if (joinGroupOpen) {
        JoinGroupDialogAndroid(
            onDismiss = { joinGroupOpen = false },
            onJoined = { gid, enteredNow ->
                joinGroupOpen = false
                reloadGroups()
                if (enteredNow) {
                    onOpenGroup(
                        groupsMeta.groups.find { it.id == gid }
                            ?: GroupItemData(id = gid, name = "群聊 ${gid.take(8)}"),
                    )
                }
            },
        )
    }
    }
}

@Composable
private fun BridgeConnectionBanner(
    text: String,
    warning: Boolean,
) {
    val colors = LocalWorkbenchColors.current
    val tint = if (warning) colors.statusRunning else colors.destructive
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 14.dp, vertical = 2.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(tint.copy(alpha = 0.12f))
            .border(1.dp, tint.copy(alpha = 0.30f), RoundedCornerShape(10.dp))
            .padding(horizontal = 10.dp, vertical = 7.dp),
    ) {
        Box(
            modifier = Modifier
                .size(7.dp)
                .clip(CircleShape)
                .background(tint),
        )
        Text(
            text = text,
            color = tint,
            fontSize = 12.sp,
            lineHeight = 16.sp,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
    }
}

@Composable
private fun TranscriptHitRow(
    agentName: String,
    agentSeed: String,
    sessionTitle: String,
    snippet: String,
    at: String,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(colors.card.copy(alpha = 0.72f))
            .border(1.dp, colors.border.copy(alpha = 0.65f), RoundedCornerShape(12.dp))
            .bouncyClickable(pressedScale = 0.98f, onClick = onClick)
            .padding(horizontal = 12.dp, vertical = 10.dp),
    ) {
        Face(name = agentName, seed = agentSeed, size = 34.dp, fontSize = 13.sp)
        Column(
            modifier = Modifier
                .weight(1f)
                .padding(start = 10.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(
                    text = agentName,
                    color = colors.foreground,
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
                Text(
                    text = sessionTitle,
                    color = colors.mutedForeground,
                    fontSize = 11.sp,
                    modifier = Modifier
                        .clip(RoundedCornerShape(6.dp))
                        .background(colors.muted)
                        .padding(horizontal = 5.dp, vertical = 1.dp),
                )
                Spacer(modifier = Modifier.weight(1f))
                if (at.isNotBlank()) {
                    Text(
                        text = shortUpdatedAt(at),
                        color = colors.extraMuted,
                        fontSize = 11.sp,
                    )
                }
            }
            Text(
                text = snippet,
                color = colors.mutedForeground,
                fontSize = 12.5.sp,
                lineHeight = 17.sp,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(top = 3.dp),
            )
        }
    }
}

@Composable
private fun RosterEmptyCard(
    title: String,
    subtitle: String,
    destructive: Boolean = false,
    actionLabel: String = "",
    onAction: (() -> Unit)? = null,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 28.dp, horizontal = 20.dp)
            .clip(RoundedCornerShape(14.dp))
            .background(colors.card)
            .border(1.dp, colors.border, RoundedCornerShape(14.dp))
            .padding(horizontal = 20.dp, vertical = 24.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(44.dp)
                .clip(RoundedCornerShape(12.dp))
                .background(colors.muted),
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_lucide_message_square),
                contentDescription = null,
                tint = if (destructive) colors.destructive else colors.mutedForeground,
                modifier = Modifier.size(20.dp),
            )
        }
        Text(
            text = title,
            color = if (destructive) colors.destructive else colors.foreground,
            fontSize = 14.5.sp,
            fontWeight = FontWeight.Medium,
            textAlign = TextAlign.Center,
        )
        Text(
            text = subtitle,
            color = colors.mutedForeground,
            fontSize = 12.5.sp,
            textAlign = TextAlign.Center,
            lineHeight = 18.sp,
        )
        if (actionLabel.isNotBlank() && onAction != null) {
            Spacer(modifier = Modifier.height(4.dp))
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier
                    .clip(RoundedCornerShape(9.dp))
                    .background(colors.brand)
                    .bouncyClickable(pressedScale = 0.94f) {
                        haptics.tick()
                        onAction()
                    }
                    .padding(horizontal = 14.dp, vertical = 8.dp),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_refresh_cw),
                    contentDescription = null,
                    tint = colors.onBrand,
                    modifier = Modifier.size(13.dp),
                )
                Text(
                    text = actionLabel,
                    color = colors.onBrand,
                    fontSize = 12.5.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
        }
    }
}

@Composable
private fun AgentListRow(
    agent: AgentSummary,
    preview: String,
    draftPreview: String = "",
    at: String,
    selected: Boolean,
    pinned: Boolean = false,
    embedded: Boolean = false,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val typo = LocalWorkbenchTypography.current
    val title = displayName(agent)
    val running = agent.status == "running"
    val rowBackground by animateColorAsState(
        targetValue = when {
            selected -> colors.sidebarSelected
            running -> colors.statusRunning.copy(alpha = 0.05f)
            pinned && !embedded -> colors.brand.copy(alpha = 0.06f)
            embedded -> Color.Transparent
            else -> colors.card
        },
        animationSpec = tween(durationMillis = 160),
        label = "agent-row-bg",
    )
    val cleanedPreview = cleanPreview(preview)
    val hasPreview = preview.isNotBlank() && cleanedPreview != "暂无消息"
    val activeWinCount = visibleActiveSessionCount(agent)
    val isHubOrCoordinator = agent.id == INTELLIGENCE_HUB_AGENT_ID || agent.coordinatorEnabled
    val containerModifier = if (embedded) {
        Modifier
            .fillMaxWidth()
            .background(rowBackground)
            .bouncyClickable(pressedScale = 0.99f, onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 13.dp)
    } else {
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(16.dp))
            .background(rowBackground)
            .border(0.75.dp, colors.border.copy(alpha = 0.65f), RoundedCornerShape(16.dp))
            .bouncyClickable(pressedScale = 0.985f, onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 13.dp)
    }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = containerModifier,
    ) {
        Box {
            Face(name = title, seed = agent.id, size = 46.dp, fontSize = 16.sp)
            PulsingStatusDot(
                status = agent.status,
                borderSurface = colors.card,
                size = 11.5.dp,
                modifier = Modifier.align(Alignment.BottomEnd),
            )
        }
        Column(
            modifier = Modifier
                .weight(1f)
                .padding(start = 12.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.weight(1f),
                ) {
                    Text(
                        text = title,
                        color = colors.foreground,
                        style = typo.itemTitle,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    if (isHubOrCoordinator) {
                        Text(
                            text = "主控",
                            color = colors.brandBright,
                            style = typo.badge,
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(colors.brand.copy(alpha = 0.13f))
                                .padding(horizontal = 6.dp, vertical = 1.5.dp),
                        )
                    }
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    if (activeWinCount > 1 && !running) {
                        Text(
                            text = "${activeWinCount}会话",
                            color = colors.extraMuted,
                            fontSize = 11.sp,
                        )
                    }
                    if (running) {
                        Text(
                            text = "执行中",
                            color = colors.statusRunning,
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    } else if (at.isNotBlank()) {
                        Text(
                            text = shortUpdatedAt(at),
                            color = colors.extraMuted,
                            fontSize = 11.5.sp,
                            lineHeight = 15.sp,
                        )
                    }
                }
            }
            if (running) {
                val runningSummary = if (hasPreview) {
                    cleanedPreview
                } else {
                    agentSubtitle(agent).ifBlank { "正在处理当前请求" }
                }
                Text(
                    text = buildAnnotatedString {
                        withStyle(SpanStyle(color = colors.statusRunning, fontWeight = FontWeight.Medium)) {
                            append("正在执行 · ")
                        }
                        append(runningSummary)
                    },
                    color = colors.mutedForeground,
                    fontSize = 13.5.sp,
                    lineHeight = 19.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 3.dp),
                )
            } else if (draftPreview.isNotBlank()) {
                val cleanDraft = draftPreview.replace(Regex("\\s+"), " ").trim()
                Text(
                    text = buildAnnotatedString {
                        withStyle(SpanStyle(color = colors.destructive, fontWeight = FontWeight.Medium)) {
                            append("[草稿] ")
                        }
                        append(cleanDraft)
                    },
                    color = colors.mutedForeground,
                    fontSize = 13.5.sp,
                    lineHeight = 19.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 3.dp),
                )
            } else {
                Text(
                    text = if (hasPreview) {
                        cleanedPreview
                    } else {
                        agentSubtitle(agent).ifBlank { "点击发起新对话" }
                    },
                    color = if (hasPreview) colors.mutedForeground else colors.extraMuted,
                    fontSize = 13.5.sp,
                    lineHeight = 19.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 3.dp),
                )
            }
        }
    }
}

private data class LocalSessionTurn(
    val pending: String = "",
    val sending: Boolean = false,
    val liveSteps: List<TraceStep> = emptyList(),
    val error: String = "",
)

@Composable
@OptIn(ExperimentalLayoutApi::class)
private fun ChatScreen(
    context: Context,
    agent: AgentSummary,
    onBack: () -> Unit,
    initialSession: String,
    serverConfigRevision: Int,
    incomingPrefill: PendingComposerPrefill? = null,
    onIncomingPrefillConsumed: () -> Unit = {},
    onAgentUpdate: (AgentSummary) -> Unit,
    onOpenAgentSession: (String, String) -> Unit = { _, _ -> },
    onOpenCommandPalette: () -> Unit = {},
    onNavigateSection: (WorkbenchSection) -> Unit = {},
    onOpenCapabilities: () -> Unit = {},
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val scope = rememberCoroutineScope()
    var session by remember(agent.id, initialSession) {
        mutableStateOf(initialSession.ifBlank { mainSession(agent) })
    }
    val currentAgentId = rememberUpdatedState(agent.id)
    val currentSession = rememberUpdatedState(session)
    fun isViewing(targetAgentId: String, targetSession: String): Boolean =
        currentAgentId.value == targetAgentId &&
            normalizeSessionId(targetAgentId, currentSession.value) ==
            normalizeSessionId(targetAgentId, targetSession)

    var quotedReply by remember(agent.id, session) { mutableStateOf("") }
    var starterFill by remember(agent.id, session) { mutableStateOf<Pair<Long, String>?>(null) }
    val cachedJournal = ChatTranscriptCache.get(agent.id, session)
    var journal by remember(agent.id, session) { mutableStateOf(cachedJournal?.messages ?: emptyList()) }
    var hasMore by remember(agent.id, session) { mutableStateOf(cachedJournal?.hasMore == true) }
    var loadingEarlier by remember(agent.id, session) { mutableStateOf(false) }
    val currentJournal = rememberUpdatedState(journal)
    val currentHasMore = rememberUpdatedState(hasMore)
    val localTurns = remember(agent.id) { mutableStateMapOf<String, LocalSessionTurn>() }
    val activeSessionKey = normalizeSessionId(agent.id, session)
    fun updateSessionTurn(targetSession: String, transform: (LocalSessionTurn) -> LocalSessionTurn) {
        val k = normalizeSessionId(agent.id, targetSession)
        val next = transform(localTurns[k] ?: LocalSessionTurn())
        if (next.pending.isEmpty() && !next.sending && next.liveSteps.isEmpty() && next.error.isEmpty()) {
            localTurns.remove(k)
        } else {
            localTurns[k] = next
        }
    }
    val currentTurn = localTurns[activeSessionKey] ?: LocalSessionTurn()
    val pending = currentTurn.pending
    var lastFailedMessage by remember(agent.id, session) { mutableStateOf("") }
    var activeRunStartedAtMs by remember(agent.id, session) { mutableLongStateOf(0L) }
    var actionSheetLine by remember(agent.id, session) { mutableStateOf<ThreadLine?>(null) }
    val liveSteps = currentTurn.liveSteps
    var completedSteps by remember(agent.id, session) {
        mutableStateOf<List<TraceStep>>(emptyList())
    }
    var models by remember(agent.id) { mutableStateOf<List<String>>(emptyList()) }
    var loading by remember(agent.id, session) { mutableStateOf(cachedJournal == null) }
    val sending = currentTurn.sending
    val currentSending = rememberUpdatedState(sending)
    var remoteRun by remember(agent.id, session) { mutableStateOf<RemoteChatRun?>(null) }
    var liveTurnUsage by remember(agent.id, session) { mutableStateOf<TurnTokenUsage?>(null) }
    var localHandledSeq by remember(agent.id, session) { mutableLongStateOf(-1L) }
    val error = currentTurn.error
    var settingsError by remember(agent.id) { mutableStateOf("") }
    var followBottom by remember(agent.id, session) { mutableStateOf(true) }
    var initialPositioned by remember(agent.id, session) { mutableStateOf(false) }
    val imeVisible = WindowInsets.isImeVisible
    val effectiveSending = sending || remoteRun?.sending == true
    val liveAnswer = if (sending) liveReplyText(liveSteps) else remoteRun?.liveAnswer.orEmpty()

    LaunchedEffect(agent.id, session, effectiveSending) {
        if (effectiveSending && activeRunStartedAtMs == 0L) {
            activeRunStartedAtMs = System.currentTimeMillis()
        } else if (!effectiveSending) {
            activeRunStartedAtMs = 0L
        }
    }

    fun rememberJournal(
        messages: List<ChatMessage>,
        more: Boolean,
        targetAgentId: String = agent.id,
        targetSession: String = session,
    ) {
        val page = JournalPage(messages, more)
        if (ChatTranscriptCache.get(targetAgentId, targetSession) != page) {
            ChatTranscriptCache.put(targetAgentId, targetSession, page)
        }
        if (isViewing(targetAgentId, targetSession)) {
            if (journal != messages) journal = messages
            if (hasMore != more) hasMore = more
        }
    }

    suspend fun reloadJournal(
        targetAgentId: String = agent.id,
        targetSession: String = session,
    ) {
        WorkbenchApi.journal(targetAgentId, targetSession, limit = 24).fold(
            onSuccess = { page ->
                val viewing = isViewing(targetAgentId, targetSession)
                val existing = if (viewing) {
                    currentJournal.value
                } else {
                    ChatTranscriptCache.get(targetAgentId, targetSession)?.messages ?: emptyList()
                }
                val existingHasMore = if (viewing) {
                    currentHasMore.value
                } else {
                    ChatTranscriptCache.get(targetAgentId, targetSession)?.hasMore == true
                }
                val merged = mergeJournal(existing, page.messages)
                val more = if (merged.keptOlder) existingHasMore else page.hasMore
                rememberJournal(merged.messages, more, targetAgentId, targetSession)
                if (targetAgentId == currentAgentId.value) {
                    updateSessionTurn(targetSession) { it.copy(error = "") }
                }
            },
            onFailure = { err ->
                if (targetAgentId == currentAgentId.value) {
                    updateSessionTurn(targetSession) {
                        it.copy(error = err.message ?: "这段对话没有读到")
                    }
                }
            },
        )
        if (isViewing(targetAgentId, targetSession)) {
            loading = false
        }
    }

    LaunchedEffect(agent.id, session, serverConfigRevision) {
        val targetAgentId = agent.id
        val targetSession = session
        val known = ChatTranscriptCache.get(targetAgentId, targetSession)
        if (known != null) {
            if (journal != known.messages) journal = known.messages
            if (hasMore != known.hasMore) hasMore = known.hasMore
            loading = false
        } else if (journal.isEmpty()) {
            loading = true
        }
        reloadJournal(targetAgentId, targetSession)
    }

    var pendingChoices by remember(agent.id, session) {
        mutableStateOf<List<ChoiceCardItem>>(emptyList())
    }
    var pendingApprovals by remember(agent.id, session) {
        mutableStateOf<List<SecurityApprovalItem>>(emptyList())
    }
    var boardSnapshot by remember(agent.id) {
        mutableStateOf<BoardSnapshotData?>(null)
    }
    var contextTelemetry by remember(agent.id, session) {
        mutableStateOf<SessionContextTelemetry?>(null)
    }
    var boardDialogOpen by remember(agent.id) {
        mutableStateOf(false)
    }
    var browserOpen by remember(agent.id) {
        mutableStateOf(false)
    }
    var browserInitialUrl by remember(agent.id) {
        mutableStateOf("")
    }
    var browserBanner by remember(agent.id) {
        mutableStateOf<BrowserOpenEvent?>(null)
    }
    suspend fun reloadChoices(targetSession: String = session) {
        val targetAgentId = agent.id
        WorkbenchApi.listChoices(targetAgentId, targetSession, pendingOnly = true).onSuccess { list ->
            if (isViewing(targetAgentId, targetSession)) pendingChoices = list
        }
    }
    suspend fun reloadApprovals(targetSession: String = session) {
        val targetAgentId = agent.id
        WorkbenchApi.listPendingApprovals(targetAgentId, targetSession).onSuccess { list ->
            if (isViewing(targetAgentId, targetSession)) pendingApprovals = list
        }
    }
    suspend fun reloadBoard() {
        WorkbenchApi.getBoardSnapshot(agent = agent.id).onSuccess { snap ->
            boardSnapshot = snap
        }
    }
    suspend fun reloadContextTelemetry(targetSession: String = session) {
        val targetAgentId = agent.id
        WorkbenchApi.sessionContext(targetAgentId, targetSession).onSuccess { tel ->
            if (isViewing(targetAgentId, targetSession)) contextTelemetry = tel
        }
    }
    LaunchedEffect(agent.id, session, serverConfigRevision) {
        val targetSession = session
        reloadChoices(targetSession)
        reloadApprovals(targetSession)
        reloadBoard()
        reloadContextTelemetry(targetSession)
    }

    val pendingRemoteRun = remember(agent.id, session) { arrayOfNulls<RemoteChatRun>(1) }
    val remoteFlushJob = remember(agent.id, session) { arrayOfNulls<kotlinx.coroutines.Job>(1) }
    val lastRemoteCommitMs = remember(agent.id, session) { longArrayOf(0L) }
    val runWatch = remember(agent.id, session, serverConfigRevision) {
        val watchedAgentId = agent.id
        val watchedSession = session
        WorkbenchApi.watchRunEvents(
            context,
            watchedAgentId,
            watchedSession,
            onChoice = {
                scope.launch {
                    reloadChoices(watchedSession)
                    reloadBoard()
                }
            },
            onApproval = {
                scope.launch {
                    reloadApprovals(watchedSession)
                    reloadBoard()
                }
            },
            onBoard = {
                scope.launch {
                    reloadBoard()
                    reloadContextTelemetry(watchedSession)
                }
            },
            onBrowserOpen = { ev ->
                browserBanner = ev
                if (ev.url.isNotBlank()) browserInitialUrl = ev.url
            },
        ) { frame ->
            val targetSession = normalizeSessionId(watchedAgentId, watchedSession)
            val frameSession = normalizeSessionId(frame.agentId, frame.session)
            if (frame.agentId != watchedAgentId || frameSession != targetSession) return@watchRunEvents
            if (!isViewing(watchedAgentId, watchedSession)) return@watchRunEvents
            if (currentSending.value) {
                if (!frame.replay && frame.seq > localHandledSeq) {
                    localHandledSeq = frame.seq
                }
                when (frame.event.event) {
                    "finished", "stopped", "error" -> scope.launch {
                        reloadJournal(watchedAgentId, watchedSession)
                    }
                }
                return@watchRunEvents
            }
            if (!frame.replay && frame.seq <= localHandledSeq) {
                return@watchRunEvents
            }
            val journalIds = currentJournal.value.asSequence()
                .map { it.id }
                .filter { it.isNotBlank() }
                .toSet()
            val baseRun = pendingRemoteRun[0] ?: remoteRun
            val resolution = resolveRemoteRunFrame(baseRun, frame, journalIds)
            val isTextDelta = frame.event.event == "thinking" || frame.event.event == "answer_delta"
            val nowMs = SystemClock.uptimeMillis()
            if (isTextDelta &&
                resolution.completedSteps == null &&
                resolution.liveError == null &&
                resolution.statusUpdate == null &&
                !resolution.reloadJournal &&
                nowMs - lastRemoteCommitMs[0] < 80L
            ) {
                pendingRemoteRun[0] = resolution.remoteRun
                if (remoteFlushJob[0]?.isActive != true) {
                    remoteFlushJob[0] = scope.launch {
                        delay(80L)
                        val flushed = pendingRemoteRun[0]
                        pendingRemoteRun[0] = null
                        lastRemoteCommitMs[0] = SystemClock.uptimeMillis()
                        if (flushed != null && isViewing(watchedAgentId, watchedSession)) {
                            remoteRun = flushed
                        }
                    }
                }
                return@watchRunEvents
            }
            remoteFlushJob[0]?.cancel()
            remoteFlushJob[0] = null
            pendingRemoteRun[0] = null
            lastRemoteCommitMs[0] = nowMs
            remoteRun = resolution.remoteRun
            resolution.remoteRun?.usage?.let { liveTurnUsage = it }
            resolution.completedSteps?.let { completedSteps = it }
            resolution.liveError?.let { liveErr ->
                updateSessionTurn(watchedSession) { it.copy(error = liveErr) }
            }
            resolution.statusUpdate?.let { status -> onAgentUpdate(agent.copy(status = status)) }
            if (resolution.reloadJournal) {
                scope.launch { reloadJournal(watchedAgentId, watchedSession) }
            }
        }
    }
    DisposableEffect(agent.id, session, serverConfigRevision) {
        runWatch.start()
        onDispose {
            remoteFlushJob[0]?.cancel()
            remoteFlushJob[0] = null
            pendingRemoteRun[0] = null
            runWatch.cancel()
        }
    }

    LaunchedEffect(remoteRun?.sending, remoteRun?.assistantEntryId, journal) {
        val active = remoteRun ?: return@LaunchedEffect
        if (active.sending) return@LaunchedEffect
        if (active.assistantEntryId.isBlank() || journal.any { it.id == active.assistantEntryId }) {
            completedSteps = active.steps
            remoteRun = null
            liveTurnUsage = null
        }
    }
    var workClients by remember(agent.id) { mutableStateOf<List<WorkClient>>(emptyList()) }
    var apiProviders by remember(agent.id) { mutableStateOf<List<ApiProviderGroup>>(emptyList()) }
    var localAcpAgents by remember(agent.id) { mutableStateOf<List<AcpAgentOption>>(emptyList()) }
    var remoteAcpAgents by remember(agent.id) { mutableStateOf<List<AcpAgentOption>>(emptyList()) }
    var securityMode by remember(agent.id, serverConfigRevision) { mutableStateOf("workspace_write") }
    var probingAcpAgent by remember(agent.id) { mutableStateOf("") }
    var lastAcpProvider by remember(agent.id) { mutableStateOf("") }
    val probedAcpAgents = remember(agent.id) { mutableSetOf<String>() }
    val currentWindowAcp = agent.windowAcpAgents[session].orEmpty()
    val rawWindowAcpDevice = agent.windowAcpDevices[session].orEmpty()
    val currentAcpDevice = resolveEffectiveAcpDevice(rawWindowAcpDevice, agent.deviceId)
    val isRemoteAcpCompute = isRemoteAcpDeviceId(currentAcpDevice)
    val acpAgents = if (isRemoteAcpCompute) {
        remoteAcpAgents.ifEmpty {
            workClients.firstOrNull { it.id == currentAcpDevice }?.acpAgents.orEmpty()
        }
    } else {
        localAcpAgents
    }
    LaunchedEffect(agent.id, serverConfigRevision) {
        WorkbenchApi.modelCatalog().fold(
            onSuccess = { catalog ->
                models = catalog.models
                apiProviders = catalog.apiProviders
                localAcpAgents = catalog.acpAgents
            },
            onFailure = { settingsError = it.message ?: "模型没有读到" },
        )
        WorkbenchApi.getSecurityPolicySnapshot().onSuccess { snapshot ->
            securityMode = snapshot.policy.mode
        }
    }
    LaunchedEffect(agent.id, currentAcpDevice, serverConfigRevision) {
        if (!isRemoteAcpCompute) {
            remoteAcpAgents = emptyList()
            return@LaunchedEffect
        }
        WorkbenchApi.deviceAcpAgents(currentAcpDevice).fold(
            onSuccess = { remoteAcpAgents = it },
            onFailure = { remoteAcpAgents = emptyList() },
        )
    }
    LaunchedEffect(agent.id, session, currentAcpDevice, currentWindowAcp, acpAgents.size) {
        if (currentWindowAcp.isBlank()) return@LaunchedEffect
        lastAcpProvider = currentWindowAcp
        val cacheKey = if (isRemoteAcpCompute) "$currentAcpDevice:$currentWindowAcp" else currentWindowAcp
        val existing = acpAgents.find { it.id == currentWindowAcp }
        if (existing != null && existing.models.isEmpty() && probedAcpAgents.add(cacheKey)) {
            probingAcpAgent = currentWindowAcp
            if (isRemoteAcpCompute) {
                WorkbenchApi.probeDeviceAcpAgent(currentWindowAcp, currentAcpDevice).fold(
                    onSuccess = { probed ->
                        if (probed != null) {
                            val exists = remoteAcpAgents.any { it.id == probed.id }
                            remoteAcpAgents = if (exists) {
                                remoteAcpAgents.map { if (it.id == probed.id) probed else it }
                            } else {
                                remoteAcpAgents + probed
                            }
                            if (probed.models.isEmpty()) probedAcpAgents.remove(cacheKey)
                        } else {
                            probedAcpAgents.remove(cacheKey)
                        }
                    },
                    onFailure = { probedAcpAgents.remove(cacheKey) },
                )
            } else {
                WorkbenchApi.acpAgents(probe = currentWindowAcp).fold(
                    onSuccess = { updated ->
                        localAcpAgents = updated
                        if (updated.find { it.id == currentWindowAcp }?.models.isNullOrEmpty()) {
                            probedAcpAgents.remove(cacheKey)
                        }
                    },
                    onFailure = { probedAcpAgents.remove(cacheKey) },
                )
            }
            if (probingAcpAgent == currentWindowAcp) probingAcpAgent = ""
        }
    }
    val lifecycleOwner = LocalLifecycleOwner.current
    LaunchedEffect(lifecycleOwner, agent.id, serverConfigRevision) {
        lifecycleOwner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                WorkbenchApi.clients().fold(
                    onSuccess = { workClients = it },
                    onFailure = { },
                )
                delay(8_000)
            }
        }
    }
    val transcript = remember(journal) { threadLines(journal) }
    val lines = remember(transcript) {
        transcript.filter { line -> line.side != MessageSide.Note || line.text.isNotBlank() }
    }
    val lineKeys = remember(lines) {
        val seen = HashSet<String>(lines.size)
        lines.mapIndexed { index, item ->
            val base = item.id.ifBlank { "message-$index" }
            if (seen.add(base)) base else "$base#$index"
        }
    }
    val currentLineKeys = rememberUpdatedState(lineKeys)
    val listState = key(agent.id, session) {
        rememberLazyListState(
            initialFirstVisibleItemIndex = lines.lastIndex.coerceAtLeast(0),
            initialFirstVisibleItemScrollOffset = if (lines.isNotEmpty()) 100_000 else 0,
        )
    }
    val forkBridge = remember(agent.id) { MessageFork() }

    val suppressFollow = remember(agent.id, session) { booleanArrayOf(false) }
    val userDraggedTowardBottom = remember(agent.id, session) { booleanArrayOf(false) }
    var hasUnreadReply by remember(agent.id, session) { mutableStateOf(false) }
    var lastSeenTailReplyId by remember(agent.id, session) { mutableStateOf("") }
    var lastLoadEarlierOldestId by remember(agent.id, session) { mutableStateOf("") }
    val currentImeVisible = rememberUpdatedState(imeVisible)
    val density = LocalDensity.current
    val bottomSnapThresholdPx = with(density) { 24.dp.roundToPx() }.coerceAtLeast(CHAT_BOTTOM_SNAP_THRESHOLD_PX)

    fun currentDistanceToBottomPx(): Int {
        val layout = listState.layoutInfo
        val last = layout.visibleItemsInfo.lastOrNull()
        return distanceToChatBottomPx(
            totalItemsCount = layout.totalItemsCount,
            lastVisibleIndex = last?.index,
            lastVisibleEndOffset = last?.let { it.offset + it.size },
            viewportEndOffset = layout.viewportEndOffset,
            canScrollForward = listState.canScrollForward,
            afterContentPadding = layout.afterContentPadding,
        )
    }

    fun loadEarlier() {
        if (loadingEarlier || !hasMore) return
        val targetAgentId = agent.id
        val targetSession = session
        val baseJournal = journal
        val oldest = baseJournal.firstOrNull { it.id.isNotBlank() }?.id ?: return
        lastLoadEarlierOldestId = oldest
        loadingEarlier = true
        followBottom = false
        userDraggedTowardBottom[0] = false
        scope.launch {
            WorkbenchApi.journal(targetAgentId, targetSession, limit = 24, before = oldest).fold(
                onSuccess = { page ->
                    val seen = baseJournal.map { it.id }.toSet()
                    val older = page.messages.filter { it.id.isBlank() || it.id !in seen }
                    if (!isViewing(targetAgentId, targetSession)) {
                        rememberJournal(older + baseJournal, page.hasMore, targetAgentId, targetSession)
                        return@fold
                    }
                    if (older.isEmpty()) {
                        rememberJournal(baseJournal, page.hasMore, targetAgentId, targetSession)
                        loadingEarlier = false
                        return@fold
                    }
                    // Capture the visible message anchor right before prepending so mid-flight user scrolls stay intact.
                    val anchorItem = listState.layoutInfo.visibleItemsInfo.firstOrNull { it.key != "earlier-messages" }
                    val anchorKey = anchorItem?.key as? String
                    val anchorOffsetPx = anchorItem?.offset ?: 0
                    val fallbackFirst = listState.firstVisibleItemIndex
                    val fallbackOffset = listState.firstVisibleItemScrollOffset
                    val beforeCount = listState.layoutInfo.totalItemsCount
                    suppressFollow[0] = true
                    try {
                        rememberJournal(older + baseJournal, page.hasMore, targetAgentId, targetSession)
                        loadingEarlier = false
                        withFrameNanos { }
                        val newAnchorIndex = computePrependedAnchorIndex(
                            anchorKey = anchorKey,
                            updatedMessageKeys = currentLineKeys.value,
                            hasEarlierHeader = page.hasMore,
                            fallbackFirstVisibleIndex = fallbackFirst,
                            beforeTotalCount = beforeCount,
                            afterTotalCount = listState.layoutInfo.totalItemsCount,
                        )
                        if (anchorItem != null) {
                            if (anchorOffsetPx <= 0) {
                                listState.scrollToItem(newAnchorIndex, -anchorOffsetPx)
                            } else {
                                listState.scrollToItem(newAnchorIndex, 0)
                                listState.scroll { scrollBy(-anchorOffsetPx.toFloat()) }
                            }
                        } else {
                            listState.scrollToItem(newAnchorIndex, fallbackOffset)
                        }
                        withFrameNanos { }
                    } finally {
                        suppressFollow[0] = false
                    }
                },
                onFailure = { err ->
                    if (isViewing(targetAgentId, targetSession)) {
                        lastLoadEarlierOldestId = ""
                        loadingEarlier = false
                    }
                    updateSessionTurn(targetSession) {
                        it.copy(error = err.message ?: "更早的消息没有读到")
                    }
                },
            )
        }
    }

    LaunchedEffect(listState, bottomSnapThresholdPx) {
        snapshotFlow {
            val scrolling = listState.isScrollInProgress
            val layout = listState.layoutInfo
            val last = layout.visibleItemsInfo.lastOrNull()
            val withinBottom = isWithinChatBottomThreshold(
                totalItemsCount = layout.totalItemsCount,
                lastVisibleIndex = last?.index,
                lastVisibleEndOffset = last?.let { it.offset + it.size },
                viewportEndOffset = layout.viewportEndOffset,
                canScrollForward = listState.canScrollForward,
                afterContentPadding = layout.afterContentPadding,
                thresholdPx = bottomSnapThresholdPx,
            )
            scrolling to withinBottom
        }.collect { (scrolling, withinBottom) ->
            if (shouldReattachFollowOnSettle(
                    followBottom = followBottom,
                    isScrollInProgress = scrolling,
                    suppressFollow = suppressFollow[0],
                    loadingEarlier = loadingEarlier,
                    userDraggedTowardBottom = userDraggedTowardBottom[0],
                    withinBottomThreshold = withinBottom,
                )
            ) {
                followBottom = true
                hasUnreadReply = false
                userDraggedTowardBottom[0] = false
            } else if (!scrolling && !suppressFollow[0]) {
                userDraggedTowardBottom[0] = false
            }
        }
    }

    LaunchedEffect(listState, hasMore, initialPositioned) {
        snapshotFlow { listState.firstVisibleItemIndex to listState.firstVisibleItemScrollOffset }
            .collect { (idx, off) ->
                val oldestId = currentJournal.value.firstOrNull { it.id.isNotBlank() }?.id.orEmpty()
                if (shouldAutoLoadEarlier(
                        initialPositioned = initialPositioned,
                        hasMore = hasMore,
                        loadingEarlier = loadingEarlier,
                        suppressFollow = suppressFollow[0],
                        followBottom = followBottom,
                        firstVisibleIndex = idx,
                        firstVisibleOffset = off,
                        oldestMessageId = oldestId,
                        lastAttemptedOldestId = lastLoadEarlierOldestId,
                    )
                ) {
                    loadEarlier()
                }
            }
    }

    suspend fun revealBottom(index: Int, jump: Boolean, animate: Boolean = false) {
        suppressFollow[0] = true
        try {
            val layout = listState.layoutInfo
            val targetIdx = if (layout.totalItemsCount > 0) {
                maxOf(index, layout.totalItemsCount - 1)
            } else {
                index.coerceAtLeast(0)
            }
            if (jump) {
                listState.scrollToItem(targetIdx, 100_000)
                withFrameNanos { }
                val afterLayout = listState.layoutInfo
                val afterTarget = (afterLayout.totalItemsCount - 1).coerceAtLeast(targetIdx)
                val remaining = currentDistanceToBottomPx()
                if (remaining > 0) {
                    if (remaining < Int.MAX_VALUE && afterLayout.visibleItemsInfo.lastOrNull()?.index == afterTarget) {
                        listState.scroll { scrollBy(remaining.toFloat()) }
                    } else {
                        listState.scrollToItem(afterTarget, 100_000)
                    }
                }
                return
            }
            val remaining = currentDistanceToBottomPx()
            if (remaining <= 0) return
            when {
                animate -> {
                    listState.animateScrollToItem(targetIdx)
                    val postRemaining = currentDistanceToBottomPx()
                    if (postRemaining > 0) {
                        if (postRemaining < Int.MAX_VALUE) {
                            listState.scroll { scrollBy(postRemaining.toFloat()) }
                        } else {
                            listState.scrollToItem(targetIdx, 100_000)
                        }
                    }
                }
                remaining < Int.MAX_VALUE -> listState.scroll { scrollBy(remaining.toFloat()) }
                else -> listState.scrollToItem(targetIdx, 100_000)
            }
        } finally {
            withFrameNanos { }
            suppressFollow[0] = false
        }
    }

    fun computeBottomSentinelIndex(): Int {
        val total = listState.layoutInfo.totalItemsCount
        if (total > 0) return total - 1
        var count = lines.size
        if (hasMore || loadingEarlier) count += 1
        if (loading && lines.isEmpty()) count += 1
        if (!loading && lines.isEmpty() && pending.isBlank()) count += 1
        if (pending.isNotBlank()) count += 1
        if (effectiveSending) count += 1
        if ((effectiveSending || remoteRun != null) && liveAnswer.isNotBlank()) count += 1
        return count
    }

    LaunchedEffect(
        lines.size,
        hasMore,
        pending,
        liveSteps,
        remoteRun?.steps,
        liveAnswer.length,
        followBottom,
        effectiveSending,
        loading,
        imeVisible,
    ) {
        val contentCount = lines.size +
            (if (pending.isNotBlank()) 1 else 0) +
            (if (effectiveSending) 1 else 0) +
            (if ((effectiveSending || remoteRun != null) && liveAnswer.isNotBlank()) 1 else 0)
        val bottomSentinel = computeBottomSentinelIndex()
        when (chatScrollAction(
            initialPositioned = initialPositioned,
            contentReady = !loading,
            followBottom = followBottom,
            streaming = effectiveSending,
            imeVisible = imeVisible,
            itemCount = contentCount,
        )) {
            ChatScrollAction.None -> Unit
            ChatScrollAction.JumpToLatest -> {
                revealBottom(bottomSentinel, jump = true)
                initialPositioned = true
            }
            ChatScrollAction.FollowLatestImmediately -> revealBottom(bottomSentinel, jump = false, animate = false)
            ChatScrollAction.AnimateToLatest -> revealBottom(bottomSentinel, jump = false, animate = true)
        }
    }

    LaunchedEffect(agent.id, session, listState) {
        var prevHeight = 0
        snapshotFlow { listState.layoutInfo.viewportSize.height }.collect { currHeight ->
            val shrinkPx = viewportShrinkScrollDeltaPx(
                previousHeightPx = prevHeight,
                currentHeightPx = currHeight,
                initialPositioned = initialPositioned,
                followBottom = followBottom,
            )
            if (shrinkPx > 0f) {
                suppressFollow[0] = true
                try {
                    listState.scroll { scrollBy(shrinkPx) }
                } finally {
                    withFrameNanos { }
                    suppressFollow[0] = false
                }
                val bottomSentinel = computeBottomSentinelIndex()
                if (bottomSentinel > 0) revealBottom(bottomSentinel, jump = false)
            }
            if (currHeight > 0) prevHeight = currHeight
        }
    }

    LaunchedEffect(agent.id, session, lines, followBottom, initialPositioned) {
        val latestTheirsId = lines.lastOrNull { it.side == MessageSide.Theirs }?.id.orEmpty()
        if (followBottom || !initialPositioned) {
            hasUnreadReply = false
            lastSeenTailReplyId = latestTheirsId
        } else if (latestTheirsId.isNotBlank() && latestTheirsId != lastSeenTailReplyId) {
            hasUnreadReply = true
            lastSeenTailReplyId = latestTheirsId
        }
    }

    fun quoteSnippet(raw: String) {
        val cleaned = plainText(raw)
            .lines()
            .map { it.trim() }
            .filter { it.isNotBlank() }
            .take(2)
            .joinToString(" ")
            .take(140)
            .trim()
        if (cleaned.isNotBlank()) {
            haptics.tick()
            quotedReply = "> $cleaned"
        }
    }

    fun send(message: String) {
        if (effectiveSending || message.isBlank() || session.isBlank()) return
        val targetAgentId = agent.id
        val targetSession = session
        if (targetSession.startsWith("chat-") && agent.windowTitles[targetSession].isNullOrBlank()) {
            val autoTitle = deriveAutoSessionTitle(message)
            if (autoTitle.isNotBlank()) {
                onAgentUpdate(agent.copy(windowTitles = agent.windowTitles + (targetSession to autoTitle)))
            }
        }
        haptics.tap()
        followBottom = true
        hasUnreadReply = false
        userDraggedTowardBottom[0] = false
        updateSessionTurn(targetSession) {
            it.copy(
                pending = message,
                sending = true,
                error = "",
                liveSteps = emptyList(),
            )
        }
        lastFailedMessage = ""
        settingsError = ""
        completedSteps = emptyList()
        var lastStreamTickMs = 0L
        var lastUiCommitMs = 0L
        var bufferedSteps: List<TraceStep> = emptyList()
        var pendingFlushJob: kotlinx.coroutines.Job? = null
        fun commitBufferedSteps(immediate: Boolean) {
            val nowMs = SystemClock.uptimeMillis()
            if (immediate || nowMs - lastUiCommitMs >= 80L) {
                pendingFlushJob?.cancel()
                pendingFlushJob = null
                lastUiCommitMs = nowMs
                val snapshot = bufferedSteps
                updateSessionTurn(targetSession) { it.copy(liveSteps = snapshot) }
            } else if (pendingFlushJob?.isActive != true) {
                pendingFlushJob = scope.launch {
                    delay(80L)
                    lastUiCommitMs = SystemClock.uptimeMillis()
                    val snapshot = bufferedSteps
                    updateSessionTurn(targetSession) { it.copy(liveSteps = snapshot) }
                }
            }
        }
        scope.launch {
            WorkbenchApi.chat(targetAgentId, targetSession, message, context) { event ->
                when (event.event) {
                    "thinking" -> {
                        bufferedSteps = appendLiveTraceTextStep(
                            steps = bufferedSteps,
                            runningTitle = "正在思考",
                            frozenTitle = "思考已完成",
                            text = event.text,
                        )
                        commitBufferedSteps(immediate = false)
                    }
                    "answer_delta" -> {
                        val nowMs = SystemClock.uptimeMillis()
                        if (nowMs - lastStreamTickMs >= 900L) {
                            lastStreamTickMs = nowMs
                            if (isViewing(targetAgentId, targetSession)) haptics.tick()
                        }
                        bufferedSteps = appendLiveTraceTextStep(
                            steps = bufferedSteps,
                            runningTitle = "正在回复",
                            frozenTitle = "回复片段",
                            text = event.text,
                        )
                        commitBufferedSteps(immediate = false)
                    }
                    "tools_started" -> {
                        bufferedSteps = startLiveToolTraceSteps(
                            steps = bufferedSteps,
                            calls = event.calls,
                        )
                        commitBufferedSteps(immediate = true)
                    }
                    "tool_finished" -> {
                        bufferedSteps = finishLiveToolTraceStep(
                            steps = bufferedSteps,
                            callId = event.callId,
                            name = event.name,
                            detail = event.detail,
                            output = event.output,
                            ok = event.ok,
                        )
                        commitBufferedSteps(immediate = true)
                    }
                    "browser_open" -> {
                        if (event.content.isNotBlank() && isViewing(targetAgentId, targetSession)) {
                            browserInitialUrl = event.content
                            browserBanner = BrowserOpenEvent(
                                url = event.content,
                                displayUrl = event.content,
                                title = event.detail,
                                agentId = targetAgentId,
                                sessionId = targetSession,
                            )
                        }
                    }
                    "usage" -> {
                        // 系统端 liveUsage：运行中实时展示 token 用量摘要
                        if (event.usage != null && isViewing(targetAgentId, targetSession)) {
                            liveTurnUsage = event.usage
                        }
                    }
                    "error" -> {
                        val errMsg = event.message.ifBlank { "没有写完" }
                        updateSessionTurn(targetSession) { it.copy(error = errMsg) }
                        bufferedSteps = bufferedSteps + TraceStep(
                            id = "error-${bufferedSteps.size}",
                            title = "出错",
                            summary = errMsg.take(80),
                            body = errMsg,
                            failed = true,
                        )
                        commitBufferedSteps(immediate = true)
                    }
                }
            }.fold(
                onSuccess = {
                    pendingFlushJob?.cancel()
                    if (isViewing(targetAgentId, targetSession)) {
                        haptics.confirm()
                        completedSteps = bufferedSteps
                        quotedReply = ""
                    }
                    liveTurnUsage = null
                    reloadJournal(targetAgentId, targetSession)
                    reloadBoard()
                    reloadContextTelemetry(targetSession)
                    scope.launch {
                        WorkbenchApi.agentSummary(targetAgentId).onSuccess { onAgentUpdate(it) }
                    }
                    updateSessionTurn(targetSession) {
                        it.copy(pending = "", sending = false, liveSteps = emptyList())
                    }
                },
                onFailure = { err ->
                    pendingFlushJob?.cancel()
                    val errMsg = err.message ?: "没有发出去"
                    if (isViewing(targetAgentId, targetSession)) {
                        haptics.reject()
                        lastFailedMessage = message
                    }
                    updateSessionTurn(targetSession) {
                        it.copy(
                            pending = "",
                            sending = false,
                            liveSteps = bufferedSteps,
                            error = errMsg,
                        )
                    }
                },
            )
        }
    }

    fun stop() {
        val targetAgentId = agent.id
        val targetSession = session
        haptics.tick()
        scope.launch {
            WorkbenchApi.stop(targetAgentId, targetSession)
            val turnSnapshot = localTurns[normalizeSessionId(targetAgentId, targetSession)]
            if (isViewing(targetAgentId, targetSession)) {
                completedSteps = if (turnSnapshot?.sending == true) {
                    turnSnapshot.liveSteps
                } else {
                    remoteRun?.steps.orEmpty()
                }
                remoteRun = null
            }
            updateSessionTurn(targetSession) {
                it.copy(sending = false, pending = "", liveSteps = emptyList())
            }
            reloadJournal(targetAgentId, targetSession)
        }
    }

    fun saveModel(value: String) {
        scope.launch {
            WorkbenchApi.saveModel(agent.id, value).fold(
                onSuccess = { next ->
                    onAgentUpdate(next)
                    settingsError = ""
                },
                onFailure = { settingsError = it.message ?: "设置没有保存" },
            )
        }
    }

    fun saveReasoning(value: String) {
        scope.launch {
            WorkbenchApi.saveReasoning(agent.id, value).fold(
                onSuccess = { next ->
                    onAgentUpdate(next)
                    settingsError = ""
                },
                onFailure = { settingsError = it.message ?: "设置没有保存" },
            )
        }
    }

    fun saveSecurityMode(mode: String) {
        val previous = securityMode
        securityMode = mode
        scope.launch {
            WorkbenchApi.updateSecurityPolicy(mode = mode).fold(
                onSuccess = { updated ->
                    securityMode = updated.mode
                    settingsError = ""
                },
                onFailure = {
                    securityMode = previous
                    settingsError = it.message ?: "权限模式没有切换成功"
                },
            )
        }
    }

    fun toggleCoordinator() {
        scope.launch {
            WorkbenchApi.saveCoordinator(agent.id, !agent.coordinatorEnabled).fold(
                onSuccess = { next ->
                    onAgentUpdate(next)
                    settingsError = ""
                },
                onFailure = { settingsError = it.message ?: "设置没有保存" },
            )
        }
    }

    fun probeAcpModels(target: String, refresh: Boolean = false, explicitDevice: String? = null) {
        val provider = target.trim()
        if (provider.isBlank()) return
        scope.launch {
            probingAcpAgent = provider
            val rawDevice = explicitDevice ?: currentAcpDevice
            val deviceScope = if (rawDevice.isNotBlank() && rawDevice != "server" && rawDevice != "local") {
                rawDevice
            } else {
                ""
            }
            val cacheKey = if (deviceScope.isNotEmpty()) "$deviceScope:$provider" else provider
            if (deviceScope.isNotEmpty()) {
                WorkbenchApi.probeDeviceAcpAgent(provider, deviceScope, refresh = refresh).fold(
                    onSuccess = { probed ->
                        if (probed != null) {
                            val exists = remoteAcpAgents.any { it.id == probed.id }
                            remoteAcpAgents = if (exists) {
                                remoteAcpAgents.map { if (it.id == probed.id) probed else it }
                            } else {
                                remoteAcpAgents + probed
                            }
                            if (probed.models.isNotEmpty()) {
                                probedAcpAgents.add(cacheKey)
                            } else {
                                probedAcpAgents.remove(cacheKey)
                            }
                        } else {
                            probedAcpAgents.remove(cacheKey)
                        }
                    },
                    onFailure = { probedAcpAgents.remove(cacheKey) },
                )
            } else {
                WorkbenchApi.acpAgents(probe = provider, refresh = refresh).fold(
                    onSuccess = { updated ->
                        localAcpAgents = updated
                        if (updated.find { it.id == provider }?.models?.isNotEmpty() == true) {
                            probedAcpAgents.add(cacheKey)
                        } else {
                            probedAcpAgents.remove(cacheKey)
                        }
                    },
                    onFailure = { probedAcpAgents.remove(cacheKey) },
                )
            }
            if (probingAcpAgent == provider) probingAcpAgent = ""
        }
    }

    fun saveWindowAcp(value: String, deviceId: String? = null) {
        if (session.isBlank()) return
        scope.launch {
            val target = if (value == "api") "" else value
            val nextDevice = deviceId ?: currentAcpDevice
            if (target.isNotBlank()) lastAcpProvider = target
            WorkbenchApi.saveWindowAcp(
                agent = agent.id,
                windowId = session,
                acpAgent = target,
                acpDevice = deviceId,
            ).fold(
                onSuccess = { next ->
                    onAgentUpdate(next)
                    settingsError = ""
                    if (target.isNotBlank()) {
                        if (isRemoteAcpDeviceId(nextDevice)) {
                            WorkbenchApi.deviceAcpAgents(nextDevice).onSuccess { remoteAcpAgents = it }
                        }
                        probeAcpModels(target, refresh = false, explicitDevice = nextDevice)
                    } else {
                        WorkbenchApi.modelCatalog().onSuccess { catalog ->
                            models = catalog.models
                            apiProviders = catalog.apiProviders
                            localAcpAgents = catalog.acpAgents
                        }
                    }
                },
                onFailure = { settingsError = it.message ?: "对话引擎没有切换成功" },
            )
        }
    }

    fun saveWindowAcpMode(mode: String) {
        val currentAcp = agent.windowAcpAgents[session].orEmpty()
        if (session.isBlank() || currentAcp.isBlank()) return
        scope.launch {
            WorkbenchApi.saveWindowAcp(agent.id, session, currentAcp, mode = mode).fold(
                onSuccess = { next ->
                    onAgentUpdate(next)
                    settingsError = ""
                },
                onFailure = { settingsError = it.message ?: "权限模式没有切换成功" },
            )
        }
    }

    fun saveWindowAcpModel(modelValue: String) {
        val currentAcp = agent.windowAcpAgents[session].orEmpty()
        if (session.isBlank() || currentAcp.isBlank()) return
        scope.launch {
            val nextModel = if (modelValue == "default") "" else modelValue
            WorkbenchApi.saveWindowAcp(agent.id, session, currentAcp, model = nextModel).fold(
                onSuccess = { next ->
                    onAgentUpdate(next)
                    settingsError = ""
                },
                onFailure = { settingsError = it.message ?: "ACP 模型没有切换成功" },
            )
        }
    }

    fun forkMessage(messageId: String) {
        scope.launch {
            WorkbenchApi.forkWindow(agent.id, session, messageId).fold(
                onSuccess = { next ->
                    onAgentUpdate(next)
                    val created = next.windows.lastOrNull()
                    if (created != null) session = created
                    settingsError = ""
                },
                onFailure = { settingsError = it.message ?: "这条消息不能分叉" },
            )
        }
    }
    forkBridge.action = ::forkMessage
    val onForkMessage = remember(agent.id) { { messageId: String -> forkBridge.action(messageId) } }

    val windows = agent.windows.ifEmpty { listOf(session) }
    val processPagerState = rememberPagerState(initialPage = 0, pageCount = { 2 })
    val processSnapSpec = remember {
        spring<Float>(
            dampingRatio = Spring.DampingRatioNoBouncy,
            stiffness = Spring.StiffnessMediumLow,
        )
    }
    val processDrawerOpen by remember {
        derivedStateOf {
            isProcessDrawerInteractiveOpen(
                currentPage = processPagerState.currentPage,
                targetPage = processPagerState.targetPage,
            )
        }
    }
    val processProgress by remember {
        derivedStateOf {
            computeProcessDrawerProgress(
                currentPage = processPagerState.currentPage,
                currentPageOffsetFraction = processPagerState.currentPageOffsetFraction,
            )
        }
    }
    var windowsOpen by remember(agent.id) { mutableStateOf(false) }
    var refreshingSessions by remember(agent.id) { mutableStateOf(false) }
    var closingId by remember(agent.id) { mutableStateOf("") }
    var createOpen by remember(agent.id) { mutableStateOf(false) }
    var createTitle by remember(agent.id) { mutableStateOf("") }
    var createError by remember(agent.id) { mutableStateOf("") }
    var creating by remember(agent.id) { mutableStateOf(false) }
    val focusManager = LocalFocusManager.current
    val keyboardController = LocalSoftwareKeyboardController.current
    LaunchedEffect(processPagerState) {
        var lastSettled = processPagerState.settledPage
        snapshotFlow { processPagerState.settledPage }.collect { page ->
            if (page != lastSettled) {
                lastSettled = page
                haptics.tick()
            }
            if (page == 1) {
                keyboardController?.hide()
                focusManager.clearFocus()
                windowsOpen = false
                closingId = ""
            }
        }
    }
    LaunchedEffect(processPagerState) {
        snapshotFlow {
            shouldDismissImeForProcessSwipe(
                isScrolling = processPagerState.isScrollInProgress,
                currentPage = processPagerState.currentPage,
                offsetFraction = processPagerState.currentPageOffsetFraction,
            )
        }.collect { dismiss ->
            if (dismiss) {
                keyboardController?.hide()
                focusManager.clearFocus()
            }
        }
    }
    fun openProcessDrawer() {
        keyboardController?.hide()
        focusManager.clearFocus()
        windowsOpen = false
        closingId = ""
        scope.launch {
            processPagerState.animateScrollToPage(1, animationSpec = processSnapSpec)
        }
    }
    fun closeProcessDrawer() {
        scope.launch {
            processPagerState.animateScrollToPage(0, animationSpec = processSnapSpec)
        }
    }
    LaunchedEffect(agent.id, serverConfigRevision) {
        WorkbenchApi.agentSummary(agent.id).onSuccess { onAgentUpdate(it) }
    }
    LaunchedEffect(windowsOpen) {
        if (windowsOpen) {
            refreshingSessions = true
            try {
                WorkbenchApi.agentSummary(agent.id).onSuccess { onAgentUpdate(it) }
            } finally {
                refreshingSessions = false
            }
        }
    }
    fun openSessionSheet() {
        keyboardController?.hide()
        focusManager.clearFocus()
        if (processPagerState.currentPage != 0) {
            closeProcessDrawer()
        }
        closingId = ""
        windowsOpen = true
    }
    fun openCreateDialog() {
        if (creating) return
        keyboardController?.hide()
        focusManager.clearFocus()
        createTitle = ""
        createError = ""
        windowsOpen = false
        closingId = ""
        createOpen = true
    }
    fun createSession(rawTitle: String = createTitle) {
        val title = rawTitle.trim()
        if (creating) return
        creating = true
        createError = ""
        scope.launch {
            try {
                WorkbenchApi.openWindow(agent.id, title).fold(
                    onSuccess = { next ->
                        onAgentUpdate(next)
                        val created = next.windows.lastOrNull()
                        if (created != null && !isMainSessionId(agent.id, created)) session = created
                        createOpen = false
                        createError = ""
                        settingsError = ""
                    },
                    onFailure = {
                        val msg = it.message ?: "新建会话失败"
                        createError = msg
                        if (!createOpen) settingsError = msg
                    },
                )
            } finally {
                creating = false
            }
        }
    }
    fun confirmClose(id: String) {
        scope.launch {
            WorkbenchApi.closeWindow(agent.id, id).fold(
                onSuccess = { next ->
                    onAgentUpdate(next)
                    if (session == id) session = mainSession(next)
                    closingId = ""
                    settingsError = ""
                },
                onFailure = { settingsError = it.message ?: "关闭会话失败" },
            )
        }
    }
    BackHandler(enabled = processDrawerOpen || windowsOpen) {
        if (windowsOpen) {
            windowsOpen = false
            closingId = ""
        } else {
            closeProcessDrawer()
        }
    }
    BoxWithConstraints(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.chat)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = { focusManager.clearFocus() },
            ),
    ) {
        val permanentProcessSidebar = maxWidth >= 840.dp
        val sessionSheetHeight = maxHeight * 0.72f
        val sidebarSteps = if (sending || (!sending && remoteRun?.sending == true)) {
            if (sending) liveSteps else remoteRun?.steps.orEmpty()
        } else {
            executionPanelSteps(transcript.map { it.steps }, completedSteps)
        }
        val activeSteps = if (sending) liveSteps else remoteRun?.steps.orEmpty()
        val processRuns = remember(
            transcript,
            completedSteps,
            activeSteps,
            effectiveSending,
            pending,
            sidebarSteps,
        ) {
            collectProcessRuns(
                transcript = transcript,
                completedSteps = completedSteps,
                liveSteps = activeSteps,
                sending = effectiveSending,
                pending = pending,
                fallbackSteps = sidebarSteps,
            )
        }

        Box(modifier = Modifier.fillMaxSize()) {
        @Composable
        fun ChatMainPane(paneModifier: Modifier) {
    Column(
        modifier = paneModifier
            .fillMaxHeight()
            .background(colors.chat),
    ) {
        val chatScrolled by remember {
            derivedStateOf { listState.firstVisibleItemIndex > 0 || listState.firstVisibleItemScrollOffset > 8 }
        }
            val visibleSessionCount = remember(agent) { visibleActiveSessionCount(agent) }
            val isCurrentMain = isMainSessionId(agent.id, session)
            PhoneBar(
            surface = colors.chat,
            bottomBorder = chatScrolled,
            navigation = {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.padding(end = 6.dp),
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(36.dp)
                            .clip(CircleShape)
                            .background(colors.muted.copy(alpha = 0.62f))
                            .bouncyClickable(pressedScale = 0.90f, onClick = onBack),
                    ) {
                        Icon(
                            imageVector = Icons.AutoMirrored.Filled.ArrowBack,
                            contentDescription = "返回名单",
                            tint = colors.foreground,
                            modifier = Modifier.size(18.dp),
                        )
                    }
                    Box {
                        Face(name = displayName(agent), seed = agent.id, size = 30.dp, fontSize = 12.sp)
                        PulsingStatusDot(
                            status = agent.status,
                            borderSurface = colors.chat,
                            size = 9.dp,
                            modifier = Modifier.align(Alignment.BottomEnd),
                        )
                    }
                }
            },
            title = displayName(agent),
            subtitle = if (isCurrentMain) {
                val roleSub = agentSubtitle(agent)
                when {
                    visibleSessionCount > 1 && roleSub.isNotBlank() -> "主会话 · $roleSub"
                    roleSub.isNotBlank() -> roleSub
                    else -> "主会话"
                }
            } else {
                sessionLabel(agent.id, session, agent.windowTitles)
            },
            onTitle = {
                haptics.tick()
                openSessionSheet()
            },
            actions = {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    val boardActiveCount = boardSnapshot?.counts?.let {
                        it.suspendedTotal + it.busyWindows
                    } ?: 0
                    WorkbenchBarIconButton(
                        iconRes = R.drawable.ic_lucide_list_tree,
                        contentDescription = if (boardActiveCount > 0) "任务看板 ($boardActiveCount)" else "任务看板",
                        active = boardActiveCount > 0,
                        badgeCount = boardActiveCount,
                        size = 34.dp,
                        iconSize = 16.dp,
                        onClick = {
                            haptics.tick()
                            boardDialogOpen = true
                            scope.launch {
                                reloadBoard()
                                reloadContextTelemetry()
                            }
                        },
                    )
                    WorkbenchBarIconButton(
                        iconRes = R.drawable.ic_lucide_message_square,
                        contentDescription = "打开会话列表",
                        badgeCount = if (visibleSessionCount > 1) visibleSessionCount else 0,
                        size = 34.dp,
                        iconSize = 15.5.dp,
                        onClick = {
                            haptics.tick()
                            openSessionSheet()
                        },
                    )
                    if (!permanentProcessSidebar) {
                        WorkbenchBarIconButton(
                            iconRes = R.drawable.ic_lucide_panel_right,
                            contentDescription = "打开执行过程",
                            active = effectiveSending || processDrawerOpen || browserBanner != null,
                            badgeDot = effectiveSending || browserBanner != null,
                            badgeDotColor = colors.statusRunning,
                            size = 34.dp,
                            iconSize = 16.dp,
                            onClick = {
                                haptics.tick()
                                openProcessDrawer()
                            },
                        )
                    }
                }
            },
        )
        val chatScrollNestedConnection = remember(listState, focusManager, keyboardController) {
            object : NestedScrollConnection {
                override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
                    val isUser = source == NestedScrollSource.UserInput
                    val canScroll = listState.canScrollBackward || listState.canScrollForward
                    if (shouldDetachFollowOnPreScroll(available.y, isUserInput = isUser, canScroll = canScroll)) {
                        followBottom = false
                        userDraggedTowardBottom[0] = false
                        if (currentImeVisible.value) {
                            keyboardController?.hide()
                            focusManager.clearFocus()
                        }
                    } else if (isUser && available.y < 0f) {
                        userDraggedTowardBottom[0] = true
                    }
                    return Offset.Zero
                }
            }
        }
        val scrollToBottomPillMode by remember(
            initialPositioned,
            followBottom,
            effectiveSending,
            hasUnreadReply,
            bottomSnapThresholdPx,
        ) {
            derivedStateOf {
                resolveScrollToBottomPillMode(
                    initialPositioned = initialPositioned,
                    followBottom = followBottom,
                    canScrollForward = listState.canScrollForward,
                    distanceToBottomPx = currentDistanceToBottomPx(),
                    streaming = effectiveSending,
                    hasUnreadReply = hasUnreadReply,
                    showThresholdPx = bottomSnapThresholdPx,
                )
            }
        }
        val onOpenProcessDrawer = remember(haptics, processPagerState) {
            {
                haptics.tick()
                openProcessDrawer()
            }
        }
        val onQuoteMessage = remember(haptics) { { raw: String -> quoteSnippet(raw) } }
        val isMainSession = session == mainSession(agent) || session == "main" || session.isBlank()
        ChatBoardPillStrip(
            board = boardSnapshot,
            agentId = agent.id,
            sessionId = session,
            isMainSession = isMainSession,
            telemetry = contextTelemetry,
            onOpen = {
                haptics.tick()
                boardDialogOpen = true
                scope.launch {
                    reloadBoard()
                    reloadContextTelemetry()
                }
            },
        )
        AnimatedVisibility(
            visible = browserBanner != null,
            enter = expandVertically(tween(180)) + fadeIn(tween(150)),
            exit = shrinkVertically(tween(140)) + fadeOut(tween(100)),
        ) {
            browserBanner?.let { ev ->
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(colors.brand.copy(alpha = 0.10f))
                        .bouncyClickable(pressedScale = 0.99f) {
                            haptics.tick()
                            browserInitialUrl = ev.url
                            browserOpen = true
                        }
                        .padding(horizontal = 12.dp, vertical = 6.dp),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_globe),
                        contentDescription = null,
                        tint = colors.brandBright,
                        modifier = Modifier.size(13.dp),
                    )
                    Text(
                        text = "浏览器已打开：${ev.title.ifBlank { ev.displayUrl.ifBlank { ev.url } }}",
                        color = colors.foreground,
                        fontSize = 11.5.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Text(
                        text = "查看",
                        color = colors.brandBright,
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(24.dp)
                            .clip(CircleShape)
                            .bouncyClickable(pressedScale = 0.88f) { browserBanner = null },
                    ) {
                        Icon(
                            imageVector = Icons.Filled.Close,
                            contentDescription = "关闭横幅",
                            tint = colors.mutedForeground,
                            modifier = Modifier.size(13.dp),
                        )
                    }
                }
            }
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f)
                .background(colors.chat),
        ) {
        LazyColumn(
            state = listState,
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 14.dp),
            verticalArrangement = Arrangement.spacedBy(15.dp),
            modifier = Modifier
                .fillMaxSize()
                .background(colors.chat)
                .nestedScroll(chatScrollNestedConnection),
        ) {
            if (hasMore || loadingEarlier) {
                item(key = "earlier-messages") {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.Center,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(999.dp))
                            .bouncyClickable(enabled = hasMore && !loadingEarlier, pressedScale = 0.96f) { loadEarlier() }
                            .padding(vertical = 8.dp),
                    ) {
                        if (loadingEarlier) {
                            CircularProgressIndicator(
                                color = colors.mutedForeground,
                                strokeWidth = 1.6.dp,
                                modifier = Modifier
                                    .padding(end = 6.dp)
                                    .size(13.dp),
                            )
                        }
                        Text(
                            text = if (loadingEarlier) "正在读取更早的消息…" else "加载更早的消息",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                        )
                    }
                }
            }
            if (loading && lines.isEmpty()) item { ShimmerSkeletonRows(count = 4, chatMode = true) }
            if (!loading && lines.isEmpty() && pending.isBlank()) {
                item(key = "chat-starter-empty") {
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 16.dp, vertical = 28.dp),
                    ) {
                        Face(
                            name = displayName(agent),
                            seed = agent.id,
                            size = 56.dp,
                            fontSize = 20.sp,
                        )
                        Text(
                            text = displayName(agent),
                            color = colors.foreground,
                            fontSize = 17.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        val roleDesc = agentSubtitle(agent).ifBlank { "智能体已待命" }
                        Text(
                            text = roleDesc,
                            color = colors.mutedForeground,
                            fontSize = 13.sp,
                            lineHeight = 19.sp,
                            textAlign = TextAlign.Center,
                        )
                        Text(
                            text = "挑选下方建议开场，或直接输入指令",
                            color = colors.extraMuted,
                            fontSize = 12.sp,
                            lineHeight = 17.sp,
                            textAlign = TextAlign.Center,
                        )
                        Spacer(modifier = Modifier.height(6.dp))
                        StarterPromptsColumn(
                            agent = agent,
                            onSelect = { prompt ->
                                haptics.tick()
                                starterFill = System.nanoTime() to prompt
                            },
                        )
                    }
                }
            }
            itemsIndexed(lines, key = { index, _ -> lineKeys[index] }) { index, line ->
                Box(
                    modifier = Modifier.animateItem(
                        fadeInSpec = tween(durationMillis = 160),
                        fadeOutSpec = tween(durationMillis = 120),
                        placementSpec = spring(
                            dampingRatio = Spring.DampingRatioNoBouncy,
                            stiffness = Spring.StiffnessMediumLow,
                        ),
                    ),
                ) {
                    ThreadLineView(
                        line = line,
                        previous = lines.getOrNull(index - 1),
                        onFork = onForkMessage,
                        onQuote = onQuoteMessage,
                        onLongPress = { selected ->
                            haptics.longPress()
                            actionSheetLine = selected
                        },
                        onOpenProcess = onOpenProcessDrawer,
                    )
                }
            }
            if (pending.isNotBlank()) {
                item(key = "pending-message") {
                    Box(modifier = Modifier.animateItem()) {
                        MessageBubble(
                            line = ThreadLine(
                                id = "pending",
                                side = MessageSide.Mine,
                                text = pending,
                                at = "",
                            ),
                        )
                    }
                }
            }
            if (effectiveSending || remoteRun != null) {
                if (liveAnswer.isNotBlank()) {
                    item(key = "live-answer") {
                        MessageBubble(
                            line = ThreadLine(
                                id = "live-answer",
                                side = MessageSide.Theirs,
                                text = liveAnswer,
                                at = "",
                            ),
                            streaming = true,
                        )
                    }
                }
            }
            if (effectiveSending) {
                item(key = "inline-live-capsule") {
                    Box(modifier = Modifier.animateItem()) {
                        InlineLiveTurnCapsule(
                            steps = activeSteps,
                            startedAtMs = activeRunStartedAtMs,
                            usageSummary = formatTurnUsageSummary(liveTurnUsage),
                            agentName = displayName(agent),
                            agentSeed = agent.id,
                            composing = liveAnswer.isNotBlank(),
                            onClick = {
                                haptics.tick()
                                openProcessDrawer()
                            },
                        )
                    }
                }
            }
            item(key = "chat-bottom-sentinel") {
                Spacer(modifier = Modifier.height(1.dp))
            }
        }
        val showScrollToBottom = scrollToBottomPillMode != ScrollToBottomPillMode.Hidden
        val isLatestReplyPill = scrollToBottomPillMode == ScrollToBottomPillMode.LatestReply
        val pillLabel = scrollToBottomPillLabel(scrollToBottomPillMode).ifBlank {
            if (effectiveSending || hasUnreadReply) "最新回复" else "回到底部"
        }
        androidx.compose.animation.AnimatedVisibility(
            visible = showScrollToBottom,
            enter = scaleIn(initialScale = 0.82f, animationSpec = spring(stiffness = Spring.StiffnessMedium)) +
                slideInVertically(tween(160)) { it / 2 } + fadeIn(tween(150)),
            exit = scaleOut(targetScale = 0.82f, animationSpec = tween(120)) + fadeOut(tween(120)),
            modifier = Modifier
                .align(Alignment.BottomEnd)
                .padding(end = 14.dp, bottom = 10.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp),
                modifier = Modifier
                    .height(34.dp)
                    .shadow(8.dp, CircleShape)
                    .clip(CircleShape)
                    .background(colors.popover.copy(alpha = 0.96f))
                    .border(
                        1.dp,
                        if (isLatestReplyPill) colors.statusRunning.copy(alpha = 0.48f) else colors.borderAccent,
                        CircleShape,
                    )
                    .bouncyClickable(pressedScale = 0.90f) {
                        haptics.tick()
                        followBottom = true
                        hasUnreadReply = false
                        userDraggedTowardBottom[0] = false
                        scope.launch {
                            val target = computeBottomSentinelIndex()
                            revealBottom(target, jump = false, animate = true)
                        }
                    }
                    .padding(horizontal = 12.dp),
            ) {
                if (isLatestReplyPill) {
                    val pulseTransition = rememberInfiniteTransition(label = "latest-reply-dot")
                    val pulseAlpha by pulseTransition.animateFloat(
                        initialValue = 0.36f,
                        targetValue = 1f,
                        animationSpec = infiniteRepeatable(
                            animation = tween(durationMillis = 850, easing = LinearEasing),
                            repeatMode = RepeatMode.Reverse,
                        ),
                        label = "latest-reply-dot-alpha",
                    )
                    val pulseScale by pulseTransition.animateFloat(
                        initialValue = 0.84f,
                        targetValue = 1.14f,
                        animationSpec = infiniteRepeatable(
                            animation = tween(durationMillis = 850, easing = LinearEasing),
                            repeatMode = RepeatMode.Reverse,
                        ),
                        label = "latest-reply-dot-scale",
                    )
                    Box(
                        modifier = Modifier
                            .size(6.dp)
                            .graphicsLayer {
                                alpha = pulseAlpha
                                scaleX = pulseScale
                                scaleY = pulseScale
                            }
                            .clip(CircleShape)
                            .background(colors.statusRunning),
                    )
                }
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_arrow_down),
                    contentDescription = pillLabel,
                    tint = if (isLatestReplyPill) colors.statusRunning else colors.mutedForeground,
                    modifier = Modifier.size(14.dp),
                )
                Text(
                    text = pillLabel,
                    color = if (isLatestReplyPill) colors.statusRunning else colors.foreground,
                    fontSize = 12.sp,
                    fontWeight = if (isLatestReplyPill) FontWeight.Medium else FontWeight.Normal,
                    maxLines = 1,
                )
            }
        }
        }
        AnimatedVisibility(
            visible = error.isNotBlank(),
            enter = expandVertically(tween(160)) + fadeIn(tween(140)),
            exit = shrinkVertically(tween(130)) + fadeOut(tween(100)),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 12.dp, vertical = 4.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(colors.destructive.copy(alpha = 0.12f))
                    .border(1.dp, colors.destructive.copy(alpha = 0.35f), RoundedCornerShape(12.dp))
                    .padding(horizontal = 12.dp, vertical = 8.dp),
            ) {
                Text(
                    text = error,
                    color = colors.destructive,
                    fontSize = 12.5.sp,
                    modifier = Modifier.weight(1f),
                )
                if (lastFailedMessage.isNotBlank()) {
                    Text(
                        text = "重试",
                        color = colors.destructive,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.SemiBold,
                        modifier = Modifier
                            .clip(RoundedCornerShape(7.dp))
                            .background(colors.destructive.copy(alpha = 0.16f))
                            .bouncyClickable(pressedScale = 0.94f) {
                                val retryMsg = lastFailedMessage
                                updateSessionTurn(session) { it.copy(error = "") }
                                send(retryMsg)
                            }
                            .padding(horizontal = 9.dp, vertical = 4.dp),
                    )
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(22.dp)
                        .clip(CircleShape)
                        .bouncyClickable(pressedScale = 0.90f) {
                            updateSessionTurn(session) { it.copy(error = "") }
                        },
                ) {
                    Icon(
                        imageVector = Icons.Filled.Close,
                        contentDescription = "关闭错误提示",
                        tint = colors.destructive,
                        modifier = Modifier.size(13.dp),
                    )
                }
            }
        }
        AnimatedVisibility(
            visible = pendingApprovals.isNotEmpty(),
            enter = expandVertically(tween(180)) + fadeIn(tween(150)),
            exit = shrinkVertically(tween(140)) + fadeOut(tween(100)),
        ) {
            ChatApprovalCardStack(
                approvals = pendingApprovals,
                onChanged = { scope.launch { reloadApprovals() } },
            )
        }
        AnimatedVisibility(
            visible = pendingChoices.isNotEmpty(),
            enter = expandVertically(tween(180)) + fadeIn(tween(150)),
            exit = shrinkVertically(tween(140)) + fadeOut(tween(100)),
        ) {
            ChatChoiceCardStack(
                cards = pendingChoices,
                onChanged = { scope.launch { reloadChoices() } },
            )
        }
        ChatComposer(
            agentId = agent.id,
            sessionId = session,
            name = displayName(agent),
            ready = true,
            sending = effectiveSending,
            model = agent.model.ifBlank { models.firstOrNull().orEmpty() },
            models = models,
            apiProviders = apiProviders,
            effort = agent.reasoningEffort,
            securityMode = securityMode,
            coordinator = agent.coordinatorEnabled,
            agentDeviceId = agent.deviceId,
            workClients = workClients,
            acpDevice = currentAcpDevice,
            acpAgent = agent.windowAcpAgents[session].orEmpty(),
            acpMode = agent.windowAcpModes[session].orEmpty(),
            acpModel = agent.windowAcpModels[session].orEmpty(),
            localAcpAgents = localAcpAgents,
            acpAgents = acpAgents,
            acpProbing = currentWindowAcp.isNotBlank() && probingAcpAgent == currentWindowAcp,
            lastAcpProvider = lastAcpProvider,
            acpDisabled = session == "auto:coordinator",
            notice = settingsError,
            quotedReply = quotedReply,
            onClearQuote = { quotedReply = "" },
            incomingPrefill = incomingPrefill,
            onIncomingPrefillConsumed = onIncomingPrefillConsumed,
            starterFill = starterFill,
            onStarterFillConsumed = { starterFill = null },
            onSend = ::send,
            onStop = ::stop,
            onModel = ::saveModel,
            onEffort = ::saveReasoning,
            onSecurityMode = ::saveSecurityMode,
            onCoordinator = ::toggleCoordinator,
            onAcpAgent = ::saveWindowAcp,
            onAcpMode = ::saveWindowAcpMode,
            onAcpModel = ::saveWindowAcpModel,
            onRefreshAcp = { provider, dev -> probeAcpModels(provider, refresh = true, explicitDevice = dev) },
            onVoiceTurnCompleted = { scope.launch { reloadJournal() } },
            onSlashCommand = { parsed ->
                when (parsed.spec.id) {
                    "model" -> {
                        // handled via composer or trigger
                    }
                    "new" -> {
                        if (parsed.arg.isNotBlank()) {
                            val titleArg = parsed.arg.take(48)
                            createTitle = titleArg
                            createSession(titleArg)
                        } else {
                            openCreateDialog()
                        }
                    }
                    "mode" -> {
                        val nextMode = when (parsed.arg.lowercase(Locale.ROOT)) {
                            "read_only", "ro" -> "read_only"
                            "workspace_write", "write" -> "workspace_write"
                            "danger_full_access", "full", "danger" -> "danger_full_access"
                            else -> when (securityMode) {
                                "read_only" -> "workspace_write"
                                "workspace_write" -> "danger_full_access"
                                else -> "read_only"
                            }
                        }
                        saveSecurityMode(nextMode)
                    }
                    "stop" -> stop()
                    "palette", "agents" -> onOpenCommandPalette()
                    "contacts" -> onNavigateSection(WorkbenchSection.Contacts)
                    "plugins" -> onOpenCapabilities()
                    "settings" -> onNavigateSection(WorkbenchSection.Settings)
                    "help" -> settingsError = "可用斜杠命令：/model · /new · /mode · /stop · /palette · /plugins · /contacts · /settings"
                }
            },
        )
        }
        }

        if (permanentProcessSidebar) {
            Row(modifier = Modifier.fillMaxSize()) {
                ChatMainPane(paneModifier = Modifier.weight(1f))
                ExecutionProcessPanel(
                    runs = processRuns,
                    sending = effectiveSending,
                    onClose = null,
                    drawerMode = false,
                    hasBrowserActivity = browserBanner != null,
                    onOpenBrowser = { browserOpen = true },
                    headerContent = {
                        KernelTelemetryCard(
                            agentId = agent.id,
                            sessionId = session,
                            live = effectiveSending,
                            active = true,
                        )
                    },
                    modifier = Modifier
                        .fillMaxHeight()
                        .width(360.dp),
                )
            }
        } else {
            val pagerFling = PagerDefaults.flingBehavior(
                state = processPagerState,
                pagerSnapDistance = PagerSnapDistance.atMost(1),
                snapPositionalThreshold = 0.28f,
                snapAnimationSpec = processSnapSpec,
            )
            HorizontalPager(
                state = processPagerState,
                userScrollEnabled = !windowsOpen && !boardDialogOpen && !browserOpen && !createOpen && actionSheetLine == null,
                beyondViewportPageCount = 1,
                flingBehavior = pagerFling,
                modifier = Modifier.fillMaxSize(),
            ) { page ->
                if (page == 0) {
                    ChatMainPane(
                        paneModifier = Modifier
                            .fillMaxSize()
                            .drawWithContent {
                                drawContent()
                                val dimAlpha = computeProcessDrawerScrimAlpha(processProgress)
                                if (dimAlpha > 0.001f) {
                                    drawRect(Color.Black.copy(alpha = dimAlpha))
                                }
                            },
                    )
                } else {
                    ExecutionProcessPanel(
                        runs = processRuns,
                        sending = effectiveSending,
                        onClose = ::closeProcessDrawer,
                        drawerMode = true,
                        hasBrowserActivity = browserBanner != null,
                        onOpenBrowser = { browserOpen = true },
                        headerContent = {
                            KernelTelemetryCard(
                                agentId = agent.id,
                                sessionId = session,
                                live = effectiveSending,
                                active = processProgress > 0.01f,
                            )
                        },
                        modifier = Modifier.fillMaxSize(),
                    )
                }
            }
        }

        AnimatedVisibility(
            visible = windowsOpen,
            enter = fadeIn(animationSpec = tween(durationMillis = 180)),
            exit = fadeOut(animationSpec = tween(durationMillis = 120)),
            modifier = Modifier.fillMaxSize(),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(Color.Black.copy(alpha = 0.5f))
                    .pointerInput(Unit) {
                        detectTapGestures {
                            windowsOpen = false
                            closingId = ""
                        }
                    },
            )
        }
        AnimatedVisibility(
            visible = windowsOpen,
            enter = slideInVertically(animationSpec = spring(stiffness = Spring.StiffnessMediumLow)) { it },
            exit = slideOutVertically(animationSpec = spring(stiffness = Spring.StiffnessMediumLow)) { it },
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .fillMaxWidth()
                .animateContentSize(
                    animationSpec = spring(
                        dampingRatio = Spring.DampingRatioNoBouncy,
                        stiffness = Spring.StiffnessMediumLow,
                    ),
                ),
        ) {
            SessionSheet(
                agentId = agent.id,
                windows = windows,
                titles = agent.windowTitles,
                statuses = agent.windowStatuses,
                meta = agent.windowMeta,
                session = session,
                closing = closingId,
                refreshing = refreshingSessions,
                creatingDisabled = creating,
                maxHeight = sessionSheetHeight,
                onDismiss = {
                    windowsOpen = false
                    closingId = ""
                },
                onSelect = { id ->
                    session = id
                    windowsOpen = false
                    closingId = ""
                },
                onAskClose = { closingId = it },
                onCancelClose = { closingId = "" },
                onConfirmClose = ::confirmClose,
                onCreate = ::openCreateDialog,
            )
        }
        if (createOpen) {
            NewSessionDialog(
                title = createTitle,
                creating = creating,
                error = createError,
                onTitle = {
                    createTitle = it.take(48)
                    if (createError.isNotEmpty()) createError = ""
                },
                onDismiss = { if (!creating) createOpen = false },
                onCreate = { createSession() },
            )
        }
        if (boardDialogOpen) {
            val isMainWin = session == mainSession(agent) || session == "main" || session.isBlank()
            ChatBoardDialog(
                agentId = agent.id,
                sessionId = session,
                isMainSession = isMainWin,
                board = boardSnapshot,
                telemetry = contextTelemetry,
                onRefresh = {
                    scope.launch {
                        reloadBoard()
                        reloadContextTelemetry()
                    }
                },
                onCancelSchedule = { scheduleId ->
                    scope.launch {
                        WorkbenchApi.cancelSchedule(scheduleId).onSuccess { reloadBoard() }
                    }
                },
                onOpenWindow = { targetAgentId, targetSessionId ->
                    boardDialogOpen = false
                    if (targetAgentId == agent.id) {
                        session = targetSessionId
                    } else {
                        onOpenAgentSession(targetAgentId, targetSessionId)
                    }
                },
                onDismiss = { boardDialogOpen = false },
            )
        }
        if (browserOpen) {
            WorkbenchBrowserSheet(
                context = context,
                initialUrl = browserInitialUrl,
                onInsertToChat = { snippet ->
                    starterFill = System.nanoTime() to snippet
                    browserOpen = false
                    closeProcessDrawer()
                },
                onDismiss = { browserOpen = false },
            )
        }
        val actionTarget = actionSheetLine
        if (actionTarget != null) {
            val copyText = rememberCopyTextAction()
            MessageActionSheetDialog(
                line = actionTarget,
                onDismiss = { actionSheetLine = null },
                onCopyRaw = {
                    copyText(actionTarget.text)
                    haptics.confirm()
                    actionSheetLine = null
                },
                onCopyPlain = {
                    copyText(plainText(actionTarget.text))
                    haptics.confirm()
                    actionSheetLine = null
                },
                onQuote = {
                    quoteSnippet(actionTarget.text)
                    actionSheetLine = null
                },
                onShare = {
                    val shareText = plainText(actionTarget.text).ifBlank { actionTarget.text }
                    val intent = Intent(Intent.ACTION_SEND).apply {
                        type = "text/plain"
                        putExtra(Intent.EXTRA_TEXT, shareText)
                    }
                    runCatching {
                        context.startActivity(Intent.createChooser(intent, "分享消息"))
                    }
                    actionSheetLine = null
                },
                onFork = if (
                    actionTarget.side == MessageSide.Theirs &&
                    actionTarget.id.isNotBlank() &&
                    actionTarget.id != "live-answer"
                ) {
                    {
                        forkMessage(actionTarget.id)
                        actionSheetLine = null
                    }
                } else {
                    null
                },
            )
        }
    }
}
}

@Composable
private fun StarterPromptsColumn(
    agent: AgentSummary,
    onSelect: (String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val roleLower = "${agent.id} ${agent.role} ${agent.name}".lowercase(Locale.getDefault())
    val prompts = remember(agent.id, agent.role, agent.coordinatorEnabled) {
        when {
            agent.id == "intelligence-hub" || agent.coordinatorEnabled || roleLower.contains("协调") || roleLower.contains("中枢") -> listOf(
                "总结活跃项目进度" to "总结所有活跃项目与团队成员的当前进度",
                "梳理今日最高优先级" to "列出今天最高优先级的待办事项与阻塞点",
                "排查未关闭问题单" to "检查近期未关闭的问题单并给出排查建议",
            )
            roleLower.contains("程序") || roleLower.contains("开发") || roleLower.contains("工程") ||
                roleLower.contains("coder") || roleLower.contains("programmer") -> listOf(
                "审查近期改动风险" to "检查最近修改的文件并总结潜在风险或待办",
                "检查构建与测试状态" to "帮我审查当前仓库构建与单元测试健康状态",
                "定位核心异常原因" to "定位并分析最近报错日志中的核心异常",
            )
            else -> listOf(
                "了解职责与能力边界" to "介绍一下你的职责与当前可调用的工具能力",
                "规划今日待办清单" to "整理一份今日工作待办清单并划分优先级",
                "提炼工作区关键文档" to "阅读工作区核心文档并为我总结关键要点",
            )
        }
    }
    Column(
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .fillMaxWidth()
            .widthIn(max = 360.dp),
    ) {
        prompts.forEach { (title, prompt) ->
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .background(colors.card)
                    .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                    .bouncyClickable(pressedScale = 0.98f) { onSelect(prompt) }
                    .padding(horizontal = 13.dp, vertical = 10.dp),
            ) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                    modifier = Modifier.weight(1f),
                ) {
                    Text(
                        text = title,
                        color = colors.foreground,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    Text(
                        text = prompt,
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_arrow_up),
                    contentDescription = null,
                    tint = colors.mutedForeground,
                    modifier = Modifier
                        .padding(start = 8.dp)
                        .size(14.dp)
                        .graphicsLayer { rotationZ = 45f },
                )
            }
        }
    }
}

@Composable
private fun ThreadLineView(
    line: ThreadLine,
    previous: ThreadLine?,
    onFork: (String) -> Unit,
    onQuote: ((String) -> Unit)? = null,
    onLongPress: ((ThreadLine) -> Unit)? = null,
    onOpenProcess: (() -> Unit)? = null,
) {
    val colors = LocalWorkbenchColors.current
    val stamp = stampBetween(previous, line)
    Column(
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        if (stamp.isNotBlank()) {
            Text(
                text = stamp,
                color = colors.extraMuted,
                fontSize = 11.sp,
                lineHeight = 14.sp,
                modifier = Modifier
                    .align(Alignment.CenterHorizontally)
                    .padding(vertical = 4.dp),
            )
        }
        if (line.side == MessageSide.Note && line.text.isNotBlank()) {
            when {
                line.compaction -> CompactionDivider(text = line.text)
                line.wakeLabel.isNotBlank() -> InternalWakeDivider(
                    label = line.wakeLabel,
                    text = line.text,
                )
                else -> Text(
                    text = line.text,
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    lineHeight = 18.sp,
                    modifier = Modifier.align(Alignment.CenterHorizontally),
                )
            }
        }
        if (line.side == MessageSide.Note && line.text.isBlank() && line.steps.isNotEmpty() && onOpenProcess != null) {
            CompletedTurnStepsPill(
                steps = line.steps,
                onClick = onOpenProcess,
            )
        }
        if (line.side != MessageSide.Note) {
            MessageBubble(
                line = line,
                onFork = if (line.side == MessageSide.Theirs) onFork else null,
                onQuote = onQuote,
                onLongPress = onLongPress,
                onOpenProcess = if (line.side == MessageSide.Theirs) onOpenProcess else null,
            )
        }
    }
}

@Composable
private fun CompactionDivider(text: String) {
    val trimmed = text.trim()
    val hasDetail = trimmed.isNotEmpty() && trimmed != "已压缩较早的对话。"
    val label = compactionBadgeLabel(trimmed)
    DividerReceiptPanel(
        label = label,
        actionCollapsed = "查看说明",
        actionExpanded = "收起说明",
        body = if (hasDetail) trimmed else "",
    )
}

@Composable
private fun InternalWakeDivider(label: String, text: String) {
    DividerReceiptPanel(
        label = label,
        actionCollapsed = "查看内容",
        actionExpanded = "收起内容",
        body = text.trim(),
    )
}

@Composable
private fun DividerReceiptPanel(
    label: String,
    actionCollapsed: String,
    actionExpanded: String,
    body: String,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()
    var expanded by remember(label, body) { mutableStateOf(false) }
    var copied by remember(body) { mutableStateOf(false) }
    val chevronRotation by animateFloatAsState(
        targetValue = if (expanded) 180f else 0f,
        animationSpec = tween(durationMillis = 180),
        label = "divider-chevron-rotation",
    )

    LaunchedEffect(copied) {
        if (copied) {
            delay(1200)
            copied = false
        }
    }

    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .fillMaxWidth()
            .animateContentSize(
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            )
            .padding(vertical = 2.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Box(
                modifier = Modifier
                    .weight(1f)
                    .height(1.dp)
                    .background(colors.border.copy(alpha = 0.6f)),
            )
            if (body.isBlank()) {
                Text(
                    text = label,
                    color = colors.mutedForeground,
                    fontSize = 11.sp,
                    lineHeight = 14.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.muted.copy(alpha = 0.35f))
                        .border(1.dp, colors.border.copy(alpha = 0.6f), RoundedCornerShape(999.dp))
                        .padding(horizontal = 10.dp, vertical = 3.dp),
                )
            } else {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.card.copy(alpha = 0.85f))
                        .border(1.dp, colors.border.copy(alpha = 0.8f), RoundedCornerShape(999.dp))
                        .clickable {
                            haptics.tick()
                            expanded = !expanded
                        }
                        .padding(horizontal = 10.dp, vertical = 4.dp),
                ) {
                    Text(
                        text = label,
                        color = colors.mutedForeground,
                        fontSize = 11.sp,
                        lineHeight = 14.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    Text(
                        text = "·",
                        color = colors.mutedForeground.copy(alpha = 0.5f),
                        fontSize = 11.sp,
                        maxLines = 1,
                        softWrap = false,
                    )
                    Text(
                        text = if (expanded) actionExpanded else actionCollapsed,
                        color = colors.mutedForeground,
                        fontSize = 11.sp,
                        lineHeight = 14.sp,
                        maxLines = 1,
                        softWrap = false,
                    )
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_chevron_down),
                        contentDescription = null,
                        tint = colors.mutedForeground,
                        modifier = Modifier
                            .size(12.dp)
                            .graphicsLayer { rotationZ = chevronRotation },
                    )
                }
            }
            Box(
                modifier = Modifier
                    .weight(1f)
                    .height(1.dp)
                    .background(colors.border.copy(alpha = 0.6f)),
            )
        }
        AnimatedVisibility(
            visible = expanded && body.isNotBlank(),
            enter = expandVertically(tween(180)) + fadeIn(tween(150)),
            exit = shrinkVertically(tween(140)) + fadeOut(tween(110)),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .background(colors.card.copy(alpha = 0.7f))
                    .border(1.dp, colors.border, RoundedCornerShape(12.dp)),
            ) {
                MarkdownText(
                    text = body,
                    color = colors.foreground.copy(alpha = 0.9f),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(start = 12.dp, top = 10.dp, end = 40.dp, bottom = 10.dp),
                )
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .padding(top = 6.dp, end = 6.dp)
                        .size(28.dp)
                        .clip(RoundedCornerShape(6.dp))
                        .clickable {
                            haptics.tick()
                            copyText(body)
                            copied = true
                        },
                ) {
                    if (copied) {
                        Icon(
                            imageVector = Icons.Filled.Check,
                            contentDescription = "已复制回执内容",
                            tint = colors.statusOnline,
                            modifier = Modifier.size(13.dp),
                        )
                    } else {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_copy),
                            contentDescription = "复制回执内容",
                            tint = colors.mutedForeground,
                            modifier = Modifier.size(13.dp),
                        )
                    }
                }
            }
        }
    }
}

@Composable
internal fun rememberCopyTextAction(): (String) -> Unit {
    val clipboard = LocalClipboard.current
    val scope = rememberCoroutineScope()
    return { value ->
        scope.launch {
            clipboard.setClipEntry(ClipEntry(ClipData.newPlainText("astmora", value)))
        }
    }
}

@Composable
private fun SessionSheet(
    agentId: String,
    windows: List<String>,
    titles: Map<String, String>,
    statuses: Map<String, String>,
    meta: Map<String, SessionWindowMeta>,
    session: String,
    closing: String,
    refreshing: Boolean = false,
    creatingDisabled: Boolean,
    maxHeight: Dp,
    onDismiss: () -> Unit = {},
    onSelect: (String) -> Unit,
    onAskClose: (String) -> Unit,
    onCancelClose: () -> Unit = {},
    onConfirmClose: (String) -> Unit,
    onCreate: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val partition = remember(agentId, windows, titles, statuses, meta, session) {
        partitionAndroidSessionWindows(
            agentId = agentId,
            windows = windows,
            titles = titles,
            statuses = statuses,
            meta = meta,
            activeSessionId = session,
        )
    }
    var systemExpanded by remember(agentId, session) { mutableStateOf(session in partition.systemSessions) }
    var groupExpanded by remember(agentId, session) { mutableStateOf(session in partition.groupSessions) }
    var retiredExpanded by remember(agentId, session) { mutableStateOf(session in partition.retiredSessions) }
    val activeTotalCount = partition.userSessions.size + partition.systemSessions.size + partition.groupSessions.size
    var dragOffsetY by remember { mutableFloatStateOf(0f) }
    val animatedOffsetY by animateFloatAsState(
        targetValue = dragOffsetY,
        animationSpec = spring(stiffness = Spring.StiffnessMediumLow),
        label = "session-sheet-drag",
    )

    @Composable
    fun renderSessionItem(id: String) {
        val label = sessionLabel(agentId, id, titles)
        val itemMeta = meta[id]
        val running = statuses[id] == "running" || itemMeta?.status == "running"
        val badge = sessionBadge(agentId, id, label, itemMeta)
        val metaSub = sessionMetaSubtitle(itemMeta, running)
        SessionRow(
            label = label,
            badge = badge,
            metaSubtitle = metaSub,
            selected = id == session,
            running = running,
            closable = !isMainSessionId(agentId, id) && !isHubMindSessionId(id),
            closing = closing == id,
            onSelect = { onSelect(id) },
            onAskClose = { onAskClose(id) },
            onCancelClose = onCancelClose,
            onConfirmClose = { onConfirmClose(id) },
        )
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .offset { IntOffset(0, animatedOffsetY.roundToInt().coerceAtLeast(0)) }
            .heightIn(max = maxHeight)
            .clip(RoundedCornerShape(topStart = 24.dp, topEnd = 24.dp))
            .background(colors.popover)
            .border(
                0.75.dp,
                colors.borderAccent.copy(alpha = 0.6f),
                RoundedCornerShape(topStart = 24.dp, topEnd = 24.dp),
            )
            .navigationBarsPadding()
            .pointerInput(Unit) { detectTapGestures { } },
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .pointerInput(onDismiss) {
                    detectVerticalDragGestures(
                        onDragEnd = {
                            if (dragOffsetY > 140f) {
                                haptics.tick()
                                dragOffsetY = 0f
                                onDismiss()
                            } else {
                                dragOffsetY = 0f
                            }
                        },
                        onDragCancel = { dragOffsetY = 0f },
                        onVerticalDrag = { _, dragAmount ->
                            dragOffsetY = (dragOffsetY + dragAmount).coerceAtLeast(0f)
                        },
                    )
                },
        ) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 8.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(width = 36.dp, height = 4.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.mutedForeground.copy(alpha = 0.4f)),
                )
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(start = 20.dp, top = 8.dp, end = 20.dp, bottom = 8.dp),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.weight(1f),
                ) {
                    Text(
                        text = "会话列表",
                        color = colors.foreground,
                        fontSize = 16.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    if (activeTotalCount > 0) {
                        Text(
                            text = "$activeTotalCount",
                            color = colors.mutedForeground,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(colors.muted)
                                .padding(horizontal = 7.dp, vertical = 2.dp),
                        )
                    }
                    if (refreshing) {
                        CircularProgressIndicator(
                            color = colors.brandBright,
                            strokeWidth = 1.6.dp,
                            modifier = Modifier.size(12.dp),
                        )
                    }
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.brand.copy(alpha = 0.14f))
                        .bouncyClickable(enabled = !creatingDisabled, pressedScale = 0.94f) {
                            haptics.tick()
                            onCreate()
                        }
                        .padding(horizontal = 10.dp, vertical = 6.dp),
                ) {
                    Icon(
                        imageVector = Icons.Filled.Add,
                        contentDescription = null,
                        tint = colors.brandBright.copy(alpha = if (creatingDisabled) 0.4f else 1f),
                        modifier = Modifier.size(14.dp),
                    )
                    Text(
                        text = "新建",
                        color = colors.brandBright.copy(alpha = if (creatingDisabled) 0.4f else 1f),
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
        }
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f, fill = false)
                .verticalScroll(rememberScrollState())
                .padding(start = 8.dp, end = 8.dp, bottom = 8.dp),
        ) {
            if (partition.userSessions.isNotEmpty()) {
                Text(
                    text = "对话会话",
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    modifier = Modifier.padding(start = 12.dp, top = 4.dp, end = 12.dp, bottom = 4.dp),
                )
                partition.userSessions.forEach { id -> renderSessionItem(id) }
            }
            if (partition.systemSessions.isNotEmpty()) {
                SessionGroupHeader(
                    title = "系统与常驻窗口（${partition.systemSessions.size}）",
                    expanded = systemExpanded,
                    onToggle = {
                        haptics.tick()
                        systemExpanded = !systemExpanded
                    },
                )
                AnimatedVisibility(visible = systemExpanded) {
                    Column {
                        partition.systemSessions.forEach { id -> renderSessionItem(id) }
                    }
                }
            }
            if (partition.groupSessions.isNotEmpty()) {
                SessionGroupHeader(
                    title = "群聊窗口（${partition.groupSessions.size}）",
                    expanded = groupExpanded,
                    onToggle = {
                        haptics.tick()
                        groupExpanded = !groupExpanded
                    },
                )
                AnimatedVisibility(visible = groupExpanded) {
                    Column {
                        partition.groupSessions.forEach { id -> renderSessionItem(id) }
                    }
                }
            }
            if (partition.retiredSessions.isNotEmpty()) {
                SessionGroupHeader(
                    title = "已归档会话（${partition.retiredSessions.size}）",
                    expanded = retiredExpanded,
                    onToggle = {
                        haptics.tick()
                        retiredExpanded = !retiredExpanded
                    },
                )
                AnimatedVisibility(visible = retiredExpanded) {
                    Column {
                        partition.retiredSessions.forEach { id -> renderSessionItem(id) }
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
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 20.dp, vertical = 12.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.Center,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(40.dp)
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.brand.copy(alpha = if (creatingDisabled) 0.4f else 1f))
                    .bouncyClickable(enabled = !creatingDisabled, pressedScale = 0.97f, onClick = onCreate)
                    .padding(horizontal = 12.dp),
            ) {
                Icon(
                    imageVector = Icons.Filled.Add,
                    contentDescription = null,
                    tint = colors.onBrand,
                    modifier = Modifier.size(16.dp),
                )
                Spacer(modifier = Modifier.width(8.dp))
                Text(
                    text = "新建会话",
                    color = colors.onBrand,
                    fontSize = 14.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
        }
    }
}

@Composable
private fun SessionGroupHeader(
    title: String,
    expanded: Boolean,
    onToggle: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .fillMaxWidth()
            .padding(top = 6.dp)
            .clip(RoundedCornerShape(8.dp))
            .clickable(onClick = onToggle)
            .padding(horizontal = 12.dp, vertical = 7.dp),
    ) {
        Icon(
            painter = painterResource(
                if (expanded) R.drawable.ic_lucide_chevron_down else R.drawable.ic_lucide_chevron_right,
            ),
            contentDescription = null,
            tint = colors.mutedForeground,
            modifier = Modifier.size(13.dp),
        )
        Text(
            text = title,
            color = colors.mutedForeground,
            fontSize = 12.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

@Composable
private fun SessionRow(
    label: String,
    badge: String? = null,
    metaSubtitle: String = "",
    selected: Boolean,
    running: Boolean,
    closable: Boolean,
    closing: Boolean,
    onSelect: () -> Unit,
    onAskClose: () -> Unit,
    onCancelClose: () -> Unit = {},
    onConfirmClose: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier
                .weight(1f)
                .clip(RoundedCornerShape(8.dp))
                .background(if (selected) colors.accent else Color.Transparent)
                .clickable(onClick = onSelect)
                .padding(horizontal = 12.dp, vertical = 8.dp),
        ) {
            if (running) {
                CircularProgressIndicator(
                    color = colors.statusRunning,
                    strokeWidth = 1.6.dp,
                    modifier = Modifier.size(14.dp),
                )
            }
            Column(
                verticalArrangement = Arrangement.spacedBy(2.dp),
                modifier = Modifier.weight(1f),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = label,
                        color = colors.foreground,
                        fontSize = 14.sp,
                        lineHeight = 19.sp,
                        fontWeight = if (selected) FontWeight.Medium else FontWeight.Normal,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    if (!badge.isNullOrBlank()) {
                        val brandTone = badge == "默认" || badge == "常驻脑"
                        Text(
                            text = badge,
                            color = if (brandTone) colors.brandBright else colors.mutedForeground,
                            fontSize = 10.sp,
                            lineHeight = 12.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(
                                    if (brandTone) colors.brand.copy(alpha = 0.14f) else colors.muted,
                                )
                                .padding(horizontal = 6.dp, vertical = 2.dp),
                        )
                    }
                }
                if (metaSubtitle.isNotBlank()) {
                    Text(
                        text = metaSubtitle,
                        color = if (running) colors.statusRunning else colors.mutedForeground,
                        fontSize = 11.5.sp,
                        lineHeight = 15.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            if (selected) {
                Icon(
                    imageVector = Icons.Filled.Check,
                    contentDescription = "当前会话",
                    tint = colors.brandBright,
                    modifier = Modifier.size(16.dp),
                )
            }
        }
        if (closable) {
            AnimatedContent(
                targetState = closing,
                transitionSpec = { fadeIn(tween(150)) togetherWith fadeOut(tween(110)) },
                label = "session-close-morph",
            ) { confirming ->
                if (confirming) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Text(
                            text = "取消",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                            maxLines = 1,
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .clickable {
                                    haptics.tick()
                                    onCancelClose()
                                }
                                .padding(horizontal = 8.dp, vertical = 8.dp),
                        )
                        Text(
                            text = "确认关闭",
                            color = colors.destructive,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                            maxLines = 1,
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .background(colors.destructive.copy(alpha = 0.12f))
                                .clickable {
                                    haptics.reject()
                                    onConfirmClose()
                                }
                                .padding(horizontal = 8.dp, vertical = 8.dp),
                        )
                    }
                } else {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(36.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .clickable {
                                haptics.tick()
                                onAskClose()
                            },
                    ) {
                        Icon(
                            imageVector = Icons.Filled.Close,
                            contentDescription = "关闭 $label",
                            tint = colors.mutedForeground,
                            modifier = Modifier.size(16.dp),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun NewSessionDialog(
    title: String,
    creating: Boolean,
    error: String = "",
    onTitle: (String) -> Unit,
    onDismiss: () -> Unit,
    onCreate: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val focusRequester = remember { FocusRequester() }
    LaunchedEffect(Unit) {
        runCatching { focusRequester.requestFocus() }
    }
    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            modifier = Modifier
                .padding(horizontal = 24.dp)
                .widthIn(max = 384.dp)
                .fillMaxWidth()
                .clip(RoundedCornerShape(16.dp))
                .background(colors.background)
                .border(1.dp, colors.borderAccent, RoundedCornerShape(16.dp))
                .padding(24.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(
                    text = "新建会话",
                    color = colors.foreground,
                    fontSize = 16.sp,
                    fontWeight = FontWeight.Medium,
                )
                Text(
                    text = "可填写标题，或留空直接新建（发送首条消息时自动命名）。",
                    color = colors.mutedForeground,
                    fontSize = 13.sp,
                )
            }
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                BasicTextField(
                    value = title,
                    onValueChange = onTitle,
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                    keyboardActions = KeyboardActions(
                        onDone = {
                            if (!creating) onCreate()
                        },
                    ),
                    textStyle = TextStyle(color = colors.foreground, fontSize = 14.sp),
                    cursorBrush = SolidColor(colors.brandBright),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(40.dp)
                        .focusRequester(focusRequester)
                        .clip(RoundedCornerShape(8.dp))
                        .border(1.dp, colors.input, RoundedCornerShape(8.dp))
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                    decorationBox = { inner ->
                        Box {
                            if (title.isBlank()) {
                                Text("会话标题（选填）", color = colors.mutedForeground, fontSize = 14.sp)
                            }
                            inner()
                        }
                    },
                )
                if (error.isNotBlank()) {
                    Text(
                        text = error,
                        color = colors.destructive,
                        fontSize = 12.sp,
                    )
                }
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(36.dp)
                        .widthIn(min = 80.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .border(1.dp, colors.border, RoundedCornerShape(8.dp))
                        .clickable(enabled = !creating, onClick = onDismiss)
                        .padding(horizontal = 12.dp),
                ) {
                    Text("取消", color = colors.foreground, fontSize = 14.sp, fontWeight = FontWeight.Medium)
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(36.dp)
                        .widthIn(min = 84.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.brand.copy(alpha = if (creating) 0.4f else 1f))
                        .bouncyClickable(enabled = !creating, pressedScale = 0.96f, onClick = onCreate)
                        .padding(horizontal = 12.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        if (creating) {
                            CircularProgressIndicator(
                                color = colors.onBrand,
                                strokeWidth = 1.8.dp,
                                modifier = Modifier.size(14.dp),
                            )
                        }
                        Text(
                            text = when {
                                creating -> "创建中…"
                                title.isBlank() -> "直接新建"
                                else -> "创建"
                            },
                            color = colors.onBrand,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Medium,
                        )
                    }
                }
            }
        }
    }
}

private val ANDROID_HUB_MIND_IDS = listOf(
    "brain-research",
    "brain-dispatch",
    "brain-action",
    "brain-forge",
    "brain-ops",
)
private val ANDROID_TRIAD_IDS = setOf("review", "guardian", "builder", "coach")
private val ANDROID_SYSTEM_TITLE_SKIP_PREFIXES = listOf(
    "[主脑调度指令",
    "[事件 · 执行脑回报汇总]",
    "[Delegation Completed]",
    "[Background Fork Completed]",
    "[Scheduled ",
    "[定时任务]",
    "[System ",
    "[Soul Takeover ",
    "[Attention Gate]",
    "[Triad ",
)

internal fun isTriadSessionId(sessionId: String): Boolean = sessionId.trim() in ANDROID_TRIAD_IDS

internal fun isHubMindSessionId(sessionId: String): Boolean = sessionId.trim() in ANDROID_HUB_MIND_IDS

internal fun isGroupSessionWindow(
    agentId: String,
    sessionId: String,
    title: String,
    meta: SessionWindowMeta? = null,
): Boolean {
    val id = sessionId.trim()
    if (isMainSessionId(agentId, id)) return false
    val lowerId = id.lowercase(Locale.ROOT)
    if (lowerId.startsWith("group-") || lowerId.startsWith("wecom-group-")) return true
    if (meta?.kind.equals("group", ignoreCase = true)) return true
    val cleanTitle = title.trim()
    return cleanTitle.startsWith("群聊接待主窗口") ||
        cleanTitle.startsWith("对外群聊") ||
        cleanTitle.startsWith("群聊 ·") ||
        cleanTitle.startsWith("企业微信 · group:")
}

internal fun isSystemSessionWindow(
    agentId: String,
    sessionId: String,
    title: String,
    meta: SessionWindowMeta? = null,
): Boolean {
    val id = sessionId.trim()
    if (isMainSessionId(agentId, id) || isGroupSessionWindow(agentId, id, title, meta)) return false
    if (isHubMindSessionId(id)) return true
    val kind = meta?.kind.orEmpty()
    if (kind.equals("background", ignoreCase = true) || kind.equals("fork", ignoreCase = true)) return true
    if (id == "auto:coordinator" || id.startsWith("task-") || id.startsWith("bg-") || id.startsWith("cron-")) {
        return true
    }
    val cleanTitle = title.trim()
    return cleanTitle.startsWith("[Plan Deduction]") ||
        cleanTitle.startsWith("[Task #") ||
        cleanTitle.startsWith("[Issue #") ||
        cleanTitle.startsWith("[M") ||
        cleanTitle.startsWith("任务 ·")
}

internal data class AndroidSessionPartition(
    val userSessions: List<String>,
    val systemSessions: List<String>,
    val groupSessions: List<String>,
    val retiredSessions: List<String>,
)

internal fun partitionAndroidSessionWindows(
    agentId: String,
    windows: List<String>,
    titles: Map<String, String>,
    statuses: Map<String, String>,
    meta: Map<String, SessionWindowMeta> = emptyMap(),
    activeSessionId: String = "",
): AndroidSessionPartition {
    fun isRunning(id: String): Boolean =
        statuses[id] == "running" || meta[id]?.status == "running"

    fun isRetired(id: String): Boolean =
        statuses[id].equals("retired", ignoreCase = true) ||
            meta[id]?.status.equals("retired", ignoreCase = true)

    val byRunningThenNewest = Comparator<String> { a, b ->
        val runCmp = (if (isRunning(b)) 1 else 0) - (if (isRunning(a)) 1 else 0)
        if (runCmp != 0) runCmp else meta[b]?.updatedAt.orEmpty().compareTo(meta[a]?.updatedAt.orEmpty())
    }

    val mainIds = mutableListOf<String>()
    val manualOthers = mutableListOf<String>()
    val systemSessions = mutableListOf<String>()
    val groupSessions = mutableListOf<String>()
    val retiredSessions = mutableListOf<String>()

    for (rawId in windows.distinct()) {
        val id = rawId.trim()
        if (id.isEmpty()) continue
        if (isTriadSessionId(id)) {
            if (id == activeSessionId) systemSessions += id
            continue
        }
        val title = titles[id].orEmpty()
        val itemMeta = meta[id]
        when {
            isRetired(id) -> retiredSessions += id
            isMainSessionId(agentId, id) -> mainIds += id
            isGroupSessionWindow(agentId, id, title, itemMeta) -> groupSessions += id
            isSystemSessionWindow(agentId, id, title, itemMeta) -> systemSessions += id
            else -> manualOthers += id
        }
    }

    manualOthers.sortWith(byRunningThenNewest)
    groupSessions.sortWith(byRunningThenNewest)
    retiredSessions.sortWith(byRunningThenNewest)
    systemSessions.sortWith { a, b ->
        val oa = ANDROID_HUB_MIND_IDS.indexOf(a).let { if (it == -1) Int.MAX_VALUE else it }
        val ob = ANDROID_HUB_MIND_IDS.indexOf(b).let { if (it == -1) Int.MAX_VALUE else it }
        if (oa != ob) oa - ob else byRunningThenNewest.compare(a, b)
    }

    val combinedUser = mainIds + manualOthers
    val userSessions = if (
        combinedUser.isEmpty() &&
        systemSessions.isEmpty() &&
        groupSessions.isEmpty() &&
        retiredSessions.isEmpty()
    ) {
        listOfNotNull(windows.firstOrNull())
    } else {
        combinedUser
    }
    return AndroidSessionPartition(
        userSessions = userSessions,
        systemSessions = systemSessions,
        groupSessions = groupSessions,
        retiredSessions = retiredSessions,
    )
}

internal fun visibleActiveSessionCount(agent: AgentSummary): Int {
    val active = agent.windows.count { rawId ->
        val id = rawId.trim()
        if (id.isEmpty() || isTriadSessionId(id)) return@count false
        val status = agent.windowStatuses[id].orEmpty().ifBlank { agent.windowMeta[id]?.status.orEmpty() }
        !status.equals("retired", ignoreCase = true)
    }
    return maxOf(active, 1)
}

internal fun deriveAutoSessionTitle(raw: String): String {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return ""
    if (ANDROID_SYSTEM_TITLE_SKIP_PREFIXES.any { trimmed.startsWith(it) }) return ""
    var collapsed = trimmed.replace(Regex("\\s+"), " ").trim()
    while (true) {
        val next = when {
            collapsed.startsWith("## ") -> collapsed.removePrefix("## ")
            collapsed.startsWith("# ") -> collapsed.removePrefix("# ")
            collapsed.startsWith("> ") -> collapsed.removePrefix("> ")
            collapsed.startsWith("- ") -> collapsed.removePrefix("- ")
            collapsed.startsWith("* ") -> collapsed.removePrefix("* ")
            else -> null
        } ?: break
        collapsed = next.trimStart()
    }
    val clean = collapsed.trim()
    if (clean.isEmpty()) return ""
    return if (clean.length > 32) clean.take(32) + "…" else clean
}

internal fun sessionBadge(
    agentId: String,
    sessionId: String,
    title: String,
    meta: SessionWindowMeta? = null,
): String? = when {
    isMainSessionId(agentId, sessionId) -> "默认"
    isHubMindSessionId(sessionId) -> "常驻脑"
    meta?.status.equals("retired", ignoreCase = true) -> "已归档"
    isGroupSessionWindow(agentId, sessionId, title, meta) -> "群聊"
    meta?.kind.equals("fork", ignoreCase = true) || sessionId.startsWith("fork-") -> "分叉"
    title.startsWith("个人微信") || title.startsWith("企业微信") || sessionId.startsWith("wecom-") -> "渠道"
    else -> null
}

internal fun sessionMetaSubtitle(
    meta: SessionWindowMeta?,
    running: Boolean,
): String {
    val statePart = when {
        running -> "正在回复"
        meta != null && meta.entryCount > 0 -> "${meta.entryCount} 条消息"
        meta != null -> "新会话"
        else -> ""
    }
    val timePart = meta?.updatedAt?.takeIf { it.isNotBlank() }?.let(::shortUpdatedAt).orEmpty()
    return listOf(statePart, timePart).filter { it.isNotBlank() }.joinToString(" · ")
}

internal fun sessionLabel(
    agentId: String,
    sessionId: String,
    titles: Map<String, String>,
): String {
    val title = titles[sessionId].orEmpty().trim()
    if (title.isNotBlank()) return title
    return when {
        isMainSessionId(agentId, sessionId) -> "主会话"
        sessionId == "brain-research" -> "情报调研脑"
        sessionId == "brain-dispatch" -> "交付调度脑"
        sessionId == "brain-action" -> "事务行动脑"
        sessionId == "brain-forge" -> "能力锻造脑"
        sessionId == "brain-ops" -> "运维进化脑"
        sessionId == "auto:coordinator" -> "后台主控"
        sessionId == "review" -> "审校会话"
        sessionId == "guardian" -> "守门会话"
        sessionId == "builder" -> "实作会话"
        sessionId == "coach" -> "复盘教练"
        sessionId.startsWith("group-") -> "群聊 ${sessionId.removePrefix("group-").take(6)}"
        sessionId.startsWith("task-") -> "任务 ${sessionId.removePrefix("task-").take(6)}"
        sessionId.startsWith("wecom-") -> "企业微信会话"
        sessionId.startsWith("chat-") -> "会话 ${sessionId.removePrefix("chat-").take(6)}"
        sessionId.startsWith("fork-") -> "分叉 ${sessionId.removePrefix("fork-").take(6)}"
        else -> sessionId.ifBlank { "会话" }
    }
}

/**
 * 工单 #84（要点 3）：长消息默认折叠判定——超过 360 字符或超过 9 行即视为「超长回复」。
 * 单聊（用户侧/智能体侧）与群聊智能体卡片共用同一阈值，保证跨入口体验一致。
 */
internal fun shouldCollapseLongMessage(text: String): Boolean =
    text.length > 360 || text.lines().size > 9

/**
 * 工单 #84（要点 3）：折叠态预览——取前 7 行、截断到 320 字符并加省略号。
 */
internal fun collapsePreview(text: String): String =
    text.lines().take(7).joinToString("\n").take(320) + "…"

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun MessageBubble(
    line: ThreadLine,
    streaming: Boolean = false,
    onFork: ((String) -> Unit)? = null,
    onQuote: ((String) -> Unit)? = null,
    onLongPress: ((ThreadLine) -> Unit)? = null,
    onOpenProcess: (() -> Unit)? = null,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val canOpenMenu = onLongPress != null && !streaming && line.id != "pending" && line.text.isNotBlank()
    val longPressModifier = if (canOpenMenu) {
        Modifier.combinedClickable(
            interactionSource = remember { MutableInteractionSource() },
            indication = null,
            onClick = {},
            onLongClick = {
                haptics.longPress()
                onLongPress?.invoke(line)
            },
        )
    } else {
        Modifier
    }
    val mine = line.side == MessageSide.Mine
    if (mine) {
        val injectedMeta = remember(line.text) { classifyAndroidSystemInjectedMessage(line.text) }
        if (injectedMeta != null) {
            InternalWakeDivider(
                label = "${injectedMeta.badge} · ${injectedMeta.preview}",
                text = line.text,
            )
            return
        }
        BoxWithConstraints(modifier = Modifier.fillMaxWidth()) {
            val rowMaxWidth = minOf(maxWidth * 0.85f, 672.dp)
            val bubbleShape = RoundedCornerShape(
                topStart = 20.dp,
                topEnd = 20.dp,
                bottomStart = 20.dp,
                bottomEnd = 6.dp,
            )
            Column(
                horizontalAlignment = Alignment.End,
                modifier = Modifier
                    .fillMaxWidth()
                    .then(longPressModifier),
            ) {
                Column(
                    modifier = Modifier
                        .widthIn(max = rowMaxWidth)
                        .clip(bubbleShape)
                        .background(colors.userBubble)
                        .border(0.75.dp, colors.userBubbleBorder.copy(alpha = 0.72f), bubbleShape)
                        .padding(horizontal = 15.dp, vertical = 10.5.dp),
                ) {
                    SelectionContainer {
                        MarkdownText(
                            text = line.text,
                            color = colors.foreground,
                        )
                    }
                }
            }
        }
    } else {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .then(longPressModifier),
        ) {
            if (line.steps.isNotEmpty() && onOpenProcess != null) {
                CompletedTurnStepsPill(
                    steps = line.steps,
                    onClick = onOpenProcess,
                )
            }
            // 正常对话回复不默认折叠，确保移动端连贯阅读；仅系统/回调插入消息折叠。
            SelectionContainer {
                MarkdownText(
                    text = line.text,
                    color = colors.foreground,
                    roomy = true,
                )
            }
            if (streaming) {
                val streamTransition = rememberInfiniteTransition(label = "stream-indicator")
                val barAlpha by streamTransition.animateFloat(
                    initialValue = 0.28f,
                    targetValue = 0.94f,
                    animationSpec = infiniteRepeatable(
                        animation = tween(durationMillis = 680, easing = LinearEasing),
                        repeatMode = RepeatMode.Reverse,
                    ),
                    label = "stream-bar-alpha",
                )
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.padding(top = 6.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .width(14.dp)
                            .height(3.dp)
                            .clip(RoundedCornerShape(999.dp))
                            .background(colors.brandBright.copy(alpha = barAlpha)),
                    )
                    Text(
                        text = "正在输出…",
                        color = colors.mutedForeground.copy(alpha = 0.78f),
                        fontSize = 11.sp,
                    )
                }
            } else {
                TurnFooter(
                    text = line.text,
                    source = line.source,
                    at = line.at,
                    startedAt = line.startedAt,
                    messageId = line.id,
                    onFork = onFork,
                    onQuote = if (line.id != "live-answer") onQuote else null,
                    onMore = if (canOpenMenu) ({ onLongPress?.invoke(line) }) else null,
                )
            }
        }
    }
}

@Composable
private fun TurnFooter(
    text: String,
    source: String,
    at: String,
    startedAt: String,
    messageId: String,
    onFork: ((String) -> Unit)?,
    onQuote: ((String) -> Unit)? = null,
    onMore: (() -> Unit)? = null,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()
    var copied by remember(messageId) { mutableStateOf(false) }
    var forkOpen by remember(messageId) { mutableStateOf(false) }
    val duration = durationLabel(startedAt, at)
    val label = listOf(source, duration).filter { it.isNotBlank() }.joinToString(" · ")

    LaunchedEffect(copied) {
        if (copied) {
            delay(1200)
            copied = false
        }
    }

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        modifier = Modifier.padding(top = 4.dp),
    ) {
        val iconTint = colors.mutedForeground.copy(alpha = 0.78f)
        IconButton(
            tint = iconTint,
            size = 36.dp,
            onClick = {
                haptics.tick()
                copyText(text)
                copied = true
            },
        ) {
            AnimatedContent(
                targetState = copied,
                transitionSpec = {
                    (scaleIn(initialScale = 0.75f, animationSpec = tween(140)) + fadeIn(tween(140))) togetherWith
                        (scaleOut(targetScale = 0.75f, animationSpec = tween(100)) + fadeOut(tween(100)))
                },
                label = "turn-copy-morph",
            ) { isCopied ->
                if (isCopied) {
                    Icon(
                        imageVector = Icons.Filled.Check,
                        contentDescription = "已复制",
                        tint = colors.statusOnline,
                        modifier = Modifier.size(15.dp),
                    )
                } else {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_copy),
                        contentDescription = "复制消息",
                        tint = iconTint,
                        modifier = Modifier.size(15.dp),
                    )
                }
            }
        }
        if (onQuote != null && text.isNotBlank()) {
            IconButton(
                tint = iconTint,
                size = 36.dp,
                onClick = { onQuote(text) },
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_corner_up_left),
                    contentDescription = "引用回复",
                    tint = iconTint,
                    modifier = Modifier.size(15.dp),
                )
            }
        }
        if (onFork != null) {
            Box {
                IconButton(
                    tint = iconTint,
                    size = 36.dp,
                    onClick = { forkOpen = !forkOpen },
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_split),
                        contentDescription = "分叉消息",
                        tint = iconTint,
                        modifier = Modifier.size(15.dp),
                    )
                }
                ThemedMenu(
                    expanded = forkOpen,
                    onDismiss = { forkOpen = false },
                ) {
                    ThemedMenuItem(
                        label = "分叉到新会话",
                        onClick = {
                            forkOpen = false
                            onFork(messageId)
                        },
                    )
                }
            }
        }
        if (onMore != null) {
            IconButton(
                tint = iconTint,
                size = 36.dp,
                onClick = {
                    haptics.tick()
                    onMore()
                },
            ) {
                Text(
                    text = "···",
                    color = iconTint,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Bold,
                )
            }
        }
        if (label.isNotBlank()) {
            Text(
                text = label,
                color = colors.extraMuted,
                fontSize = 11.5.sp,
                modifier = Modifier.padding(start = 4.dp),
            )
        }
    }
}

@Composable
private fun MessageActionSheetDialog(
    line: ThreadLine,
    onDismiss: () -> Unit,
    onCopyRaw: () -> Unit,
    onCopyPlain: () -> Unit,
    onQuote: () -> Unit,
    onShare: () -> Unit,
    onFork: (() -> Unit)?,
) {
    val colors = LocalWorkbenchColors.current
    val snippet = remember(line.text) {
        plainText(line.text).ifBlank { line.text.trim() }.replace(Regex("\\s+"), " ").take(120)
    }
    WorkbenchBottomSheetDialog(
        onDismiss = onDismiss,
        title = "消息操作",
        headerExtra = if (snippet.isNotBlank()) {
            {
                Text(
                    text = snippet,
                    color = colors.mutedForeground,
                    fontSize = 12.5.sp,
                    lineHeight = 18.sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(start = 16.dp, top = 8.dp, end = 16.dp)
                        .clip(RoundedCornerShape(12.dp))
                        .background(colors.muted.copy(alpha = 0.6f))
                        .padding(horizontal = 12.dp, vertical = 9.dp),
                )
            }
        } else {
            null
        },
    ) {
        WorkbenchGroupedSurface(containerColor = colors.card) {
            WorkbenchActionSheetRow(
                iconRes = R.drawable.ic_lucide_copy,
                title = "复制全文",
                subtitle = "保留原始 Markdown 格式",
                onClick = onCopyRaw,
            )
            WorkbenchInsetDivider(startIndent = 60.dp)
            WorkbenchActionSheetRow(
                iconRes = R.drawable.ic_lucide_file_text,
                title = "复制纯文本",
                subtitle = "去除 Markdown 标记后的干净正文",
                onClick = onCopyPlain,
            )
            WorkbenchInsetDivider(startIndent = 60.dp)
            WorkbenchActionSheetRow(
                iconRes = R.drawable.ic_lucide_corner_up_left,
                title = "引用回复",
                subtitle = "摘录并附带在下一条提问中",
                onClick = onQuote,
            )
            WorkbenchInsetDivider(startIndent = 60.dp)
            WorkbenchActionSheetRow(
                iconRes = R.drawable.ic_lucide_arrow_up,
                title = "系统分享",
                subtitle = "发送到其他应用或剪贴板",
                rotateIconDegrees = 45f,
                onClick = onShare,
            )
            if (onFork != null) {
                WorkbenchInsetDivider(startIndent = 60.dp)
                WorkbenchActionSheetRow(
                    iconRes = R.drawable.ic_lucide_split,
                    title = "分叉到新会话",
                    subtitle = "从此回复节点派生独立窗口继续探索",
                    onClick = onFork,
                )
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class, ExperimentalLayoutApi::class)
@Composable
private fun ChatComposer(
    agentId: String = "",
    sessionId: String = "",
    name: String,
    ready: Boolean,
    sending: Boolean,
    model: String,
    models: List<String>,
    apiProviders: List<ApiProviderGroup>,
    effort: String,
    securityMode: String = "workspace_write",
    coordinator: Boolean,
    agentDeviceId: String,
    workClients: List<WorkClient>,
    acpDevice: String,
    acpAgent: String,
    acpMode: String,
    acpModel: String,
    localAcpAgents: List<AcpAgentOption>,
    acpAgents: List<AcpAgentOption>,
    acpProbing: Boolean,
    lastAcpProvider: String,
    acpDisabled: Boolean,
    notice: String,
    quotedReply: String = "",
    onClearQuote: () -> Unit = {},
    incomingPrefill: PendingComposerPrefill? = null,
    onIncomingPrefillConsumed: () -> Unit = {},
    starterFill: Pair<Long, String>? = null,
    onStarterFillConsumed: () -> Unit = {},
    onSend: (String) -> Unit,
    onStop: () -> Unit,
    onModel: (String) -> Unit,
    onEffort: (String) -> Unit,
    onSecurityMode: (String) -> Unit = {},
    onCoordinator: () -> Unit,
    onAcpAgent: (String, String?) -> Unit,
    onAcpMode: (String) -> Unit,
    onAcpModel: (String) -> Unit,
    onRefreshAcp: (String, String?) -> Unit = { _, _ -> },
    onVoiceTurnCompleted: () -> Unit = {},
    onSlashCommand: (ParsedAndroidSlashCommand.Command) -> Unit = {},
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var draft by remember(agentId, sessionId) {
        mutableStateOf(
            if (agentId.isNotBlank() && sessionId.isNotBlank()) {
                WorkbenchDraftStore.get(agentId, sessionId)
            } else {
                ""
            },
        )
    }
    fun updateDraft(next: String) {
        draft = next
        if (agentId.isNotBlank() && sessionId.isNotBlank()) {
            WorkbenchDraftStore.set(agentId, sessionId, next)
        }
    }
    var focused by remember { mutableStateOf(false) }
    var uploading by remember { mutableStateOf(false) }
    var localNotice by remember { mutableStateOf("") }
    val haptics = rememberWorkbenchHaptics()
    var plusOpen by remember { mutableStateOf(false) }
    var engineDialogOpen by remember { mutableStateOf(false) }
    var voiceBaseDraft by remember { mutableStateOf("") }
    var voiceCallOpen by remember { mutableStateOf(false) }
    var pendingVoiceCallAfterPerm by remember { mutableStateOf(false) }
    var shooting by remember { mutableStateOf(false) }
    var pendingPhotoFile by remember { mutableStateOf<File?>(null) }
    val voice = rememberVoiceDictation(
        context = context,
        onResultText = { spoken ->
            val merged = if (voiceBaseDraft.isBlank()) spoken else "$voiceBaseDraft $spoken"
            updateDraft(merged)
        },
        onNotice = { localNotice = it },
    )
    val micPermissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        val launchCall = pendingVoiceCallAfterPerm
        pendingVoiceCallAfterPerm = false
        if (granted) {
            if (launchCall) {
                voiceCallOpen = true
            } else {
                voiceBaseDraft = draft.trim()
                voice.start()
            }
        } else {
            localNotice = if (launchCall) "需要麦克风权限才能语音对话" else "需要麦克风权限才能语音输入"
        }
    }
    fun openVoiceCall() {
        haptics.tick()
        if (voice.listening) {
            voice.cancel()
        }
        val granted = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.RECORD_AUDIO,
        ) == PackageManager.PERMISSION_GRANTED
        if (granted) {
            voiceCallOpen = true
        } else {
            pendingVoiceCallAfterPerm = true
            micPermissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }
    fun toggleVoiceInput() {
        if (voice.transcribing) return
        haptics.tick()
        if (voice.listening) {
            voice.stop()
            return
        }
        val granted = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.RECORD_AUDIO,
        ) == PackageManager.PERMISSION_GRANTED
        if (granted) {
            voiceBaseDraft = draft.trim()
            voice.start()
        } else {
            micPermissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }
    val attachments = remember(agentId, sessionId) { mutableStateListOf<PendingAttachment>() }
    LaunchedEffect(incomingPrefill?.stamp) {
        val prefill = incomingPrefill ?: return@LaunchedEffect
        if (prefill.text.isNotBlank()) {
            val combined = if (draft.isBlank()) {
                prefill.text
            } else {
                draft.trimEnd() + "\n" + prefill.text
            }
            updateDraft(combined)
        }
        if (prefill.uris.isNotEmpty()) {
            val loaded = mutableListOf<PendingAttachment>()
            var failure = ""
            withContext(Dispatchers.IO) {
                for (uri in prefill.uris) {
                    try {
                        val mime = context.contentResolver.getType(uri).orEmpty()
                            .ifBlank { "application/octet-stream" }
                        loaded += readPendingAttachment(context, uri, mime)
                    } catch (caught: Exception) {
                        failure = caught.message?.takeIf { it.isNotBlank() } ?: "共享内容没有读到"
                    }
                }
            }
            if (loaded.isNotEmpty()) attachments.addAll(loaded)
            if (failure.isNotBlank()) localNotice = failure
        }
        onIncomingPrefillConsumed()
    }
    LaunchedEffect(starterFill?.first) {
        val fill = starterFill ?: return@LaunchedEffect
        updateDraft(fill.second)
        onStarterFillConsumed()
    }
    val busy = !ready || sending || uploading
    val hasDraft = draft.trim().isNotBlank() || attachments.isNotEmpty()
    val canSend = !busy && hasDraft
    val photoLauncher = rememberLauncherForActivityResult(ActivityResultContracts.TakePicture()) { taken ->
        val photoFile = pendingPhotoFile
        pendingPhotoFile = null
        if (!taken || photoFile == null) {
            if (photoFile != null) {
                scope.launch(Dispatchers.IO) { runCatching { photoFile.delete() } }
            }
            return@rememberLauncherForActivityResult
        }
        scope.launch {
            try {
                val bytes = withContext(Dispatchers.IO) { photoFile.readBytes() }
                val limit = WorkbenchApi.attachmentLimitMessage(bytes.size.toLong(), "image/jpeg")
                if (limit.isNotBlank()) {
                    localNotice = limit
                } else {
                    attachments.add(
                        PendingAttachment(
                            id = UUID.randomUUID().toString(),
                            name = "camera-${System.currentTimeMillis()}.jpg",
                            mime = "image/jpeg",
                            bytes = bytes,
                        ),
                    )
                    localNotice = ""
                }
            } catch (caught: Exception) {
                localNotice = caught.message?.takeIf { it.isNotBlank() } ?: "照片没有读到"
            } finally {
                withContext(Dispatchers.IO) { runCatching { photoFile.delete() } }
            }
        }
    }
    fun launchCameraCapture() {
        if (busy) return
        try {
            val dir = File(context.cacheDir, "camera").apply { mkdirs() }
            val file = File(dir, "photo-${System.currentTimeMillis()}.jpg")
            val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
            pendingPhotoFile = file
            photoLauncher.launch(uri)
        } catch (caught: Exception) {
            pendingPhotoFile?.let { f -> scope.launch(Dispatchers.IO) { runCatching { f.delete() } } }
            pendingPhotoFile = null
            localNotice = caught.message?.takeIf { it.isNotBlank() } ?: "无法打开相机"
        }
    }
    val cameraPermissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) {
            launchCameraCapture()
        } else {
            localNotice = "需要相机权限才能拍照上传"
        }
    }
    fun takePhoto() {
        val granted = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.CAMERA,
        ) == PackageManager.PERMISSION_GRANTED
        if (granted) {
            launchCameraCapture()
        } else {
            cameraPermissionLauncher.launch(Manifest.permission.CAMERA)
        }
    }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        if (uris.isEmpty() || busy) return@rememberLauncherForActivityResult
        scope.launch {
            val loaded = mutableListOf<PendingAttachment>()
            var failure = ""
            withContext(Dispatchers.IO) {
                for (uri in uris) {
                    try {
                        loaded += readPendingAttachment(
                            context,
                            uri,
                            context.contentResolver.getType(uri).orEmpty(),
                        )
                    } catch (caught: Exception) {
                        failure = caught.message?.takeIf { it.isNotBlank() } ?: "附件没有读到"
                    }
                }
            }
            if (loaded.isNotEmpty()) attachments.addAll(loaded)
            localNotice = failure
        }
    }
    val screenshotLauncher = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val data = result.data
        if (result.resultCode != Activity.RESULT_OK || data == null) {
            ChatScreenCapture.cancel()
            shooting = false
            return@rememberLauncherForActivityResult
        }
        if (!ChatScreenCapture.start(context, result.resultCode, data)) {
            if (ChatScreenCapture.busy) {
                ChatScreenCapture.cancel()
                localNotice = "正在截图"
            }
            shooting = false
        }
    }
    fun captureScreenshot() {
        if (!ready) return
        if (busy || shooting || ChatScreenCapture.busy) {
            localNotice = "正在截图"
            return
        }
        if (!ChatScreenCapture.arm { outcome ->
                shooting = false
                when (outcome) {
                    is ChatScreenCapture.Outcome.Ready -> {
                        val file = outcome.file
                        scope.launch {
                            try {
                                val bytes = withContext(Dispatchers.IO) { file.readBytes() }
                                val limit = WorkbenchApi.attachmentLimitMessage(bytes.size.toLong(), "image/jpeg")
                                if (limit.isNotBlank()) {
                                    localNotice = limit
                                } else {
                                    attachments.add(
                                        PendingAttachment(
                                            id = java.util.UUID.randomUUID().toString(),
                                            name = file.name.ifBlank { "截图.jpg" },
                                            mime = "image/jpeg",
                                            bytes = bytes,
                                        ),
                                    )
                                    localNotice = ""
                                }
                            } catch (caught: Exception) {
                                localNotice = caught.message?.takeIf { it.isNotBlank() } ?: "没有截到画面"
                            } finally {
                                withContext(Dispatchers.IO) { runCatching { file.delete() } }
                            }
                        }
                    }
                    is ChatScreenCapture.Outcome.Failed -> {
                        localNotice = outcome.message.ifBlank { "没有截到画面" }
                    }
                }
            }
        ) {
            localNotice = "正在截图"
            return
        }
        val manager = context.getSystemService(MediaProjectionManager::class.java)
        if (manager == null) {
            ChatScreenCapture.cancel()
            localNotice = "没有截到画面"
            return
        }
        shooting = true
        try {
            screenshotLauncher.launch(manager.createScreenCaptureIntent())
        } catch (error: Exception) {
            ChatScreenCapture.cancel()
            shooting = false
            localNotice = "没有截到画面"
        }
    }
    val composerBorder by androidx.compose.animation.animateColorAsState(
        targetValue = if (focused) colors.brandBright.copy(alpha = 0.55f) else colors.borderAccent,
        animationSpec = tween(durationMillis = 180),
        label = "composer-border",
    )
    val sendBackground by androidx.compose.animation.animateColorAsState(
        targetValue = when {
            uploading -> colors.brand.copy(alpha = 0.8f)
            canSend -> colors.brand
            else -> colors.muted
        },
        animationSpec = tween(durationMillis = 180),
        label = "composer-send-background",
    )
    var previewAttachment by remember(agentId, sessionId) { mutableStateOf<Pair<androidx.compose.ui.graphics.ImageBitmap, String>?>(null) }

    fun submit() {
        val rawMessage = draft.trim()
        if (busy || (rawMessage.isBlank() && attachments.isEmpty())) return
        var effectiveRaw = rawMessage
        if (attachments.isEmpty()) {
            when (val parsed = parseAndroidSlashCommand(rawMessage)) {
                is ParsedAndroidSlashCommand.Command -> {
                    plusOpen = false
                    voice.cancel()
                    haptics.tick()
                    updateDraft("")
                    onClearQuote()
                    if (parsed.spec.id == "model") {
                        engineDialogOpen = true
                    } else {
                        onSlashCommand(parsed)
                    }
                    return
                }
                is ParsedAndroidSlashCommand.Unknown -> {
                    localNotice = "未识别命令 ${parsed.rawCmd}，输入 /help 查看全部命令（发原文请用 //${parsed.rawCmd.removePrefix("/")}）"
                    return
                }
                is ParsedAndroidSlashCommand.Escaped -> {
                    effectiveRaw = parsed.text
                }
                ParsedAndroidSlashCommand.None -> Unit
            }
        }
        val message = if (quotedReply.isNotBlank()) {
            listOf(quotedReply, effectiveRaw).filter { it.isNotBlank() }.joinToString("\n\n")
        } else {
            effectiveRaw
        }
        plusOpen = false
        voice.cancel()
        haptics.tap()
        val pending = attachments.toList()
        scope.launch {
            uploading = true
            localNotice = ""
            try {
                val uploaded = withContext(Dispatchers.IO) {
                    pending.map { item -> WorkbenchApi.uploadChatFile(item.name, item.mime, item.bytes) }
                }
                val text = WorkbenchApi.composeAttachmentMessage(message, uploaded)
                if (text.isBlank()) return@launch
                updateDraft("")
                onClearQuote()
                attachments.clear()
                onSend(text)
            } catch (caught: Exception) {
                localNotice = caught.message?.takeIf { it.isNotBlank() } ?: "附件没有传上去"
            } finally {
                uploading = false
            }
        }
    }

    val slashMatches = remember(draft) { matchAndroidSlashCommands(draft) }
    val imeVisible = WindowInsets.isImeVisible
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(colors.chat)
            .then(if (!imeVisible) Modifier.navigationBarsPadding() else Modifier)
            .padding(start = 12.dp, top = 4.dp, end = 12.dp, bottom = 10.dp),
    ) {
        if (ready && !uploading) {
            SlashCommandPopup(
                matches = slashMatches,
                onSelect = { item ->
                    plusOpen = false
                    if (item.argHint.isNotBlank()) {
                        updateDraft("${item.cmd} ")
                    } else {
                        updateDraft("")
                        if (item.id == "model") {
                            engineDialogOpen = true
                        } else {
                            onSlashCommand(
                                ParsedAndroidSlashCommand.Command(
                                    spec = item,
                                    arg = "",
                                    rawCmd = item.cmd,
                                ),
                            )
                        }
                    }
                },
            )
        }
        // Dedicated uncluttered quick-config pill strip above the composer capsule so nothing gets clipped on narrow phones
        val isAcpTop = acpAgent.isNotBlank() && !acpDisabled
        val activeSpecTop = acpAgents.find { it.id == acpAgent }
        val summaryLabelTop = if (isAcpTop) {
            val providerName = activeSpecTop?.name ?: acpAgent
            val activeModelText = when {
                acpModel.isNotBlank() && acpModel != "default" ->
                    activeSpecTop?.models?.find { it.id == acpModel }?.name ?: acpModel
                !activeSpecTop?.currentModel.isNullOrBlank() -> {
                    val currentId = activeSpecTop?.currentModel.orEmpty()
                    activeSpecTop?.models?.find { it.id == currentId }?.name ?: currentId
                }
                acpProbing -> "$providerName · 加载中…"
                else -> providerName
            }
            val hostTag = formatBrainHandsSplitTag(acpDevice, agentDeviceId, workClients)
            if (hostTag.isNotEmpty()) "$activeModelText · $hostTag" else activeModelText
        } else {
            when {
                model.equals("auto", ignoreCase = true) || model.startsWith("auto:", ignoreCase = true) -> "自动"
                model.isBlank() -> "默认模型"
                else -> model
            }
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .padding(start = 2.dp, end = 2.dp, bottom = 7.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp),
                modifier = Modifier
                    .height(30.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(
                        if (isAcpTop) colors.brand.copy(alpha = 0.15f) else colors.muted.copy(alpha = 0.75f),
                    )
                    .bouncyClickable(enabled = !busy, pressedScale = 0.95f) { engineDialogOpen = true }
                    .padding(horizontal = 10.dp),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_zap),
                    contentDescription = "模型与引擎",
                    tint = if (busy) {
                        colors.mutedForeground.copy(alpha = 0.45f)
                    } else if (isAcpTop) {
                        colors.brandBright
                    } else {
                        colors.mutedForeground
                    },
                    modifier = Modifier.size(13.dp),
                )
                Text(
                    text = summaryLabelTop,
                    color = if (busy) {
                        colors.mutedForeground.copy(alpha = 0.45f)
                    } else if (isAcpTop) {
                        colors.brandBright
                    } else {
                        colors.foreground
                    },
                    fontSize = 12.sp,
                    fontWeight = if (isAcpTop) FontWeight.Medium else FontWeight.Normal,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.widthIn(max = 148.dp),
                )
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_chevron_down),
                    contentDescription = null,
                    tint = if (busy) {
                        colors.mutedForeground.copy(alpha = 0.4f)
                    } else if (isAcpTop) {
                        colors.brandBright
                    } else {
                        colors.mutedForeground
                    },
                    modifier = Modifier.size(12.dp),
                )
            }
            if (!isAcpTop) {
                MenuSelect(
                    icon = painterResource(R.drawable.ic_lucide_brain),
                    label = "思考程度",
                    value = effort,
                    options = listOf(
                        MenuOption("low", "低"),
                        MenuOption("high", "高"),
                        MenuOption("max", "最深"),
                    ),
                    enabled = !busy,
                    pill = true,
                    showCaret = true,
                    onSelect = onEffort,
                )
                val securityShortLabel = when (securityMode) {
                    "read_only" -> "只读"
                    "danger_full_access" -> "全权"
                    else -> "写入"
                }
                MenuSelect(
                    icon = painterResource(R.drawable.ic_lucide_shield_check),
                    label = "权限模式",
                    value = securityMode,
                    displayText = securityShortLabel,
                    options = listOf(
                        MenuOption("read_only", "只读"),
                        MenuOption("workspace_write", "工作区写入"),
                        MenuOption("danger_full_access", "完全权限"),
                    ),
                    enabled = !busy,
                    pill = true,
                    highlightBrand = securityMode == "danger_full_access",
                    showCaret = true,
                    onSelect = onSecurityMode,
                )
            } else {
                val acpModeOptions = activeSpecTop?.modes?.takeIf { it.isNotEmpty() }
                    ?.map { MenuOption(it.id, it.name) }
                    ?: listOf(
                        MenuOption("read-only", "只读"),
                        MenuOption("auto", "默认"),
                        MenuOption("full-access", "完全访问"),
                    )
                val effectiveAcpMode = acpMode.ifBlank {
                    activeSpecTop?.currentMode?.takeIf { it.isNotBlank() }
                        ?: acpModeOptions.firstOrNull { it.value == "default" }?.value
                        ?: acpModeOptions.firstOrNull { it.value == "auto" }?.value
                        ?: acpModeOptions.firstOrNull()?.value
                        ?: "auto"
                }
                val acpModeShortLabel = when (effectiveAcpMode) {
                    "read-only", "read_only" -> "只读"
                    "auto", "default" -> "默认"
                    "full-access", "bypassPermissions", "danger_full_access" -> "全权"
                    else -> acpModeOptions.firstOrNull { it.value == effectiveAcpMode }?.label ?: effectiveAcpMode
                }
                MenuSelect(
                    icon = painterResource(R.drawable.ic_lucide_shield_check),
                    label = "权限模式",
                    value = effectiveAcpMode,
                    displayText = acpModeShortLabel,
                    options = acpModeOptions,
                    enabled = !busy,
                    pill = true,
                    highlightBrand = effectiveAcpMode == "full-access" || effectiveAcpMode == "bypassPermissions",
                    showCaret = true,
                    onSelect = onAcpMode,
                )
            }
        }
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .shadow(4.dp, RoundedCornerShape(24.dp), ambientColor = Color.Black.copy(alpha = 0.07f), spotColor = Color.Black.copy(alpha = 0.07f))
                .clip(RoundedCornerShape(24.dp))
                .background(colors.card)
                .border(if (focused) 1.2.dp else 0.75.dp, composerBorder, RoundedCornerShape(24.dp))
                .animateContentSize(
                    animationSpec = spring(
                        dampingRatio = Spring.DampingRatioNoBouncy,
                        stiffness = Spring.StiffnessMediumLow,
                    ),
                )
                .padding(start = 16.dp, top = 10.dp, end = 12.dp, bottom = 10.dp),
        ) {
            AnimatedVisibility(
                visible = voice.listening || voice.transcribing,
                enter = expandVertically(tween(180)) + fadeIn(tween(150)),
                exit = shrinkVertically(tween(140)) + fadeOut(tween(100)),
            ) {
                VoiceListeningStrip(
                    rmsLevel = voice.rmsLevel,
                    transcribing = voice.transcribing,
                    onStop = ::toggleVoiceInput,
                )
            }
            if (attachments.isNotEmpty()) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState())
                        .padding(bottom = 8.dp),
                ) {
                    attachments.forEach { item ->
                        key(item.id) {
                            AttachmentChip(
                                item = item,
                                enabled = !uploading,
                                onPreview = { bmp -> previewAttachment = bmp to item.name },
                                onRemove = { attachments.remove(item) },
                            )
                        }
                    }
                }
            }
            AnimatedVisibility(
                visible = quotedReply.isNotBlank(),
                enter = expandVertically(tween(160)) + fadeIn(tween(140)),
                exit = shrinkVertically(tween(120)) + fadeOut(tween(100)),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(bottom = 8.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.muted.copy(alpha = 0.72f))
                        .padding(horizontal = 10.dp, vertical = 6.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .width(3.dp)
                            .height(18.dp)
                            .clip(RoundedCornerShape(999.dp))
                            .background(colors.brandBright),
                    )
                    Text(
                        text = quotedReply.removePrefix("> ").trim(),
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                        lineHeight = 16.sp,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Icon(
                        imageVector = Icons.Filled.Close,
                        contentDescription = "清除引用",
                        tint = colors.mutedForeground,
                        modifier = Modifier
                            .size(16.dp)
                            .clickable(enabled = !uploading) {
                                haptics.tick()
                                onClearQuote()
                            },
                    )
                }
            }
            BasicTextField(
                value = draft,
                onValueChange = ::updateDraft,
                enabled = ready && !uploading,
                textStyle = TextStyle(
                    color = colors.foreground,
                    fontSize = 15.sp,
                    lineHeight = 24.sp,
                ),
                cursorBrush = SolidColor(colors.brandBright),
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 44.dp, max = 150.dp)
                    .verticalScroll(rememberScrollState())
                    .onFocusChanged { focused = it.isFocused }
                    .contentReceiver { transferable ->
                        if (busy || !transferable.hasMediaType(MediaType.Image)) {
                            transferable
                        } else {
                            transferable.consume { item ->
                                val uri = item.uri ?: return@consume false
                                val mime = context.contentResolver.getType(uri).orEmpty()
                                if (mime.isNotBlank() && !mime.startsWith("image/")) return@consume false
                                scope.launch {
                                    try {
                                        val loaded = withContext(Dispatchers.IO) {
                                            readPendingAttachment(
                                                context,
                                                uri,
                                                mime.ifBlank { "image/jpeg" },
                                            )
                                        }
                                        attachments.add(loaded)
                                        localNotice = ""
                                    } catch (caught: Exception) {
                                        localNotice = caught.message?.takeIf { it.isNotBlank() } ?: "附件没有读到"
                                    }
                                }
                                true
                            }
                        }
                    },
                decorationBox = { inner ->
                    Box(
                        contentAlignment = Alignment.CenterStart,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 44.dp),
                    ) {
                        if (draft.isBlank()) {
                            Text(
                                text = if (ready) "给${name}发消息" else "先选一个人",
                                color = colors.mutedForeground,
                                fontSize = 15.sp,
                                lineHeight = 24.sp,
                            )
                        }
                        inner()
                    }
                },
            )
            val plusRotation by animateFloatAsState(
                targetValue = if (plusOpen) 45f else 0f,
                animationSpec = spring(stiffness = Spring.StiffnessMediumLow),
                label = "plus-tray-rotation",
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 8.dp),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(36.dp)
                        .clip(CircleShape)
                        .background(if (plusOpen) colors.accent else colors.muted.copy(alpha = 0.8f))
                        .bouncyClickable(enabled = ready && !uploading, pressedScale = 0.88f) {
                            haptics.tick()
                            plusOpen = !plusOpen
                        },
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_plus),
                        contentDescription = "展开更多工具",
                        tint = if (ready && !uploading) colors.foreground else colors.mutedForeground.copy(alpha = 0.4f),
                        modifier = Modifier
                            .size(17.dp)
                            .graphicsLayer { rotationZ = plusRotation },
                    )
                }
                Spacer(modifier = Modifier.weight(1f))
                if (engineDialogOpen) {
                    EngineModelDialog(
                        busy = busy,
                        model = model,
                        models = models,
                        apiProviders = apiProviders,
                        agentDeviceId = agentDeviceId,
                        workClients = workClients,
                        acpDevice = acpDevice,
                        acpAgent = acpAgent,
                        acpModel = acpModel,
                        localAcpAgents = localAcpAgents,
                        acpAgents = acpAgents,
                        acpProbing = acpProbing,
                        lastAcpProvider = lastAcpProvider,
                        acpDisabled = acpDisabled,
                        onModel = onModel,
                        onAcpAgent = onAcpAgent,
                        onAcpModel = onAcpModel,
                        onRefreshAcp = onRefreshAcp,
                        onDismiss = { engineDialogOpen = false },
                    )
                }
                Spacer(modifier = Modifier.width(8.dp))
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(36.dp)
                        .clip(CircleShape)
                        .background(colors.muted.copy(alpha = 0.8f))
                        .bouncyClickable(enabled = ready && !uploading, pressedScale = 0.88f) {
                            openVoiceCall()
                        },
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_audio_lines),
                        contentDescription = "实时语音对话",
                        tint = if (!ready || uploading) {
                            colors.mutedForeground.copy(alpha = 0.4f)
                        } else {
                            colors.brandBright
                        },
                        modifier = Modifier.size(17.dp),
                    )
                }
                Spacer(modifier = Modifier.width(8.dp))
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(36.dp)
                        .clip(CircleShape)
                        .background(
                            if (voice.listening || voice.transcribing) colors.brand.copy(alpha = 0.16f) else colors.muted.copy(alpha = 0.8f),
                        )
                        .bouncyClickable(enabled = ready && !uploading && !voice.transcribing, pressedScale = 0.88f) {
                            toggleVoiceInput()
                        },
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_mic),
                        contentDescription = "语音输入",
                        tint = when {
                            !ready || uploading -> colors.mutedForeground.copy(alpha = 0.4f)
                            voice.listening || voice.transcribing -> colors.brandBright
                            else -> colors.mutedForeground
                        },
                        modifier = Modifier.size(17.dp),
                    )
                }
                Spacer(modifier = Modifier.width(8.dp))
                AnimatedContent(
                    targetState = sending && !hasDraft,
                    transitionSpec = {
                        (scaleIn(initialScale = 0.82f, animationSpec = tween(150)) + fadeIn(tween(150))) togetherWith
                            (scaleOut(targetScale = 0.82f, animationSpec = tween(110)) + fadeOut(tween(110)))
                    },
                    label = "composer-action-morph",
                ) { showStop ->
                    if (showStop) {
                        IconButton(
                            tint = colors.foreground,
                            onClick = onStop,
                            circle = true,
                            size = 36.dp,
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_circle_stop),
                                contentDescription = "停止",
                                tint = colors.foreground,
                                modifier = Modifier.size(18.dp),
                            )
                        }
                    } else {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(36.dp)
                                .clip(CircleShape)
                                .background(sendBackground)
                                .bouncyClickable(enabled = canSend && !uploading, pressedScale = 0.88f, onClick = ::submit),
                        ) {
                            if (uploading) {
                                CircularProgressIndicator(
                                    color = colors.onBrand.copy(alpha = 0.92f),
                                    strokeWidth = 2.dp,
                                    modifier = Modifier.size(16.dp),
                                )
                            } else {
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_arrow_up),
                                    contentDescription = "发送",
                                    tint = if (canSend) {
                                        colors.onBrand
                                    } else {
                                        colors.mutedForeground.copy(alpha = 0.45f)
                                    },
                                    modifier = Modifier.size(17.dp),
                                )
                            }
                        }
                    }
                }
            }
            AnimatedVisibility(
                visible = plusOpen,
                enter = expandVertically(
                    animationSpec = spring(
                        dampingRatio = Spring.DampingRatioNoBouncy,
                        stiffness = Spring.StiffnessMediumLow,
                    ),
                ) + fadeIn(tween(180)),
                exit = shrinkVertically(
                    animationSpec = spring(
                        dampingRatio = Spring.DampingRatioNoBouncy,
                        stiffness = Spring.StiffnessMedium,
                    ),
                ) + fadeOut(tween(120)),
            ) {
                ComposerPlusTray(
                    busy = busy,
                    ready = ready,
                    shooting = shooting,
                    coordinator = coordinator,
                    onPickAttachment = {
                        haptics.tick()
                        plusOpen = false
                        picker.launch(arrayOf("*/*"))
                    },
                    onTakePhoto = {
                        haptics.tick()
                        plusOpen = false
                        takePhoto()
                    },
                    onCaptureScreen = {
                        haptics.tick()
                        plusOpen = false
                        captureScreenshot()
                    },
                    onToggleCoordinator = {
                        haptics.tick()
                        onCoordinator()
                    },
                )
            }
        }
        val composerNotice = localNotice.ifBlank { notice }
        if (composerNotice.isNotBlank()) {
            Text(
                text = composerNotice,
                color = colors.destructive,
                fontSize = 12.sp,
                modifier = Modifier.padding(start = 12.dp, top = 4.dp),
            )
        }
        val activePreview = previewAttachment
        if (activePreview != null) {
            ImageLightboxDialog(
                bitmap = activePreview.first,
                alt = activePreview.second,
                onDismiss = { previewAttachment = null },
            )
        }
        if (voiceCallOpen) {
            VoiceCallSheet(
                agentId = agentId.ifBlank { INTELLIGENCE_HUB_AGENT_ID },
                agentName = name.ifBlank { "智能中枢" },
                sessionId = sessionId.ifBlank { "main" },
                onDismiss = { voiceCallOpen = false },
                onTurnCompleted = onVoiceTurnCompleted,
            )
        }
    }
}

private fun formatAttachmentSize(bytes: Int): String {
    val value = bytes.coerceAtLeast(0).toLong()
    return when {
        value < 1024L -> "${value} B"
        value < 1024L * 1024L -> "${(value / 1024L).coerceAtLeast(1)} KB"
        else -> String.format(Locale.US, "%.1f MB", value / (1024.0 * 1024.0))
    }
}

@Composable
private fun AttachmentChip(
    item: PendingAttachment,
    enabled: Boolean,
    onPreview: (androidx.compose.ui.graphics.ImageBitmap) -> Unit = {},
    onRemove: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val preview = remember(item.id) {
        if (!item.mime.startsWith("image/")) {
            null
        } else {
            decodeChatBitmap(item.bytes)?.asImageBitmap()
        }
    }
    Box(
        modifier = Modifier
            .then(
                if (preview != null) Modifier.size(64.dp) else Modifier.width(104.dp).height(64.dp),
            )
            .clip(RoundedCornerShape(12.dp))
            .background(colors.background)
            .border(1.dp, colors.border, RoundedCornerShape(12.dp))
            .then(
                if (preview != null) {
                    Modifier.clickable {
                        haptics.tick()
                        onPreview(preview)
                    }
                } else {
                    Modifier
                },
            ),
    ) {
        if (preview != null) {
            Image(
                bitmap = preview,
                contentDescription = item.name,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxSize(),
            )
        } else {
            Column(
                verticalArrangement = Arrangement.Center,
                horizontalAlignment = Alignment.CenterHorizontally,
                modifier = Modifier
                    .fillMaxSize()
                    .padding(start = 6.dp, top = 6.dp, end = 16.dp, bottom = 6.dp),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_file_text),
                    contentDescription = null,
                    tint = colors.brandBright,
                    modifier = Modifier.size(16.dp),
                )
                Spacer(modifier = Modifier.height(3.dp))
                Text(
                    text = item.name,
                    color = colors.foreground,
                    fontSize = 10.sp,
                    lineHeight = 12.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    textAlign = TextAlign.Center,
                )
                Text(
                    text = formatAttachmentSize(item.bytes.size),
                    color = colors.mutedForeground,
                    fontSize = 9.5.sp,
                    maxLines = 1,
                )
            }
        }
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .align(Alignment.TopEnd)
                .size(22.dp)
                .clickable(enabled = enabled) {
                    haptics.tick()
                    onRemove()
                },
        ) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .size(16.dp)
                    .clip(CircleShape)
                    .background(colors.foreground.copy(alpha = 0.78f)),
            ) {
                Icon(
                    imageVector = Icons.Filled.Close,
                    contentDescription = "移除 ${item.name}",
                    tint = colors.background,
                    modifier = Modifier.size(10.dp),
                )
            }
        }
    }
}

private fun readPendingAttachment(context: Context, uri: Uri, hintedMime: String): PendingAttachment {
    val resolver = context.contentResolver
    val mime = resolver.getType(uri)?.takeIf { it.isNotBlank() }
        ?: hintedMime.takeIf { it.isNotBlank() }
        ?: "application/octet-stream"
    val storedMime = if (mime == "image/*") "image/jpeg" else mime
    val declared = declaredSize(resolver, uri)
    val early = WorkbenchApi.attachmentLimitMessage(declared, storedMime)
    if (declared >= 0 && early.isNotBlank()) error(early)
    val bytes = readBounded(resolver, uri, storedMime)
    return PendingAttachment(
        id = java.util.UUID.randomUUID().toString(),
        name = attachmentDisplayName(resolver, uri, storedMime),
        mime = storedMime,
        bytes = bytes,
    )
}

private fun declaredSize(resolver: ContentResolver, uri: Uri): Long {
    resolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)?.use { cursor ->
        if (cursor.moveToFirst()) {
            val index = cursor.getColumnIndex(OpenableColumns.SIZE)
            if (index >= 0 && !cursor.isNull(index)) return cursor.getLong(index)
        }
    }
    return -1L
}

private fun readBounded(resolver: ContentResolver, uri: Uri, mime: String): ByteArray {
    val input = resolver.openInputStream(uri) ?: error("附件没有读到")
    input.use { stream ->
        val output = java.io.ByteArrayOutputStream()
        val chunk = ByteArray(16 * 1024)
        var total = 0L
        while (true) {
            val count = stream.read(chunk)
            if (count < 0) break
            total += count
            val limit = WorkbenchApi.attachmentLimitMessage(total, mime)
            if (limit.isNotBlank()) error(limit)
            output.write(chunk, 0, count)
        }
        return output.toByteArray()
    }
}

private fun attachmentDisplayName(resolver: ContentResolver, uri: Uri, mime: String): String {
    if (uri.scheme == "file") {
        uri.lastPathSegment?.takeIf { it.isNotBlank() }?.let { return it }
    }
    resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
        if (cursor.moveToFirst()) {
            val index = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            if (index >= 0) {
                cursor.getString(index)?.takeIf { it.isNotBlank() }?.let { return it }
            }
        }
    }
    val ext = when (mime) {
        "image/png" -> "png"
        "image/jpeg" -> "jpg"
        "image/webp" -> "webp"
        "image/gif" -> "gif"
        else -> mime.substringAfter('/', "bin").substringBefore('+').ifBlank { "bin" }
    }
    return "attachment.$ext"
}

internal fun decodeChatBitmap(bytes: ByteArray): android.graphics.Bitmap? {
    if (bytes.isEmpty()) return null
    val bounds = android.graphics.BitmapFactory.Options().apply { inJustDecodeBounds = true }
    android.graphics.BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null
    var sample = 1
    while (bounds.outWidth / sample > 1024 || bounds.outHeight / sample > 1024) sample *= 2
    val options = android.graphics.BitmapFactory.Options().apply { inSampleSize = sample }
    return android.graphics.BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun EngineModelDialog(
    busy: Boolean,
    model: String,
    models: List<String>,
    apiProviders: List<ApiProviderGroup>,
    agentDeviceId: String,
    workClients: List<WorkClient>,
    acpDevice: String,
    acpAgent: String,
    acpModel: String,
    localAcpAgents: List<AcpAgentOption>,
    acpAgents: List<AcpAgentOption>,
    acpProbing: Boolean,
    lastAcpProvider: String,
    acpDisabled: Boolean,
    onModel: (String) -> Unit,
    onAcpAgent: (String, String?) -> Unit,
    onAcpModel: (String) -> Unit,
    onRefreshAcp: (String, String?) -> Unit = { _, _ -> },
    onDismiss: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val localAcpTarget = if (isRemoteAcpDeviceId(agentDeviceId)) "local" else ""
    val peerAcpDevices = remember(workClients, acpDevice, agentDeviceId) {
        val filtered = workClients.filter { item ->
            if (item.isLocal) return@filter false
            if (isRemoteAcpDeviceId(acpDevice) && item.id == acpDevice) return@filter true
            isRemoteAcpPeer(item)
        }
        dedupePeerWorkClients(
            filtered,
            pinnedIds = setOfNotNull(
                acpDevice.takeIf { isRemoteAcpDeviceId(it) },
                agentDeviceId.takeIf { it.isNotBlank() },
            ),
        ).sortedWith(
            compareByDescending<WorkClient> { agentDeviceId.isNotBlank() && it.id == agentDeviceId }
                .thenByDescending { it.online }
                .thenByDescending { it.acpAgents.count { a -> a.available } }
                .thenBy { it.name.ifBlank { it.id } },
        )
    }
    val onlineAcpPeers = remember(peerAcpDevices) {
        peerAcpDevices.filter { it.online && it.acpAgents.any { a -> a.available } }
    }
    val hasLocalAcp = localAcpAgents.any { it.available }
    val hasAcp = !acpDisabled && (hasLocalAcp || onlineAcpPeers.isNotEmpty() || peerAcpDevices.isNotEmpty() || acpAgent.isNotBlank())
    var modalTab by remember(acpAgent, acpDisabled) {
        mutableStateOf(if (acpAgent.isNotBlank() && !acpDisabled) "acp" else "api")
    }
    val isAcp = !acpDisabled && (acpAgent.isNotBlank() || modalTab == "acp")
    var acpScope by remember(acpDevice, hasLocalAcp, onlineAcpPeers.size) {
        mutableStateOf(
            when {
                isRemoteAcpDeviceId(acpDevice) -> "remote"
                acpDevice == "local" || hasLocalAcp || onlineAcpPeers.isEmpty() -> "local"
                else -> "remote"
            },
        )
    }
    var draftRemoteDevice by remember(acpDevice, onlineAcpPeers) {
        mutableStateOf(
            acpDevice.takeIf { isRemoteAcpDeviceId(it) }.orEmpty()
                .ifBlank { onlineAcpPeers.firstOrNull()?.id.orEmpty() },
        )
    }
    val activeModalRemoteDevice = if (acpScope == "remote") {
        draftRemoteDevice.ifBlank {
            acpDevice.takeIf { isRemoteAcpDeviceId(it) }.orEmpty()
                .ifBlank { onlineAcpPeers.firstOrNull()?.id.orEmpty() }
        }
    } else {
        ""
    }
    val modalMatchesLiveHost = (acpScope == "local" && !isRemoteAcpDeviceId(acpDevice)) ||
        (acpScope == "remote" && activeModalRemoteDevice.isNotBlank() && acpDevice == activeModalRemoteDevice)
    val effectiveModalAgents = when {
        acpScope == "local" -> localAcpAgents
        modalMatchesLiveHost && acpAgents.isNotEmpty() -> acpAgents
        activeModalRemoteDevice.isNotBlank() ->
            workClients.firstOrNull { it.id == activeModalRemoteDevice }?.acpAgents.orEmpty()
        else -> emptyList()
    }
    val activeProviderInModal = if (modalMatchesLiveHost) acpAgent else ""
    val initialApiProvider = remember(model, apiProviders) {
        apiProviders.find { it.models.contains(model) }?.id
            ?: if (apiProviders.size == 1) apiProviders[0].id else "all"
    }
    var selectedApiProvider by remember(initialApiProvider) { mutableStateOf(initialApiProvider) }
    var modelSearch by remember(isAcp, acpAgent, acpScope, activeModalRemoteDevice, selectedApiProvider) { mutableStateOf("") }
    var selectedPrefix by remember(isAcp, acpAgent, acpScope, activeModalRemoteDevice, selectedApiProvider) { mutableStateOf("all") }
    var expandedGroups by remember(isAcp, acpAgent, acpScope, activeModalRemoteDevice, selectedApiProvider) { mutableStateOf<Map<String, Boolean>>(emptyMap()) }

    val activeApiGroup = if (selectedApiProvider != "all") {
        apiProviders.find { it.id == selectedApiProvider }
    } else {
        null
    }
    val scopedApiModels = activeApiGroup?.models ?: models
    val activeSpec = effectiveModalAgents.find { it.id == activeProviderInModal }
    val acpProviders = buildList {
        for (item in effectiveModalAgents) {
            if (!item.available && item.id != activeProviderInModal) continue
            add(item.id to if (item.available) item.name else "${item.name}（未安装）")
        }
        if (activeProviderInModal.isNotBlank() && none { it.first == activeProviderInModal }) {
            add(activeProviderInModal to activeProviderInModal)
        }
    }
    val acpModels = activeSpec?.models.orEmpty()
    val defaultAcpModelLabel = when {
        !activeSpec?.currentModel.isNullOrBlank() -> {
            val currentId = activeSpec?.currentModel.orEmpty()
            val currentName = acpModels.find { it.id == currentId }?.name ?: currentId
            "默认 ($currentName)"
        }
        else -> "默认模型"
    }
    val acpNamedRows = remember(acpModels) { acpModels.map { it.id to it.name } }
    val allAcpPrefixGroups = remember(acpNamedRows) {
        groupModelsByPrefix(acpNamedRows, getId = { it.first }, getLabel = { it.second })
    }
    val allApiPrefixGroups = remember(scopedApiModels) {
        groupModelsByPrefix(scopedApiModels, getId = { it })
    }
    val needle = modelSearch.trim().lowercase()

    Dialog(onDismissRequest = onDismiss) {
        Column(
            verticalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(16.dp))
                .background(colors.popover)
                .border(1.dp, colors.border, RoundedCornerShape(16.dp))
                .padding(16.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(
                    text = "模型与引擎",
                    color = colors.foreground,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                    modifier = Modifier.weight(1f),
                )
                Icon(
                    imageVector = Icons.Filled.Close,
                    contentDescription = "关闭",
                    tint = colors.mutedForeground,
                    modifier = Modifier
                        .size(18.dp)
                        .clickable { onDismiss() },
                )
            }

            if (hasAcp) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.muted.copy(alpha = 0.6f))
                        .padding(4.dp),
                ) {
                    listOf("api" to "API", "acp" to "ACP").forEach { (engineId, label) ->
                        val active = (engineId == "acp") == isAcp
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .height(32.dp)
                                .clip(RoundedCornerShape(8.dp))
                                .background(
                                    when {
                                        active && engineId == "acp" -> colors.brand.copy(alpha = 0.18f)
                                        active -> colors.popover
                                        else -> Color.Transparent
                                    },
                                )
                                .clickable(enabled = !busy) {
                                    modalTab = engineId
                                    if (engineId == "api" && acpAgent.isNotBlank()) {
                                        onAcpAgent("api", null)
                                    } else if (engineId == "acp" && acpAgent.isBlank()) {
                                        val preferredLocal = lastAcpProvider
                                            .takeIf { id -> localAcpAgents.any { it.id == id && it.available } }
                                            ?: localAcpAgents.firstOrNull { it.available }?.id
                                            ?: ""
                                        if (preferredLocal.isNotBlank()) {
                                            acpScope = "local"
                                            onAcpAgent(preferredLocal, localAcpTarget)
                                        } else {
                                            val firstPeer = onlineAcpPeers.firstOrNull()
                                            val peerProvider = lastAcpProvider
                                                .takeIf { id -> firstPeer?.acpAgents?.any { it.id == id && it.available } == true }
                                                ?: firstPeer?.acpAgents?.firstOrNull { it.available }?.id
                                                ?: ""
                                            if (firstPeer != null && peerProvider.isNotBlank()) {
                                                acpScope = "remote"
                                                draftRemoteDevice = firstPeer.id
                                                onAcpAgent(peerProvider, firstPeer.id)
                                            } else if (peerAcpDevices.isNotEmpty()) {
                                                acpScope = "remote"
                                            }
                                        }
                                    }
                                },
                        ) {
                            Text(
                                text = label,
                                color = when {
                                    active && engineId == "acp" -> colors.brandBright
                                    active -> colors.foreground
                                    else -> colors.mutedForeground
                                },
                                fontSize = 13.sp,
                                fontWeight = if (active) FontWeight.Medium else FontWeight.Normal,
                            )
                        }
                    }
                }
            }

            if (isAcp) {
                run {
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text(
                                text = "算力节点",
                                color = colors.mutedForeground,
                                fontSize = 12.sp,
                                modifier = Modifier.weight(1f),
                            )
                            Text(
                                text = "已接入设备算力共享",
                                color = colors.mutedForeground.copy(alpha = 0.75f),
                                fontSize = 11.sp,
                            )
                        }
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(colors.muted.copy(alpha = 0.6f))
                                .padding(4.dp),
                        ) {
                            val localTitle = "Local · 本机"
                            val remoteTitle = if (onlineAcpPeers.isNotEmpty()) {
                                "已接入设备 (${onlineAcpPeers.size})"
                            } else {
                                "已接入设备"
                            }
                            listOf("local" to localTitle, "remote" to remoteTitle).forEach { (scopeId, title) ->
                                val active = acpScope == scopeId
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .weight(1f)
                                        .height(30.dp)
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(
                                            when {
                                                active && scopeId == "remote" -> colors.brand.copy(alpha = 0.18f)
                                                active -> colors.popover
                                                else -> Color.Transparent
                                            },
                                        )
                                        .clickable(enabled = !busy) {
                                            acpScope = scopeId
                                            if (scopeId == "local" && isRemoteAcpDeviceId(acpDevice)) {
                                                val nextLocal = acpAgent
                                                    .takeIf { id -> localAcpAgents.any { it.id == id && it.available } }
                                                    ?: lastAcpProvider
                                                        .takeIf { id -> localAcpAgents.any { it.id == id && it.available } }
                                                    ?: localAcpAgents.firstOrNull { it.available }?.id
                                                    ?: ""
                                                if (nextLocal.isNotBlank()) onAcpAgent(nextLocal, localAcpTarget)
                                            } else if (scopeId == "remote") {
                                                val peer = peerAcpDevices.firstOrNull { it.id == acpDevice }
                                                    ?: onlineAcpPeers.firstOrNull()
                                                if (peer != null) {
                                                    draftRemoteDevice = peer.id
                                                    if (acpDevice != peer.id && peer.online) {
                                                        val nextProvider = acpAgent
                                                            .takeIf { id -> peer.acpAgents.any { it.id == id && it.available } }
                                                            ?: lastAcpProvider
                                                                .takeIf { id -> peer.acpAgents.any { it.id == id && it.available } }
                                                            ?: peer.acpAgents.firstOrNull { it.available }?.id
                                                            ?: ""
                                                        if (nextProvider.isNotBlank()) onAcpAgent(nextProvider, peer.id)
                                                    }
                                                }
                                            }
                                        }
                                        .padding(horizontal = 6.dp),
                                ) {
                                    Text(
                                        text = title,
                                        color = when {
                                            active && scopeId == "remote" -> colors.brandBright
                                            active -> colors.foreground
                                            else -> colors.mutedForeground
                                        },
                                        fontSize = 12.sp,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                        fontWeight = if (active) FontWeight.Medium else FontWeight.Normal,
                                    )
                                }
                            }
                        }
                    }
                }

                if (acpScope == "remote") {
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        Text(
                            text = "已接入设备（含可用 ACP）",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                        )
                        if (peerAcpDevices.isEmpty()) {
                            Text(
                                text = "暂无其他在线接入设备的可用 ACP；在另一台电脑切换「接入模式」连入本主机后即可远程调用。",
                                color = colors.mutedForeground,
                                fontSize = 12.sp,
                            )
                        } else {
                            Column(
                                verticalArrangement = Arrangement.spacedBy(4.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .heightIn(max = 120.dp)
                                    .verticalScroll(rememberScrollState()),
                            ) {
                                peerAcpDevices.forEach { peer ->
                                    val selectedPeer = peer.id == activeModalRemoteDevice
                                    val acpNames = peer.acpAgents.filter { it.available }.joinToString(" · ") { it.name.ifBlank { it.id } }
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(8.dp))
                                            .background(
                                                if (selectedPeer) colors.brand.copy(alpha = 0.16f) else colors.muted.copy(alpha = 0.45f),
                                            )
                                            .border(
                                                1.dp,
                                                if (selectedPeer) colors.brand.copy(alpha = 0.45f) else colors.border,
                                                RoundedCornerShape(8.dp),
                                            )
                                            .clickable(enabled = !busy && peer.online) {
                                                draftRemoteDevice = peer.id
                                                val nextProvider = acpAgent
                                                    .takeIf { id -> peer.acpAgents.any { it.id == id && it.available } }
                                                    ?: lastAcpProvider
                                                        .takeIf { id -> peer.acpAgents.any { it.id == id && it.available } }
                                                    ?: peer.acpAgents.firstOrNull { it.available }?.id
                                                    ?: ""
                                                if (nextProvider.isNotBlank()) onAcpAgent(nextProvider, peer.id)
                                            }
                                            .padding(horizontal = 10.dp, vertical = 7.dp),
                                    ) {
                                        Text(
                                            text = buildString {
                                                append(peer.name.ifBlank { peer.id })
                                                if (agentDeviceId.isNotBlank() && peer.id == agentDeviceId) append(" · 绑定设备")
                                                if (!peer.online) append("（离线）")
                                            },
                                            color = if (selectedPeer) colors.brandBright else colors.foreground,
                                            fontSize = 12.sp,
                                            fontWeight = if (selectedPeer) FontWeight.Medium else FontWeight.Normal,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.weight(1f),
                                        )
                                        if (acpNames.isNotBlank()) {
                                            Text(
                                                text = acpNames,
                                                color = colors.mutedForeground,
                                                fontSize = 11.sp,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                                modifier = Modifier.widthIn(max = 110.dp),
                                            )
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                val previewBrain = if (acpScope == "remote") activeModalRemoteDevice else ""
                val previewHands = resolveEffectiveHandsHost(agentDeviceId)
                if (previewBrain != previewHands) {
                    Text(
                        text = "跨机脑手分离：${workDeviceLabel(previewBrain, workClients)} 推理 → ${workDeviceLabel(previewHands, workClients)} 执行",
                        color = colors.brandBright,
                        fontSize = 11.5.sp,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(8.dp))
                            .background(colors.brand.copy(alpha = 0.12f))
                            .border(1.dp, colors.brand.copy(alpha = 0.30f), RoundedCornerShape(8.dp))
                            .padding(horizontal = 10.dp, vertical = 6.dp),
                    )
                }

                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(
                        text = "ACP 提供商",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                    )
                    if (acpProviders.isEmpty()) {
                        Text(
                            text = if (acpScope == "local") {
                                "本机暂未检测到可用 ACP，可切换到 Remote 共享其他设备算力。"
                            } else {
                                "请先选择上方一台在线且含 ACP 的设备。"
                            },
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                        )
                    } else {
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            acpProviders.forEach { (id, label) ->
                                val active = modalMatchesLiveHost && id == acpAgent
                                Box(
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(if (active) colors.brand.copy(alpha = 0.16f) else Color.Transparent)
                                        .border(
                                            1.dp,
                                            if (active) colors.brand.copy(alpha = 0.45f) else colors.border,
                                            RoundedCornerShape(8.dp),
                                        )
                                        .clickable(enabled = !busy && (acpScope == "local" || activeModalRemoteDevice.isNotBlank())) {
                                            if (!active) {
                                                onAcpAgent(
                                                    id,
                                                    if (acpScope == "remote") activeModalRemoteDevice else localAcpTarget,
                                                )
                                            }
                                        }
                                        .padding(horizontal = 10.dp, vertical = 5.dp),
                                ) {
                                    Text(
                                        text = label,
                                        color = if (active) colors.brandBright else colors.mutedForeground,
                                        fontSize = 12.sp,
                                        fontWeight = if (active) FontWeight.Medium else FontWeight.Normal,
                                    )
                                }
                            }
                        }
                    }
                }

                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            text = "模型",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                            modifier = Modifier.weight(1f),
                        )
                        if (acpProbing) {
                            Text(
                                text = "正在获取模型列表…",
                                color = colors.mutedForeground,
                                fontSize = 11.sp,
                            )
                        } else if (activeProviderInModal.isNotBlank()) {
                            Text(
                                text = "刷新",
                                color = colors.brandBright,
                                fontSize = 11.sp,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(6.dp))
                                    .clickable(enabled = !busy) {
                                        onRefreshAcp(
                                            activeProviderInModal,
                                            if (acpScope == "remote") activeModalRemoteDevice else "",
                                        )
                                    }
                                    .padding(horizontal = 6.dp, vertical = 2.dp),
                            )
                        }
                    }
                    val currentSelection = acpModel.ifBlank { "default" }
                    val activeAcpPrefix = if (selectedPrefix != "all" && allAcpPrefixGroups.any { it.key == selectedPrefix }) {
                        selectedPrefix
                    } else {
                        "all"
                    }
                    val scopedAcpGroups = if (activeAcpPrefix == "all") {
                        allAcpPrefixGroups
                    } else {
                        allAcpPrefixGroups.filter { it.key == activeAcpPrefix }
                    }
                    val filteredAcpGroups = if (needle.isNotEmpty()) {
                        scopedAcpGroups.mapNotNull { group ->
                            val matches = group.entries.filter { entry ->
                                entry.id.lowercase().contains(needle) ||
                                    entry.fullLabel.lowercase().contains(needle) ||
                                    group.label.lowercase().contains(needle)
                            }
                            if (matches.isEmpty()) null else group.copy(entries = matches)
                        }
                    } else {
                        scopedAcpGroups
                    }
                    val acpMatchedCount = filteredAcpGroups.sumOf { it.entries.size }
                    val defaultExpandedAcpKey = allAcpPrefixGroups
                        .firstOrNull { g -> g.entries.any { it.id == currentSelection } }?.key
                        ?: allAcpPrefixGroups.firstOrNull()?.key
                        ?: ""
                    val collapseAcpByDefault = needle.isEmpty() &&
                        activeAcpPrefix == "all" &&
                        allAcpPrefixGroups.size > 1 &&
                        acpNamedRows.size > 18

                    if (acpNamedRows.size > 6) {
                        ModelSearchField(
                            query = modelSearch,
                            onQueryChange = { modelSearch = it },
                            enabled = !busy,
                        )
                    }
                    if (allAcpPrefixGroups.size > 1) {
                        PrefixFilterRow(
                            groups = allAcpPrefixGroups,
                            totalCount = acpNamedRows.size,
                            selectedPrefix = activeAcpPrefix,
                            highlightBrand = true,
                            enabled = !busy,
                            onSelect = { selectedPrefix = it },
                        )
                    }
                    Column(
                        verticalArrangement = Arrangement.spacedBy(2.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(max = 260.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                            .verticalScroll(rememberScrollState())
                            .padding(4.dp),
                    ) {
                        if (needle.isEmpty() || defaultAcpModelLabel.lowercase().contains(needle)) {
                            val defaultActive = currentSelection == "default"
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(if (defaultActive) colors.brand.copy(alpha = 0.14f) else Color.Transparent)
                                    .clickable(enabled = !busy) {
                                        onAcpModel("default")
                                        onDismiss()
                                    }
                                    .padding(horizontal = 10.dp, vertical = 8.dp),
                            ) {
                                Text(
                                    text = defaultAcpModelLabel,
                                    color = if (defaultActive) colors.brandBright else colors.foreground,
                                    fontSize = 13.sp,
                                    fontWeight = if (defaultActive) FontWeight.Medium else FontWeight.Normal,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.weight(1f),
                                )
                                if (defaultActive) {
                                    Icon(
                                        imageVector = Icons.Filled.Check,
                                        contentDescription = null,
                                        tint = colors.brandBright,
                                        modifier = Modifier.size(14.dp),
                                    )
                                }
                            }
                        }
                        val showAcpHeaders = allAcpPrefixGroups.size > 1
                        filteredAcpGroups.forEach { group ->
                            val expanded = when {
                                !showAcpHeaders || needle.isNotEmpty() || activeAcpPrefix != "all" -> true
                                expandedGroups.containsKey("acp:${group.key}") -> expandedGroups["acp:${group.key}"] == true
                                collapseAcpByDefault -> group.key == defaultExpandedAcpKey
                                else -> true
                            }
                            val hasSelected = group.entries.any { it.id == currentSelection }
                            if (showAcpHeaders) {
                                PrefixGroupHeaderRow(
                                    label = group.label,
                                    count = group.entries.size,
                                    expanded = expanded,
                                    hasActiveSelection = hasSelected && !expanded,
                                    highlightBrand = true,
                                    enabled = !busy,
                                    onToggle = {
                                        expandedGroups = expandedGroups + ("acp:${group.key}" to !expanded)
                                    },
                                )
                            }
                            if (expanded) {
                                group.entries.forEach { entry ->
                                    val active = entry.id == currentSelection
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(8.dp))
                                            .background(if (active) colors.brand.copy(alpha = 0.14f) else Color.Transparent)
                                            .clickable(enabled = !busy) {
                                                onAcpModel(entry.id)
                                                onDismiss()
                                            }
                                            .padding(
                                                start = if (showAcpHeaders) 20.dp else 10.dp,
                                                end = 10.dp,
                                                top = 8.dp,
                                                bottom = 8.dp,
                                            ),
                                    ) {
                                        Text(
                                            text = entry.displayLabel,
                                            color = if (active) colors.brandBright else colors.foreground,
                                            fontSize = 13.sp,
                                            fontWeight = if (active) FontWeight.Medium else FontWeight.Normal,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.weight(1f),
                                        )
                                        if (active) {
                                            Icon(
                                                imageVector = Icons.Filled.Check,
                                                contentDescription = null,
                                                tint = colors.brandBright,
                                                modifier = Modifier.size(14.dp),
                                            )
                                        }
                                    }
                                }
                            }
                        }
                        if (acpMatchedCount == 0 && needle.isNotEmpty()) {
                            Text(
                                text = "没有匹配的模型",
                                color = colors.mutedForeground,
                                fontSize = 12.sp,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 10.dp, vertical = 14.dp),
                            )
                        }
                    }
                }
            } else {
                if (apiProviders.isNotEmpty()) {
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        Text(
                            text = "API 厂商",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                        )
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            if (apiProviders.size > 1) {
                                val allActive = selectedApiProvider == "all" || activeApiGroup == null
                                Box(
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(if (allActive) colors.muted else Color.Transparent)
                                        .border(1.dp, colors.border, RoundedCornerShape(8.dp))
                                        .clickable(enabled = !busy) { selectedApiProvider = "all" }
                                        .padding(horizontal = 10.dp, vertical = 5.dp),
                                ) {
                                    Text(
                                        text = "全部",
                                        color = if (allActive) colors.foreground else colors.mutedForeground,
                                        fontSize = 12.sp,
                                        fontWeight = if (allActive) FontWeight.Medium else FontWeight.Normal,
                                    )
                                }
                            }
                            apiProviders.forEach { group ->
                                val active = activeApiGroup?.id == group.id
                                Box(
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(if (active) colors.muted else Color.Transparent)
                                        .border(1.dp, colors.border, RoundedCornerShape(8.dp))
                                        .clickable(enabled = !busy) { selectedApiProvider = group.id }
                                        .padding(horizontal = 10.dp, vertical = 5.dp),
                                ) {
                                    Text(
                                        text = group.name,
                                        color = if (active) colors.foreground else colors.mutedForeground,
                                        fontSize = 12.sp,
                                        fontWeight = if (active) FontWeight.Medium else FontWeight.Normal,
                                    )
                                }
                            }
                        }
                    }
                }

                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    val activeApiPrefix = if (selectedPrefix != "all" && allApiPrefixGroups.any { it.key == selectedPrefix }) {
                        selectedPrefix
                    } else {
                        "all"
                    }
                    val scopedApiGroups = if (activeApiPrefix == "all") {
                        allApiPrefixGroups
                    } else {
                        allApiPrefixGroups.filter { it.key == activeApiPrefix }
                    }
                    val filteredApiGroups = if (needle.isNotEmpty()) {
                        scopedApiGroups.mapNotNull { group ->
                            val matches = group.entries.filter { entry ->
                                entry.id.lowercase().contains(needle) ||
                                    group.label.lowercase().contains(needle)
                            }
                            if (matches.isEmpty()) null else group.copy(entries = matches)
                        }
                    } else {
                        scopedApiGroups
                    }
                    val apiMatchedCount = filteredApiGroups.sumOf { it.entries.size }
                    val defaultExpandedApiKey = allApiPrefixGroups
                        .firstOrNull { g -> g.entries.any { it.id == model } }?.key
                        ?: allApiPrefixGroups.firstOrNull()?.key
                        ?: ""
                    val collapseApiByDefault = needle.isEmpty() &&
                        activeApiPrefix == "all" &&
                        allApiPrefixGroups.size > 1 &&
                        scopedApiModels.size > 18

                    Text(
                        text = if (scopedApiModels.isNotEmpty()) "模型 (${scopedApiModels.size})" else "模型",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                    )
                    if (scopedApiModels.size > 6) {
                        ModelSearchField(
                            query = modelSearch,
                            onQueryChange = { modelSearch = it },
                            enabled = !busy,
                        )
                    }
                    if (allApiPrefixGroups.size > 1) {
                        PrefixFilterRow(
                            groups = allApiPrefixGroups,
                            totalCount = scopedApiModels.size,
                            selectedPrefix = activeApiPrefix,
                            highlightBrand = false,
                            enabled = !busy,
                            onSelect = { selectedPrefix = it },
                        )
                    }
                    Column(
                        verticalArrangement = Arrangement.spacedBy(2.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(max = 260.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                            .verticalScroll(rememberScrollState())
                            .padding(4.dp),
                    ) {
                        if (scopedApiModels.isEmpty()) {
                            Column(
                                verticalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 10.dp, vertical = 12.dp),
                            ) {
                                Text(
                                    text = "当前未配置 API 模型",
                                    color = colors.foreground,
                                    fontSize = 13.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                                Text(
                                    text = if (hasAcp) {
                                        "可切换到上方 ACP 引擎使用本地模型，或前往「设置 → 系统配置中心」配置 API 渠道。"
                                    } else {
                                        "请前往「设置 → 系统配置中心」配置 API 渠道与模型路由。"
                                    },
                                    color = colors.mutedForeground,
                                    fontSize = 11.5.sp,
                                    lineHeight = 16.sp,
                                )
                                if (hasAcp) {
                                    val preferredLocal = lastAcpProvider
                                        .takeIf { id -> localAcpAgents.any { it.id == id && it.available } }
                                        ?: localAcpAgents.firstOrNull { it.available }?.id
                                        ?: ""
                                    val fallbackPeer = onlineAcpPeers.firstOrNull()
                                    val preferredRemote = lastAcpProvider
                                        .takeIf { id -> fallbackPeer?.acpAgents?.any { it.id == id && it.available } == true }
                                        ?: fallbackPeer?.acpAgents?.firstOrNull { it.available }?.id
                                        ?: ""
                                    val targetProvider = preferredLocal.ifBlank { preferredRemote }
                                    val targetDevice = if (preferredLocal.isNotBlank()) localAcpTarget else fallbackPeer?.id.orEmpty()
                                    if (targetProvider.isNotBlank()) {
                                        Box(
                                            modifier = Modifier
                                                .clip(RoundedCornerShape(8.dp))
                                                .background(colors.brand.copy(alpha = 0.16f))
                                                .border(1.dp, colors.brand.copy(alpha = 0.45f), RoundedCornerShape(8.dp))
                                                .clickable(enabled = !busy) { onAcpAgent(targetProvider, targetDevice) }
                                                .padding(horizontal = 10.dp, vertical = 6.dp),
                                        ) {
                                            Text(
                                                text = "切换到 ACP 引擎",
                                                color = colors.brandBright,
                                                fontSize = 12.sp,
                                                fontWeight = FontWeight.Medium,
                                            )
                                        }
                                    }
                                }
                            }
                        } else {
                            val isAutoSelected = model.equals("auto", ignoreCase = true) ||
                                model.startsWith("auto:", ignoreCase = true)
                            val showAutoRow = needle.isEmpty() ||
                                "auto 自动 智能选路 jev 推荐".contains(needle) ||
                                needle.contains("auto") ||
                                needle.contains("自动")
                            if (showAutoRow) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .padding(bottom = 4.dp)
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(
                                            if (isAutoSelected) colors.brand.copy(alpha = 0.14f)
                                            else colors.muted.copy(alpha = 0.45f),
                                        )
                                        .border(
                                            1.dp,
                                            if (isAutoSelected) colors.brand.copy(alpha = 0.45f) else colors.border,
                                            RoundedCornerShape(8.dp),
                                        )
                                        .clickable(enabled = !busy) {
                                            onModel("auto")
                                            onDismiss()
                                        }
                                        .padding(horizontal = 10.dp, vertical = 8.dp),
                                ) {
                                    Column(
                                        verticalArrangement = Arrangement.spacedBy(2.dp),
                                        modifier = Modifier.weight(1f),
                                    ) {
                                        Text(
                                            text = "自动（Auto · 推荐）",
                                            color = if (isAutoSelected) colors.brandBright else colors.foreground,
                                            fontSize = 13.sp,
                                            fontWeight = FontWeight.Medium,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        Text(
                                            text = "有 JEV 时智能决策档位，自动避开额度耗尽与异常模型",
                                            color = colors.mutedForeground,
                                            fontSize = 11.sp,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                    if (isAutoSelected) {
                                        Icon(
                                            imageVector = Icons.Filled.Check,
                                            contentDescription = null,
                                            tint = colors.brandBright,
                                            modifier = Modifier.size(14.dp),
                                        )
                                    }
                                }
                            }
                            if (apiMatchedCount == 0 && !showAutoRow) {
                                Text(
                                    text = "没有匹配的模型",
                                    color = colors.mutedForeground,
                                    fontSize = 12.sp,
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .padding(horizontal = 10.dp, vertical = 14.dp),
                                )
                            } else {
                            val showApiHeaders = allApiPrefixGroups.size > 1
                            filteredApiGroups.forEach { group ->
                                val expanded = when {
                                    !showApiHeaders || needle.isNotEmpty() || activeApiPrefix != "all" -> true
                                    expandedGroups.containsKey("api:${group.key}") -> expandedGroups["api:${group.key}"] == true
                                    collapseApiByDefault -> group.key == defaultExpandedApiKey
                                    else -> true
                                }
                                val hasSelected = group.entries.any { it.id == model }
                                if (showApiHeaders) {
                                    PrefixGroupHeaderRow(
                                        label = group.label,
                                        count = group.entries.size,
                                        expanded = expanded,
                                        hasActiveSelection = hasSelected && !expanded,
                                        highlightBrand = false,
                                        enabled = !busy,
                                        onToggle = {
                                            expandedGroups = expandedGroups + ("api:${group.key}" to !expanded)
                                        },
                                    )
                                }
                                if (expanded) {
                                    group.entries.forEach { entry ->
                                        val active = entry.id == model
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .clip(RoundedCornerShape(8.dp))
                                                .background(if (active) colors.muted else Color.Transparent)
                                                .clickable(enabled = !busy) {
                                                    onModel(entry.id)
                                                    onDismiss()
                                                }
                                                .padding(
                                                    start = if (showApiHeaders) 20.dp else 10.dp,
                                                    end = 10.dp,
                                                    top = 8.dp,
                                                    bottom = 8.dp,
                                                ),
                                        ) {
                                            Text(
                                                text = entry.displayLabel,
                                                color = colors.foreground,
                                                fontSize = 13.sp,
                                                fontWeight = if (active) FontWeight.Medium else FontWeight.Normal,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                                modifier = Modifier.weight(1f),
                                            )
                                            if (active) {
                                                Icon(
                                                    imageVector = Icons.Filled.Check,
                                                    contentDescription = null,
                                                    tint = colors.foreground,
                                                    modifier = Modifier.size(14.dp),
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

@Composable
private fun ModelSearchField(
    query: String,
    onQueryChange: (String) -> Unit,
    enabled: Boolean,
) {
    val colors = LocalWorkbenchColors.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .fillMaxWidth()
            .height(34.dp)
            .clip(RoundedCornerShape(8.dp))
            .background(colors.muted.copy(alpha = 0.55f))
            .border(1.dp, colors.border, RoundedCornerShape(8.dp))
            .padding(horizontal = 8.dp),
    ) {
        Icon(
            painter = painterResource(R.drawable.ic_lucide_search),
            contentDescription = null,
            tint = colors.mutedForeground,
            modifier = Modifier.size(13.dp),
        )
        Box(
            contentAlignment = Alignment.CenterStart,
            modifier = Modifier.weight(1f),
        ) {
            if (query.isEmpty()) {
                Text(
                    text = "搜索模型…",
                    color = colors.mutedForeground.copy(alpha = 0.75f),
                    fontSize = 12.sp,
                    maxLines = 1,
                )
            }
            BasicTextField(
                value = query,
                onValueChange = onQueryChange,
                enabled = enabled,
                singleLine = true,
                textStyle = TextStyle(color = colors.foreground, fontSize = 12.sp),
                cursorBrush = SolidColor(colors.brandBright),
                modifier = Modifier.fillMaxWidth(),
            )
        }
        if (query.isNotEmpty()) {
            Icon(
                imageVector = Icons.Filled.Clear,
                contentDescription = "清空搜索",
                tint = colors.mutedForeground,
                modifier = Modifier
                    .size(14.dp)
                    .clickable(enabled = enabled) { onQueryChange("") },
            )
        }
    }
}

@Composable
private fun <T> PrefixFilterRow(
    groups: List<ModelPrefixGroup<T>>,
    totalCount: Int,
    selectedPrefix: String,
    highlightBrand: Boolean,
    enabled: Boolean,
    onSelect: (String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .fillMaxWidth()
            .horizontalScroll(rememberScrollState()),
    ) {
        val allActive = selectedPrefix == "all"
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier
                .clip(RoundedCornerShape(7.dp))
                .background(
                    when {
                        allActive && highlightBrand -> colors.brand.copy(alpha = 0.16f)
                        allActive -> colors.muted
                        else -> Color.Transparent
                    },
                )
                .border(
                    1.dp,
                    if (allActive && highlightBrand) colors.brand.copy(alpha = 0.45f) else colors.border,
                    RoundedCornerShape(7.dp),
                )
                .clickable(enabled = enabled) { onSelect("all") }
                .padding(horizontal = 8.dp, vertical = 4.dp),
        ) {
            Text(
                text = "全部",
                color = when {
                    allActive && highlightBrand -> colors.brandBright
                    allActive -> colors.foreground
                    else -> colors.mutedForeground
                },
                fontSize = 11.5.sp,
                fontWeight = if (allActive) FontWeight.Medium else FontWeight.Normal,
            )
            Text(
                text = "$totalCount",
                color = colors.mutedForeground.copy(alpha = 0.8f),
                fontSize = 10.sp,
            )
        }
        groups.forEach { group ->
            val active = selectedPrefix == group.key
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier
                    .clip(RoundedCornerShape(7.dp))
                    .background(
                        when {
                            active && highlightBrand -> colors.brand.copy(alpha = 0.16f)
                            active -> colors.muted
                            else -> Color.Transparent
                        },
                    )
                    .border(
                        1.dp,
                        if (active && highlightBrand) colors.brand.copy(alpha = 0.45f) else colors.border,
                        RoundedCornerShape(7.dp),
                    )
                    .clickable(enabled = enabled) { onSelect(group.key) }
                    .padding(horizontal = 8.dp, vertical = 4.dp),
            ) {
                Text(
                    text = group.label,
                    color = when {
                        active && highlightBrand -> colors.brandBright
                        active -> colors.foreground
                        else -> colors.mutedForeground
                    },
                    fontSize = 11.5.sp,
                    fontWeight = if (active) FontWeight.Medium else FontWeight.Normal,
                )
                Text(
                    text = "${group.entries.size}",
                    color = colors.mutedForeground.copy(alpha = 0.8f),
                    fontSize = 10.sp,
                )
            }
        }
    }
}

@Composable
private fun PrefixGroupHeaderRow(
    label: String,
    count: Int,
    expanded: Boolean,
    hasActiveSelection: Boolean,
    highlightBrand: Boolean,
    enabled: Boolean,
    onToggle: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(7.dp))
            .clickable(enabled = enabled, onClick = onToggle)
            .padding(horizontal = 8.dp, vertical = 5.dp),
    ) {
        Icon(
            painter = painterResource(
                if (expanded) R.drawable.ic_lucide_chevron_down else R.drawable.ic_lucide_chevron_right,
            ),
            contentDescription = null,
            tint = colors.mutedForeground,
            modifier = Modifier.size(12.dp),
        )
        Text(
            text = label,
            color = colors.mutedForeground,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        if (hasActiveSelection) {
            Box(
                modifier = Modifier
                    .size(6.dp)
                    .clip(CircleShape)
                    .background(if (highlightBrand) colors.brandBright else colors.foreground),
            )
        }
        Box(
            modifier = Modifier
                .clip(RoundedCornerShape(4.dp))
                .background(colors.muted.copy(alpha = 0.8f))
                .padding(horizontal = 5.dp, vertical = 1.dp),
        ) {
            Text(
                text = "$count",
                color = colors.mutedForeground,
                fontSize = 10.sp,
            )
        }
    }
}

@Composable
private fun ThemedMenu(
    expanded: Boolean,
    onDismiss: () -> Unit,
    content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    DropdownMenu(
        expanded = expanded,
        onDismissRequest = onDismiss,
        shape = RoundedCornerShape(12.dp),
        containerColor = colors.popover,
        tonalElevation = 0.dp,
        shadowElevation = 8.dp,
        border = BorderStroke(1.dp, colors.border),
        content = content,
    )
}

@Composable
internal fun WorkbenchPopoverMenu(
    expanded: Boolean,
    onDismiss: () -> Unit,
    content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit,
) = ThemedMenu(expanded = expanded, onDismiss = onDismiss, content = content)

@Composable
internal fun WorkbenchDropdownMenu(
    expanded: Boolean,
    onDismiss: () -> Unit,
    content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit,
) = ThemedMenu(expanded = expanded, onDismiss = onDismiss, content = content)

@Composable
internal fun ThemedMenuItem(
    label: String,
    selected: Boolean = false,
    brand: Boolean = false,
    subtitle: String? = null,
    statusDotColor: Color? = null,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val tint = if (selected && brand) colors.brandBright else colors.popoverForeground
    DropdownMenuItem(
        text = {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (statusDotColor != null) {
                    Box(
                        modifier = Modifier
                            .size(7.dp)
                            .clip(CircleShape)
                            .background(statusDotColor),
                    )
                }
                Column(modifier = Modifier.widthIn(max = 200.dp)) {
                    Text(
                        text = label,
                        color = tint,
                        fontSize = 14.sp,
                        fontWeight = if (selected) FontWeight.Medium else FontWeight.Normal,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (!subtitle.isNullOrBlank()) {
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
        },
        trailingIcon = if (selected) {
            {
                Icon(
                    imageVector = Icons.Filled.Check,
                    contentDescription = null,
                    tint = tint,
                    modifier = Modifier.size(16.dp),
                )
            }
        } else {
            null
        },
        colors = MenuDefaults.itemColors(
            textColor = colors.popoverForeground,
            trailingIconColor = tint,
        ),
        modifier = Modifier.background(
            when {
                selected && brand -> colors.brand.copy(alpha = 0.14f)
                selected -> colors.menuHover
                else -> Color.Transparent
            },
        ),
        onClick = onClick,
    )
}

@Composable
private fun MenuSelect(
    icon: Painter,
    label: String,
    value: String,
    options: List<MenuOption>,
    enabled: Boolean,
    displayText: String? = null,
    pill: Boolean = false,
    highlightBrand: Boolean = false,
    showCaret: Boolean = false,
    onSelect: (String) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var expanded by remember { mutableStateOf(false) }
    val selected = options.firstOrNull { it.value == value }
    val fgTint = when {
        !enabled -> colors.mutedForeground.copy(alpha = 0.45f)
        highlightBrand -> colors.brandBright
        else -> colors.mutedForeground
    }
    val bgColor = when {
        !pill -> Color.Transparent
        highlightBrand -> colors.brand.copy(alpha = 0.15f)
        else -> colors.muted.copy(alpha = 0.75f)
    }

    Box {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(if (pill) 4.dp else 4.dp),
            modifier = Modifier
                .height(if (pill) 30.dp else 28.dp)
                .clip(if (pill) RoundedCornerShape(999.dp) else RoundedCornerShape(6.dp))
                .background(bgColor)
                .bouncyClickable(enabled = enabled, pressedScale = 0.95f) { expanded = true }
                .padding(horizontal = if (pill) 10.dp else 6.dp),
        ) {
            Icon(
                painter = icon,
                contentDescription = label,
                tint = fgTint,
                modifier = Modifier.size(if (pill) 13.dp else 14.dp),
            )
            Text(
                text = displayText ?: selected?.label ?: value.ifBlank { label },
                color = fgTint,
                fontSize = 12.sp,
                fontWeight = if (highlightBrand) FontWeight.Medium else FontWeight.Normal,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.widthIn(max = if (pill) 84.dp else 88.dp),
            )
            if (showCaret) {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_chevron_down),
                    contentDescription = null,
                    tint = fgTint.copy(alpha = if (enabled) 0.85f else 0.4f),
                    modifier = Modifier.size(11.dp),
                )
            }
        }
        ThemedMenu(
            expanded = expanded && enabled,
            onDismiss = { expanded = false },
        ) {
            options.forEach { option ->
                ThemedMenuItem(
                    label = option.label,
                    selected = option.value == value,
                    brand = highlightBrand,
                    onClick = {
                        expanded = false
                        onSelect(option.value)
                    },
                )
            }
        }
    }
}

@Composable
private fun VoiceListeningStrip(
    rmsLevel: Float = 0f,
    transcribing: Boolean = false,
    onStop: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val transition = rememberInfiniteTransition(label = "voice-strip")
    val pulse by transition.animateFloat(
        initialValue = 0.35f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 700, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse,
        ),
        label = "voice-dot-alpha",
    )
    val smoothRms by animateFloatAsState(
        targetValue = if (transcribing) 0.32f else rmsLevel.coerceIn(0.08f, 1f),
        animationSpec = tween(durationMillis = 120),
        label = "voice-rms-smooth",
    )
    val barWeights = listOf(0.55f, 0.85f, 1.0f, 0.78f, 0.50f)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .fillMaxWidth()
            .padding(bottom = 8.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(colors.brand.copy(alpha = 0.12f))
            .border(1.dp, colors.brandBright.copy(alpha = 0.24f), RoundedCornerShape(10.dp))
            .clickable(enabled = !transcribing, onClick = onStop)
            .padding(horizontal = 10.dp, vertical = 7.dp),
    ) {
        Box(
            modifier = Modifier
                .size(8.dp)
                .clip(CircleShape)
                .background(colors.brandBright.copy(alpha = pulse)),
        )
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(2.5.dp),
            modifier = Modifier.height(16.dp),
        ) {
            barWeights.forEachIndexed { idx, weight ->
                val phaseOffset = if (idx % 2 == 0) pulse else (1.35f - pulse).coerceIn(0.35f, 1f)
                val barHeight = (4f + 12f * smoothRms * weight * (0.65f + 0.35f * phaseOffset)).coerceIn(4f, 16f)
                Box(
                    modifier = Modifier
                        .width(2.5.dp)
                        .height(barHeight.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.brandBright),
                )
            }
        }
        Text(
            text = if (transcribing) "正在精修…" else "正在聆听…",
            color = colors.brandBright,
            fontSize = 12.sp,
            fontWeight = FontWeight.Medium,
            modifier = Modifier.weight(1f),
        )
        if (!transcribing) {
            Text(
                text = "完成",
                color = colors.onBrand,
                fontSize = 11.sp,
                fontWeight = FontWeight.Medium,
                modifier = Modifier
                    .clip(RoundedCornerShape(999.dp))
                    .background(colors.brand)
                    .padding(horizontal = 9.dp, vertical = 3.dp),
            )
        }
    }
}

@Composable
private fun ComposerPlusTray(
    busy: Boolean,
    ready: Boolean,
    shooting: Boolean,
    coordinator: Boolean,
    onPickAttachment: () -> Unit,
    onTakePhoto: () -> Unit,
    onCaptureScreen: () -> Unit,
    onToggleCoordinator: () -> Unit,
) {
    Column(
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .fillMaxWidth()
            .padding(top = 10.dp),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            ComposerTrayTile(
                icon = R.drawable.ic_lucide_paperclip,
                iconDesc = "添加附件",
                title = "上传附件",
                subtitle = "文件或图片",
                active = false,
                enabled = !busy,
                onClick = onPickAttachment,
                modifier = Modifier.weight(1f),
            )
            ComposerTrayTile(
                icon = R.drawable.ic_lucide_camera,
                iconDesc = "拍照",
                title = "拍照上传",
                subtitle = "相机拍图",
                active = false,
                enabled = ready && !busy,
                onClick = onTakePhoto,
                modifier = Modifier.weight(1f),
            )
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            ComposerTrayTile(
                icon = R.drawable.ic_lucide_scan,
                iconDesc = "截图",
                title = "屏幕截图",
                subtitle = if (shooting) "正在截图…" else "捕获当前画面",
                active = shooting,
                enabled = ready && !busy && !shooting,
                onClick = onCaptureScreen,
                modifier = Modifier.weight(1f),
            )
            ComposerTrayTile(
                icon = R.drawable.ic_lucide_zap,
                iconDesc = "主动唤醒",
                title = "主动唤醒",
                subtitle = if (coordinator) "已开启" else "仅事件触发",
                active = coordinator,
                enabled = !busy,
                onClick = onToggleCoordinator,
                modifier = Modifier.weight(1f),
            )
        }
    }
}

@Composable
private fun ComposerTrayTile(
    icon: Int,
    iconDesc: String,
    title: String,
    subtitle: String,
    active: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = modifier
            .clip(RoundedCornerShape(14.dp))
            .background(if (active) colors.brand.copy(alpha = 0.13f) else colors.muted.copy(alpha = 0.55f))
            .then(
                if (active) {
                    Modifier.border(0.75.dp, colors.brandBright.copy(alpha = 0.45f), RoundedCornerShape(14.dp))
                } else {
                    Modifier
                },
            )
            .bouncyClickable(enabled = enabled, pressedScale = 0.96f, onClick = onClick)
            .padding(horizontal = 11.dp, vertical = 12.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(32.dp)
                .clip(RoundedCornerShape(10.dp))
                .background(if (active) colors.brand.copy(alpha = 0.18f) else colors.card),
        ) {
            Icon(
                painter = painterResource(icon),
                contentDescription = iconDesc,
                tint = when {
                    !enabled -> colors.mutedForeground.copy(alpha = 0.4f)
                    active -> colors.brandBright
                    else -> colors.foreground
                },
                modifier = Modifier.size(16.dp),
            )
        }
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = title,
                color = if (enabled) colors.foreground else colors.mutedForeground.copy(alpha = 0.5f),
                fontSize = 13.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = subtitle,
                color = if (active) colors.brandBright else colors.mutedForeground,
                fontSize = 11.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
internal fun PhoneBar(
    surface: Color? = null,
    bottomBorder: Boolean = false,
    largeTitle: Boolean = false,
    navigation: (@Composable () -> Unit)? = null,
    title: String,
    subtitle: String = "",
    onTitle: (() -> Unit)? = null,
    actions: @Composable () -> Unit = {},
) {
    val colors = LocalWorkbenchColors.current
    val typo = LocalWorkbenchTypography.current
    val borderAlpha by animateFloatAsState(
        targetValue = if (bottomBorder) 0.75f else 0f,
        animationSpec = tween(durationMillis = 180),
        label = "phonebar-border-alpha",
    )
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(surface ?: colors.background)
            .statusBarsPadding(),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .fillMaxWidth()
                .height(if (largeTitle) 60.dp else 56.dp)
                .padding(
                    start = if (navigation == null) 16.dp else 10.dp,
                    end = 14.dp,
                ),
        ) {
            if (navigation != null) {
                Box(contentAlignment = Alignment.CenterStart) {
                    navigation.invoke()
                }
            }
            Column(
                modifier = Modifier
                    .weight(1f)
                    .clip(RoundedCornerShape(10.dp))
                    .then(
                        if (onTitle == null) {
                            Modifier
                        } else {
                            Modifier
                                .clickable(onClick = onTitle)
                                .padding(horizontal = 4.dp, vertical = 3.dp)
                        },
                    ),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    Text(
                        text = title,
                        color = colors.foreground,
                        style = if (largeTitle) typo.pageTitle else typo.barTitle,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    if (onTitle != null) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_chevron_down),
                            contentDescription = null,
                            tint = colors.mutedForeground.copy(alpha = 0.72f),
                            modifier = Modifier.size(14.dp),
                        )
                    }
                }
                if (subtitle.isNotBlank()) {
                    Text(
                        text = subtitle,
                        color = colors.mutedForeground,
                        fontSize = 12.5.sp,
                        lineHeight = 16.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(top = if (largeTitle) 1.dp else 0.dp),
                    )
                }
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.padding(start = 8.dp),
            ) { actions() }
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(0.6.dp)
                .background(colors.border.copy(alpha = borderAlpha)),
        )
    }
}

@Composable
private fun WorkbenchTabBar(
    selected: WorkbenchSection,
    unreadNotices: Int = 0,
    runningAgents: Int = 0,
    onSelect: (WorkbenchSection) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    Column(
        modifier = modifier
            .background(colors.card.copy(alpha = 0.98f))
            .navigationBarsPadding(),
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(0.6.dp)
                .background(colors.border.copy(alpha = 0.62f)),
        )
        Row(
            horizontalArrangement = Arrangement.SpaceEvenly,
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .fillMaxWidth()
                .height(62.dp)
                .padding(horizontal = 6.dp),
        ) {
            TabButton(
                label = "消息",
                icon = painterResource(R.drawable.ic_lucide_message_square),
                selected = selected == WorkbenchSection.Messages,
                badgeCount = unreadNotices,
                activeDot = unreadNotices == 0 && runningAgents > 0,
                modifier = Modifier.weight(1f),
            ) {
                haptics.tick()
                onSelect(WorkbenchSection.Messages)
            }
            TabButton(
                label = "通讯录",
                icon = painterResource(R.drawable.ic_lucide_users),
                selected = selected == WorkbenchSection.Contacts,
                modifier = Modifier.weight(1f),
            ) {
                haptics.tick()
                onSelect(WorkbenchSection.Contacts)
            }
            TabButton(
                label = "应用",
                icon = painterResource(R.drawable.ic_lucide_layout_grid),
                selected = selected == WorkbenchSection.Apps,
                modifier = Modifier.weight(1f),
            ) {
                haptics.tick()
                onSelect(WorkbenchSection.Apps)
            }
            TabButton(
                label = "文件",
                icon = painterResource(R.drawable.ic_lucide_folder),
                selected = selected == WorkbenchSection.Files,
                modifier = Modifier.weight(1f),
            ) {
                haptics.tick()
                onSelect(WorkbenchSection.Files)
            }
            TabButton(
                label = "设置",
                icon = painterResource(R.drawable.ic_lucide_settings),
                selected = selected == WorkbenchSection.Settings,
                modifier = Modifier.weight(1f),
            ) {
                haptics.tick()
                onSelect(WorkbenchSection.Settings)
            }
        }
    }
}

@Composable
private fun TabButton(
    label: String,
    icon: Painter,
    selected: Boolean,
    badgeCount: Int = 0,
    activeDot: Boolean = false,
    modifier: Modifier,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val light = colors.background.luminance() > 0.5f
    val activeTint = if (light) colors.brand else colors.brandBright
    val tabTint by animateColorAsState(
        targetValue = if (selected) activeTint else colors.mutedForeground.copy(alpha = 0.85f),
        animationSpec = tween(durationMillis = 160),
        label = "tab-tint",
    )
    val pillBg by animateColorAsState(
        targetValue = if (selected) colors.brand.copy(alpha = if (light) 0.12f else 0.18f) else Color.Transparent,
        animationSpec = tween(durationMillis = 180),
        label = "tab-pill",
    )
    val iconScale by animateFloatAsState(
        targetValue = if (selected) 1.06f else 1f,
        animationSpec = spring(
            dampingRatio = Spring.DampingRatioMediumBouncy,
            stiffness = Spring.StiffnessMedium,
        ),
        label = "tab-icon-scale",
    )
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
        modifier = modifier
            .height(62.dp)
            .bouncyClickable(pressedScale = 0.93f, onClick = onClick)
            .padding(vertical = 4.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .width(50.dp)
                .height(30.dp),
        ) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .width(44.dp)
                    .height(29.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(pillBg),
            ) {
                Icon(
                    painter = icon,
                    contentDescription = null,
                    tint = tabTint,
                    modifier = Modifier
                        .size(19.dp)
                        .graphicsLayer {
                            scaleX = iconScale
                            scaleY = iconScale
                        },
                )
            }
            if (badgeCount > 0) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .offset(x = 4.dp, y = (-2).dp)
                        .clip(CircleShape)
                        .background(colors.destructive)
                        .border(1.5.dp, colors.card, CircleShape)
                        .padding(horizontal = 4.5.dp, vertical = 1.dp),
                ) {
                    Text(
                        text = if (badgeCount > 99) "99+" else "$badgeCount",
                        color = Color.White,
                        fontSize = 9.sp,
                        lineHeight = 10.sp,
                        fontWeight = FontWeight.Bold,
                    )
                }
            } else if (activeDot) {
                Box(
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .padding(end = 5.dp, top = 2.dp)
                        .size(7.dp)
                        .clip(CircleShape)
                        .background(colors.statusRunning)
                        .border(1.2.dp, colors.card, CircleShape),
                )
            }
        }
        Text(
            text = label,
            color = tabTint,
            fontSize = 11.sp,
            lineHeight = 14.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
            modifier = Modifier.padding(top = 3.dp),
        )
    }
}

@Composable
internal fun SearchField(
    value: String,
    onValueChange: (String) -> Unit,
    placeholder: String,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    bordered: Boolean = false,
) {
    val colors = LocalWorkbenchColors.current
    val light = colors.background.luminance() > 0.5f
    val focusAccent = if (light) colors.brand else colors.brandBright
    var focused by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(14.dp)
    val bgColor by animateColorAsState(
        targetValue = when {
            focused -> colors.card
            bordered -> colors.muted.copy(alpha = 0.62f)
            else -> colors.muted.copy(alpha = 0.78f)
        },
        animationSpec = tween(durationMillis = 160),
        label = "search-bg",
    )
    val borderColor by animateColorAsState(
        targetValue = when {
            focused -> focusAccent.copy(alpha = 0.65f)
            bordered -> colors.border.copy(alpha = 0.45f)
            else -> Color.Transparent
        },
        animationSpec = tween(durationMillis = 160),
        label = "search-border",
    )
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier
            .height(42.dp)
            .clip(shape)
            .background(bgColor)
            .border(if (focused) 1.2.dp else 0.75.dp, borderColor, shape)
            .padding(start = 13.dp, end = 8.dp),
    ) {
        Icon(
            painter = painterResource(R.drawable.ic_lucide_search),
            contentDescription = null,
            tint = if (focused) focusAccent else colors.mutedForeground.copy(alpha = 0.85f),
            modifier = Modifier.size(16.dp),
        )
        Spacer(modifier = Modifier.width(8.dp))
        BasicTextField(
            value = value,
            onValueChange = onValueChange,
            enabled = enabled,
            singleLine = true,
            textStyle = TextStyle(color = colors.foreground, fontSize = 14.5.sp),
            cursorBrush = SolidColor(colors.brandBright),
            modifier = Modifier
                .weight(1f)
                .onFocusChanged { focused = it.isFocused }
                .padding(vertical = 6.dp),
            decorationBox = { inner ->
                Box {
                    if (value.isBlank()) {
                        Text(
                            text = placeholder,
                            color = colors.mutedForeground.copy(alpha = 0.85f),
                            fontSize = 14.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    inner()
                }
            },
        )
        AnimatedVisibility(
            visible = value.isNotBlank(),
            enter = scaleIn(initialScale = 0.7f, animationSpec = tween(140)) + fadeIn(tween(140)),
            exit = scaleOut(targetScale = 0.7f, animationSpec = tween(110)) + fadeOut(tween(110)),
        ) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .size(30.dp)
                    .clip(CircleShape)
                    .clickable { onValueChange("") },
            ) {
                Icon(
                    imageVector = Icons.Filled.Clear,
                    contentDescription = "清除搜索",
                    tint = colors.mutedForeground,
                    modifier = Modifier.size(16.dp),
                )
            }
        }
    }
}

@Composable
internal fun Face(
    name: String,
    seed: String,
    mine: Boolean = false,
    size: Dp,
    fontSize: TextUnit,
    running: Boolean = false,
    activity: AvatarActivity = AvatarActivity.Idle,
) {
    AstmoraVectorFace(
        name = name,
        seed = seed,
        mine = mine,
        size = size,
        fontSize = fontSize,
        running = running,
        activity = activity,
    )
}

@Composable
internal fun IconButton(
    tint: Color,
    onClick: () -> Unit,
    enabled: Boolean = true,
    circle: Boolean = false,
    size: Dp = 32.dp,
    content: @Composable () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(size)
            .clip(if (circle) CircleShape else RoundedCornerShape(8.dp))
            .background(if (circle) colors.muted else Color.Transparent)
            .bouncyClickable(enabled = enabled, pressedScale = 0.88f, onClick = onClick),
    ) { content() }
}

@Composable
internal fun CardShell(content: @Composable () -> Unit) {
    val colors = LocalWorkbenchColors.current
    val radius = LocalWorkbenchRadius.current
    val shape = RoundedCornerShape(radius.lgDp)
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .clip(shape)
            .background(colors.card)
            .border(0.75.dp, colors.border.copy(alpha = 0.65f), shape),
    ) { content() }
}

@Composable
internal fun TonalPillButton(
    label: String,
    enabled: Boolean = true,
    container: Color? = null,
    content: Color? = null,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .height(34.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(
                if (!enabled) {
                    colors.muted
                } else {
                    container ?: colors.brand.copy(alpha = 0.14f)
                },
            )
            .bouncyClickable(enabled = enabled, pressedScale = 0.95f, onClick = onClick)
            .padding(horizontal = 13.dp),
    ) {
        Text(
            text = label,
            color = if (enabled) {
                content ?: colors.brandBright
            } else {
                colors.mutedForeground
            },
            fontSize = 12.5.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

@Composable
internal fun SmallButton(
    label: String,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .height(34.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(if (enabled) colors.brand else colors.muted)
            .bouncyClickable(enabled = enabled, pressedScale = 0.95f, onClick = onClick)
            .padding(horizontal = 13.dp),
    ) {
        Text(
            text = label,
            color = if (enabled) colors.onBrand else colors.mutedForeground,
            fontSize = 12.5.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

@Composable
internal fun TextButton(
    label: String,
    color: Color? = null,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val destructive = color == colors.destructive
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .height(34.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(Color.Transparent)
            .border(
                0.75.dp,
                if (destructive) colors.destructive.copy(alpha = 0.35f) else colors.borderAccent.copy(alpha = 0.8f),
                RoundedCornerShape(10.dp),
            )
            .bouncyClickable(enabled = enabled, pressedScale = 0.95f, onClick = onClick)
            .padding(horizontal = 12.dp),
    ) {
        Text(
            text = label,
            color = if (enabled) color ?: colors.foreground else colors.mutedForeground.copy(alpha = 0.5f),
            fontSize = 12.5.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

@Composable
internal fun EmptyText(text: String, color: Color) {
    Text(
        text = text,
        color = color,
        fontSize = 14.sp,
        modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
    )
}

@Composable
private fun ShareTargetDialog(
    share: WorkbenchIncomingShare,
    agents: List<AgentSummary>,
    onDismiss: () -> Unit,
    onSelectAgent: (AgentSummary) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val summaryParts = buildList {
        val snippet = share.text.trim().replace(Regex("\\s+"), " ").take(90)
        if (snippet.isNotBlank()) add(snippet)
        if (share.uris.isNotEmpty()) add("${share.uris.size} 个共享文件")
    }
    Dialog(onDismissRequest = onDismiss) {
        Column(
            verticalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(16.dp))
                .background(colors.popover)
                .border(1.dp, colors.borderAccent, RoundedCornerShape(16.dp))
                .padding(18.dp),
        ) {
            Text(
                text = "发送到智能体",
                color = colors.foreground,
                fontSize = 16.sp,
                fontWeight = FontWeight.Medium,
            )
            if (summaryParts.isNotEmpty()) {
                Text(
                    text = summaryParts.joinToString(" · "),
                    color = colors.mutedForeground,
                    fontSize = 12.5.sp,
                    lineHeight = 18.sp,
                    maxLines = 3,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.muted.copy(alpha = 0.72f))
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                )
            }
            if (agents.isEmpty()) {
                Text(
                    text = "成员列表尚未就绪，请先回到消息页刷新成员后重试。",
                    color = colors.mutedForeground,
                    fontSize = 13.sp,
                )
            } else {
                Column(
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(max = 300.dp)
                        .verticalScroll(rememberScrollState()),
                ) {
                    agents.forEach { agent ->
                        val title = displayName(agent)
                        val roleLine = agentSubtitle(agent).ifBlank { "智能体" }
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(11.dp))
                                .background(colors.card.copy(alpha = 0.85f))
                                .border(1.dp, colors.border, RoundedCornerShape(11.dp))
                                .bouncyClickable(pressedScale = 0.98f) {
                                    haptics.tick()
                                    onSelectAgent(agent)
                                }
                                .padding(horizontal = 10.dp, vertical = 9.dp),
                        ) {
                            Face(name = title, seed = agent.id, size = 34.dp, fontSize = 13.sp)
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = title,
                                    color = colors.foreground,
                                    fontSize = 14.sp,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    text = roleLine,
                                    color = colors.mutedForeground,
                                    fontSize = 11.5.sp,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    }
                }
            }
            Row(
                horizontalArrangement = Arrangement.End,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(34.dp)
                        .widthIn(min = 76.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .border(1.dp, colors.border, RoundedCornerShape(8.dp))
                        .clickable {
                            haptics.tick()
                            onDismiss()
                        }
                        .padding(horizontal = 12.dp),
                ) {
                    Text(
                        text = "取消",
                        color = colors.foreground,
                        fontSize = 13.5.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
        }
    }
}

internal fun displayName(agent: AgentSummary): String {
    val nickname = agent.nickname.trim()
    if (nickname.isNotBlank()) return nickname
    val name = agent.name.trim()
    if (name.isNotBlank() && name != agent.id) return name
    return agent.role.trim().ifBlank { name.ifBlank { agent.id } }
}

internal fun toTranscriptSearchHit(
    row: ServerHistorySearchHit,
    needle: String,
): TranscriptSearchHit? {
    val role = row.role.trim().lowercase(Locale.ROOT)
    if (role != "user" && role != "assistant") return null
    val trimmed = row.content.trim()
    if (trimmed.isEmpty()) return null
    val looksLikeJsonReceipt = (trimmed.startsWith("{") && trimmed.endsWith("}") && trimmed.contains("\"ok\":")) ||
        trimmed.startsWith("{\"ok\":") ||
        trimmed.startsWith("[{\"")
    if (looksLikeJsonReceipt) return null
    if (
        trimmed.startsWith("[系统唤醒]") ||
        trimmed.startsWith("[内部通知]") ||
        trimmed.startsWith("[定时任务]") ||
        trimmed.startsWith("[后台收件箱]") ||
        trimmed.startsWith("[收件箱]")
    ) {
        return null
    }
    val clean = plainText(trimmed).replace(Regex("\\s+"), " ").trim()
    if (clean.isBlank()) return null
    val trimmedNeedle = needle.trim()
    val snippet = if (trimmedNeedle.isNotEmpty()) {
        val idx = clean.lowercase(Locale.getDefault())
            .indexOf(trimmedNeedle.lowercase(Locale.getDefault()))
        if (idx >= 0) {
            val start = (idx - 16).coerceAtLeast(0)
            val end = (idx + trimmedNeedle.length + 44).coerceAtMost(clean.length)
            val prefix = if (start > 0) "…" else ""
            val suffix = if (end < clean.length) "…" else ""
            prefix + clean.substring(start, end) + suffix
        } else {
            clean.take(120)
        }
    } else {
        clean.take(120)
    }
    return TranscriptSearchHit(
        agentId = row.agentId,
        sessionId = row.sessionId,
        snippet = snippet,
        at = row.createdAt,
    )
}

internal fun agentSubtitle(agent: AgentSummary): String {
    val title = displayName(agent)
    val role = agent.role.trim()
    if (role.isNotBlank() && role != title) return role
    return when (agent.status) {
        "running" -> "正在忙"
        "failed" -> "出错了"
        else -> ""
    }
}

private fun stepFromText(
    id: String,
    detail: String,
    body: String = "",
    ok: Boolean? = null,
): TraceStep {
    val fallbackLine = body.trim().lines().firstOrNull().orEmpty()
    val safeFallback = fallbackLine.takeIf { !it.startsWith("{") && !it.startsWith("[") }.orEmpty()
    val line = detail.trim().ifBlank { safeFallback }.ifBlank { "工具调用" }
    val full = body.trim().ifBlank { line }
    val failed = ok == false || receiptFailed(full)
    val executed = Regex("^执行\\s+([\\s\\S]+)$").find(line)
    if (executed != null) {
        return TraceStep(
            id = id,
            title = "执行",
            summary = executed.groupValues[1].replace(Regex("\\s+"), " ").trim(),
            body = full,
            failed = failed,
        )
    }
    val space = line.indexOf(' ')
    if (space > 0 && space <= 8) {
        return TraceStep(
            id = id,
            title = line.take(space),
            summary = line.drop(space + 1).trim(),
            body = full,
            failed = failed,
        )
    }
    return TraceStep(id = id, title = line, summary = "", body = full, failed = failed)
}

private fun stageNote(entry: ChatMessage): String {
    val detail = entry.detail.trim()
    if (!detail.startsWith("进入") && detail != "结束当前阶段") return ""
    return entry.text
        .lineSequence()
        .map { it.trim() }
        .firstOrNull { it.startsWith("进入") || it == "结束当前阶段" }
        ?: detail
}

internal fun compressionNote(text: String): String {
    val raw = text.trim()
    if (raw.isEmpty() || Regex("^已按 id 移除 \\d+ 条记录。$").matches(raw)) return "已压缩较早的对话。"
    return raw
}

internal fun compactionBadgeLabel(text: String): String {
    val match = Regex("(\\d+)\\s*条").find(text)
    return if (match != null) "上下文已压缩（${match.groupValues[1]} 条记录）" else "上下文已压缩"
}

internal data class InternalWakeResult(
    val humanText: String? = null,
    val wakeLabel: String? = null,
)

private val inboxHeaderRegex = Regex("^收件箱\\s+\\d+\\s+封。")
private val inboxItemStartRegex = Regex("^\\d+\\.\\s+来自\\s+")
private val inboxHumanItemRegex = Regex("^\\d+\\.\\s+来自\\s+user\\s+")
private val inboxChildWindowRegex = Regex("子窗口\\s+`[^`]+`（([^，）]+)")

internal data class AndroidSystemInjectedMeta(
    val badge: String,
    val preview: String,
)

private val androidSystemInjectedRules: List<Pair<List<String>, String>> = listOf(
    listOf("[主脑调度指令") to "主脑指令",
    listOf("[事件 · 执行脑回报汇总]") to "执行脑汇报",
    listOf("[Delegation Completed]") to "后台委派回调",
    listOf("[Background Fork Completed]", "[后台子任务回调]") to "后台子任务回调",
    listOf("[Escalation from ") to "专家上报协商",
    listOf("[Collab message from ") to "协作消息",
    listOf("[Scheduled Wake", "[Scheduled Task]", "[Scheduled Reminder]", "[定时任务]", "[Schedule Triggered]") to "定时任务触发",
    listOf("[Soul Takeover ") to "重启接管恢复",
    listOf("[系统唤醒]") to "系统唤醒",
    listOf("[内部通知]") to "内部通知",
    listOf("[后台收件箱]", "[收件箱]") to "收件箱消息",
    listOf(
        "[System continuation]",
        "[System wrap-up]",
        "[System focus]",
        "[Attention Gate]",
        "[Triad wrap-up]",
    ) to "系统调度提示",
)

internal fun classifyAndroidSystemInjectedMessage(text: String): AndroidSystemInjectedMeta? {
    val trimmed = text.trimStart()
    if (!trimmed.startsWith("[")) return null
    for ((prefixes, badge) in androidSystemInjectedRules) {
        val hit = prefixes.firstOrNull { trimmed.startsWith(it) } ?: continue
        val rawRest = trimmed.substring(hit.length)
        val closeBracket = rawRest.indexOf(']')
        val body = if (!hit.endsWith("]") && closeBracket != -1) {
            rawRest.substring(closeBracket + 1).trim()
        } else {
            rawRest.trim()
        }
        val preview = if (body.isBlank()) {
            hit
        } else {
            val lines = body.lines()
                .map { it.replace(Regex("^#{1,6}\\s*"), "").replace(Regex("^[-*]\\s*"), "").trim() }
                .filter { it.isNotEmpty() && !it.startsWith("]") }
            val digestHeaderRegex = Regex("^以下\\s*(\\d+)\\s*项后台执行脑结果待你向主人消化汇报")
            val digestBatchCount = if (hit == "[事件 · 执行脑回报汇总]") {
                lines.firstOrNull()?.let { digestHeaderRegex.find(it)?.groupValues?.getOrNull(1)?.toIntOrNull() }
                    ?.takeIf { it > 1 }
            } else {
                null
            }
            val rawCandidate = lines.firstOrNull {
                !it.startsWith("原任务：") &&
                    !it.startsWith("目标：") &&
                    !digestHeaderRegex.containsMatchIn(it)
            } ?: lines.firstOrNull() ?: body
            val cleaned = rawCandidate
                .replace(Regex("\\*\\*(.+?)\\*\\*"), "$1")
                .replace(Regex("\\s*\\(`(?:dir|fb|sched)_[a-zA-Z0-9_-]+`\\)"), "")
                .trim()
            val candidate = if (digestBatchCount != null && cleaned.isNotEmpty()) {
                "$cleaned 等 ${digestBatchCount} 项"
            } else {
                cleaned
            }
            if (candidate.length > 48) candidate.take(47) + "…" else candidate
        }
        return AndroidSystemInjectedMeta(badge = badge, preview = preview)
    }
    return null
}

internal fun parseInternalWake(entry: ChatMessage): InternalWakeResult {
    val stop = entry.stop.trim()
    if (stop.isEmpty()) return InternalWakeResult(humanText = entry.text)
    if (stop == "inbox") {
        val rawLines = entry.text.trim().split('\n')
        if (rawLines.size >= 2 && inboxHeaderRegex.containsMatchIn(rawLines[0])) {
            val rest = rawLines.drop(1)
            val itemStarts = rest.filter { inboxItemStartRegex.containsMatchIn(it) }
            val allHuman = itemStarts.isNotEmpty() && itemStarts.all { inboxHumanItemRegex.containsMatchIn(it) }
            if (allHuman) {
                val cleaned = rest.joinToString("\n") { line ->
                    line.replaceFirst(inboxHumanItemRegex, "")
                }.trim()
                return InternalWakeResult(humanText = cleaned.ifEmpty { entry.text })
            }
        }
        val childMatch = inboxChildWindowRegex.find(entry.text)
        val childRole = childMatch?.groupValues?.getOrNull(1)?.trim().orEmpty()
        if (childRole.isNotEmpty()) {
            return InternalWakeResult(wakeLabel = "子窗口回执 · $childRole")
        }
        return InternalWakeResult(wakeLabel = "收到窗口消息")
    }
    if (stop == "handoff") return InternalWakeResult(wakeLabel = "收到任务派单")
    if (stop == "schedule") return InternalWakeResult(wakeLabel = "定时唤醒")
    return InternalWakeResult(wakeLabel = "系统唤醒")
}

internal fun threadLines(entries: List<ChatMessage>): List<ThreadLine> {
    val lines = mutableListOf<ThreadLine>()
    val tools = mutableListOf<ChatMessage>()
    var toolAt = ""
    var pendingStart = ""

    fun takeSteps(): List<TraceStep> {
        val steps = tools.mapIndexed { index, item ->
            stepFromText(item.id.ifBlank { "tool-$index" }, item.detail, item.text, item.ok)
        }
        tools.clear()
        return steps
    }

    fun note(
        id: String,
        text: String,
        at: String,
        steps: List<TraceStep>,
        compaction: Boolean = false,
        wakeLabel: String = "",
    ) {
        lines.add(
            ThreadLine(
                id = id,
                side = MessageSide.Note,
                text = text,
                at = at,
                steps = steps,
                compaction = compaction,
                wakeLabel = wakeLabel,
            ),
        )
    }

    entries.forEach { entry ->
        if (entry.kind == "tool" || entry.kind == "tool_result") {
            val stage = stageNote(entry)
            if (stage.isNotEmpty()) {
                val steps = takeSteps()
                if (steps.isNotEmpty()) note("tools-${entry.id}", "", entry.at, steps)
                note(entry.id, stage, entry.at, emptyList())
                return@forEach
            }
            tools.add(entry)
            toolAt = entry.at
            return@forEach
        }
        if (entry.kind == "system") return@forEach
        if (entry.kind == "assistant" && entry.text.isBlank() && entry.stop.isBlank()) {
            return@forEach
        }
        val steps = takeSteps()
        if (entry.kind == "user" && entry.at.isNotBlank()) pendingStart = entry.at
        if (entry.kind == "compression") {
            if (steps.isNotEmpty()) note("tools-${entry.id}", "", entry.at, steps)
            val text = compressionNote(entry.text)
            val previous = lines.lastOrNull()
            if (previous?.side == MessageSide.Note && previous.text == text) return@forEach
            note(entry.id, text, entry.at, emptyList(), compaction = true)
            return@forEach
        }
        if (entry.kind == "user" && steps.isNotEmpty()) {
            note("tools-${entry.id}", "", entry.at, steps)
        }
        if (entry.text.isBlank()) {
            if (entry.kind == "assistant" && steps.isNotEmpty()) {
                note(entry.id, "", entry.at, steps)
            }
            return@forEach
        }
        if (entry.kind == "assistant" && entry.stop == "inbox") {
            if (steps.isNotEmpty()) note(entry.id, "", entry.at, steps)
            return@forEach
        }
        if (entry.kind == "user" && entry.stop.isNotBlank()) {
            val parsed = parseInternalWake(entry)
            if (parsed.wakeLabel != null) {
                note(entry.id, entry.text, entry.at, emptyList(), wakeLabel = parsed.wakeLabel)
                return@forEach
            }
            lines.add(
                ThreadLine(
                    id = entry.id,
                    side = MessageSide.Mine,
                    text = parsed.humanText ?: entry.text,
                    at = entry.at,
                    source = entry.deviceName.ifBlank { deviceKindLabel(entry.deviceKind) },
                ),
            )
            return@forEach
        }
        if (entry.kind == "user") {
            val injectedMeta = classifyAndroidSystemInjectedMessage(entry.text)
            if (injectedMeta != null) {
                note(
                    id = entry.id,
                    text = entry.text,
                    at = entry.at,
                    steps = emptyList(),
                    wakeLabel = "${injectedMeta.badge} · ${injectedMeta.preview}",
                )
                return@forEach
            }
        }
        val startedAt = if (entry.kind == "assistant") pendingStart else ""
        if (entry.kind == "assistant") pendingStart = ""
        lines.add(
            ThreadLine(
                id = entry.id,
                side = if (entry.kind == "user") MessageSide.Mine else MessageSide.Theirs,
                text = entry.text,
                at = entry.at,
                startedAt = startedAt,
                steps = if (entry.kind == "assistant") steps else emptyList(),
                source = if (entry.kind == "user") {
                    entry.deviceName.ifBlank { deviceKindLabel(entry.deviceKind) }
                } else {
                    ""
                },
            ),
        )
    }
    val leftover = takeSteps()
    if (leftover.isNotEmpty()) note("tools-tail", "", toolAt, leftover)
    return lines
}

private val plainHeadingRegex = Regex("(?m)^#{1,6}\\s+")
private val plainRuleRegex = Regex("(?m)^\\s*(?:---+|_{3,}|\\*\\*\\*+)\\s*$")
private val plainQuoteRegex = Regex("(?m)^\\s*>\\s*(?:\\[!(?:NOTE|TIP|IMPORTANT|WARNING|CAUTION)])?\\s*", RegexOption.IGNORE_CASE)
private val plainFenceOpenRegex = Regex("`{3,}[a-zA-Z0-9_-]*\\n?")
private val plainFenceCloseRegex = Regex("`{3,}")
private val plainImageRegex = Regex("!\\[([^\\]\\n]*)]\\([^)\\s]+\\)")
private val plainWhitespaceRegex = Regex("\\s+")

internal fun plainText(text: String): String {
    if (text.isBlank()) return ""
    val blockStripped = text
        .replace(plainHeadingRegex, "")
        .replace(plainRuleRegex, " ")
        .replace(plainQuoteRegex, "")
        .replace(plainFenceOpenRegex, "")
        .replace(plainFenceCloseRegex, "")
        .replace(plainImageRegex, "$1")
    return stripInlineMarkdownLinear(blockStripped)
        .replace(plainWhitespaceRegex, " ")
        .trim()
}

internal fun parseIso(value: String): Date? {
    if (value.isBlank()) return null
    return try {
        val parser = SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss", Locale.US)
        parser.timeZone = TimeZone.getTimeZone("UTC")
        parser.parse(value.substringBefore('.').trimEnd('Z'))
    } catch (_: Exception) {
        null
    }
}

internal fun sameDay(left: Date, right: Date): Boolean {
    val format = SimpleDateFormat("yyyy-MM-dd", Locale.getDefault())
    return format.format(left) == format.format(right)
}

internal fun clock(date: Date): String =
    SimpleDateFormat("HH:mm", Locale.getDefault()).format(date)

internal fun shortUpdatedAt(iso: String): String {
    val date = parseIso(iso) ?: return ""
    val now = Date()
    if (sameDay(date, now)) return clock(date)
    val calendar = java.util.Calendar.getInstance()
    calendar.time = now
    calendar.add(java.util.Calendar.DATE, -1)
    return if (sameDay(date, calendar.time)) {
        "昨天"
    } else {
        SimpleDateFormat("M/d", Locale.getDefault()).format(date)
    }
}

private fun stampBetween(previous: ThreadLine?, line: ThreadLine): String {
    val date = parseIso(line.at) ?: return ""
    val earlier = previous?.let { parseIso(it.at) }
    if (earlier != null && sameDay(date, earlier)) {
        val gap = date.time - earlier.time
        if (gap in 0 until 5 * 60 * 1000) return ""
        return clock(date)
    }
    val now = Date()
    return if (sameDay(date, now)) {
        clock(date)
    } else {
        SimpleDateFormat("M/d", Locale.getDefault()).format(date)
    }
}

private fun durationLabel(startedAt: String, endedAt: String): String {
    val start = parseIso(startedAt) ?: return ""
    val end = parseIso(endedAt) ?: return ""
    if (end.before(start)) return ""
    return "工作了 ${formatDuration(end.time - start.time)}"
}

private fun formatDuration(durationMs: Long): String {
    if (durationMs < 0) return "0s"
    val totalSeconds = durationMs / 1000.0
    if (totalSeconds < 60) return "${totalSeconds.toInt()}s"
    val totalMinutes = (totalSeconds / 60).toInt()
    if (totalMinutes < 60) {
        val seconds = totalSeconds.toInt() % 60
        return if (seconds == 0) "${totalMinutes}m" else "${totalMinutes}m ${seconds}s"
    }
    val hours = totalMinutes / 60
    val minutes = totalMinutes % 60
    return if (minutes == 0) "${hours}h" else "${hours}h ${minutes}m"
}

private fun previewEntry(entries: List<ChatMessage>): ChatMessage? =
    entries.lastOrNull { entry ->
        if (entry.kind != "user" && entry.kind != "assistant") return@lastOrNull false
        if (entry.stop == "inbox") return@lastOrNull false
        if (entry.kind == "user" && entry.stop.isNotBlank() && parseInternalWake(entry).wakeLabel != null) {
            return@lastOrNull false
        }
        plainText(entry.text).isNotBlank()
    }

internal fun previewOf(entries: List<ChatMessage>): String {
    val entry = previewEntry(entries) ?: return ""
    val text = plainText(entry.text)
    if (text.isBlank()) return ""
    return if (entry.kind == "user") "你：${text.take(80)}" else text.take(80)
}

internal fun previewAt(entries: List<ChatMessage>): String = previewEntry(entries)?.at.orEmpty()

private data class MergedJournal(val messages: List<ChatMessage>, val keptOlder: Boolean)

private fun mergeJournal(existing: List<ChatMessage>, tail: List<ChatMessage>): MergedJournal {
    if (tail.isEmpty()) return MergedJournal(existing, existing.isNotEmpty())
    if (existing.isEmpty()) return MergedJournal(tail, false)
    val anchor = tail.first().id
    val index = if (anchor.isBlank()) -1 else existing.indexOfFirst { it.id == anchor }
    if (index > 0) return MergedJournal(existing.take(index) + tail, true)
    return MergedJournal(tail, false)
}

internal const val INTELLIGENCE_HUB_AGENT_ID = "intelligence-hub"

internal fun splitPinnedHubAgent(
    visible: List<AgentSummary>,
): Pair<AgentSummary?, List<AgentSummary>> {
    val pinnedHub = visible.firstOrNull { it.id == INTELLIGENCE_HUB_AGENT_ID }
        ?: return null to visible
    val remaining = visible.filterNot { it.id == INTELLIGENCE_HUB_AGENT_ID }
    return pinnedHub to remaining
}

internal fun filterVisibleAgents(
    sorted: List<AgentSummary>,
    resolvedPreviews: Map<String, RosterPreview?>,
    query: String,
    filter: MessageFilter,
): List<AgentSummary> {
    val needle = query.trim().lowercase(Locale.getDefault())
    return sorted.filter { agent ->
        val matchesQuery = needle.isBlank() || listOf(
            displayName(agent),
            agent.nickname,
            agent.name,
            agent.role,
            agent.id,
        )
            .joinToString(" ")
            .lowercase(Locale.getDefault())
            .contains(needle)
        val matchesFilter = when (filter) {
            MessageFilter.All -> true
            MessageFilter.Active -> agent.status == "running" || !resolvedPreviews[agent.id]?.text.isNullOrBlank()
            MessageFilter.Running -> agent.status == "running"
        }
        matchesQuery && matchesFilter
    }
}

internal fun sortConversations(
    agents: List<AgentSummary>,
    previews: Map<String, RosterPreview>,
): List<AgentSummary> {
    return agents.sortedWith { left, right ->
        val leftIsHub = left.id == INTELLIGENCE_HUB_AGENT_ID
        val rightIsHub = right.id == INTELLIGENCE_HUB_AGENT_ID
        if (leftIsHub != rightIsHub) return@sortedWith if (leftIsHub) -1 else 1
        val leftAt = previews[left.id]?.at?.ifBlank { null } ?: left.updatedAt
        val rightAt = previews[right.id]?.at?.ifBlank { null } ?: right.updatedAt
        val updated = rightAt.compareTo(leftAt)
        if (updated != 0) updated else displayName(left).compareTo(displayName(right))
    }
}

private fun cleanPreview(value: String): String {
    val text = value.trim()
    if (text.isBlank()) return "暂无消息"
    if (text.contains("用户停止了本次 Agent 运行")) return "已停止运行"
    if (text.contains("模型没有返回正文")) return "这次没有新回复"
    return text
}

internal fun sortAgents(agents: List<AgentSummary>): List<AgentSummary> {
    return agents.sortedWith { left, right ->
        val leftIsHub = left.id == INTELLIGENCE_HUB_AGENT_ID
        val rightIsHub = right.id == INTELLIGENCE_HUB_AGENT_ID
        if (leftIsHub != rightIsHub) return@sortedWith if (leftIsHub) -1 else 1
        val updated = right.updatedAt.compareTo(left.updatedAt)
        if (updated != 0) updated else displayName(left).compareTo(displayName(right))
    }
}

internal fun isMainSessionId(agentId: String, sessionId: String): Boolean =
    sessionId == "main" || sessionId == "user:$agentId"

private fun mainSession(agent: AgentSummary): String {
    return agent.windows.firstOrNull { isMainSessionId(agent.id, it) }
        ?: agent.windows.firstOrNull()
        ?: "main"
}

internal fun faceText(name: String, seed: String = ""): String {
    val trimmed = name.trim()
    if (seed == "intelligence-hub" || trimmed.contains("中枢")) return "枢"
    if (trimmed.contains("助理")) return "助"
    if (trimmed.contains("管家")) return "管"

    val han = trimmed.firstOrNull { char ->
        char.code in 0x4E00..0x9FFF || char.code in 0x3400..0x4DBF
    }
    if (han != null) return han.toString()

    val alnum = trimmed.firstOrNull { it.isLetterOrDigit() }
    if (alnum != null) return alnum.uppercaseChar().toString()
    return trimmed.take(1).uppercase(Locale.getDefault()).ifBlank { "A" }
}
