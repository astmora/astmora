package ai.astmora.workbench.launcher

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.widget.Toast
import androidx.annotation.DrawableRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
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
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import ai.astmora.workbench.AgentSummary
import ai.astmora.workbench.AstmoraCoreMood
import ai.astmora.workbench.AstmoraRobotProfileStore
import ai.astmora.workbench.ControlDeviceItem
import ai.astmora.workbench.InstalledPluginItem
import ai.astmora.workbench.MainActivity
import ai.astmora.workbench.MeshLiveUiState
import ai.astmora.workbench.R
import ai.astmora.workbench.RemoteControlApi
import ai.astmora.workbench.RemoteDesktopActivity
import ai.astmora.workbench.ServerEndpointStore
import ai.astmora.workbench.WorkbenchApi
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private enum class RealDrawerTab(val label: String) {
    Agents("智能体"),
    Plugins("插件与指令"),
    Controls("本机与远控"),
}

/**
 * Full-Screen Pure Living Robot Intelligence Hub (Negative-One Screen).
 * - Full-bleed edge-to-edge 60fps breathing, blinking, voice-reactive Ceramic Robot stage.
 * - Real Capabilities Drawer backed by live Astmora Agents (`WorkbenchApi.agents`),
 *   real Installed Plugins (`WorkbenchApi.listPlugins`), real live stateful hardware toggles,
 *   and real Mesh Remote Devices (`RemoteControlApi.fetchControlDevices`). Zero fake placeholders.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun AstmoraHubPage(
    context: Context,
    glass: LauncherGlassPalette,
    mood: AstmoraCoreMood,
    ui: MeshLiveUiState,
    robotState: RobotVoiceUiState,
    phoneAgentState: PhoneAgentRunState,
    duty: HubDutySnapshot,
    aliveStatus: RobotAliveStatus,
    skills: List<LauncherSkill>,
    batteryPercent: Int,
    isCharging: Boolean,
    isActivePage: Boolean = true,
    onRefreshDuty: () -> Unit,
    onClearToolTrace: () -> Unit,
    onSkillsChanged: () -> Unit,
    onSelectAgent: (agentId: String, agentName: String) -> Unit,
    onTapRobot: () -> Unit,
    onToggleVoice: () -> Unit,
    onStopContinuous: () -> Unit = {},
    onToggleMute: () -> Unit,
    onSendRobotMessage: (String) -> Unit,
    onClearChatHistory: () -> Unit,
    onOpenEngineSettings: () -> Unit,
    onStopAgent: () -> Unit,
    onBringVirtualToFront: () -> Unit,
    onOpenStandBy: () -> Unit,
    onOpenCustomize: () -> Unit,
    onSwipeToHome: () -> Unit,
) {
    val haptics = LocalHapticFeedback.current
    var chatExpanded by remember { mutableStateOf(false) }
    var keyboardMode by remember { mutableStateOf(false) }
    var textDraft by remember { mutableStateOf("") }
    var capabilitiesDrawerOpen by remember { mutableStateOf(false) }
    var showAddSkillModal by remember { mutableStateOf(false) }
    var dutyExpanded by remember { mutableStateOf(AstmoraDutyPrefs.isDutyCardExpanded(context)) }
    var traceVisible by remember { mutableStateOf(false) }

    val hasVirtualBg = phoneAgentState.displayId > 0 || phoneAgentState.virtualPkg.isNotEmpty()
    val hasLiveExec = phoneAgentState.running ||
        hasVirtualBg ||
        robotState.activeToolNote.isNotBlank() ||
        robotState.toolTrace.any { it.running }

    // Auto-show holographic Atlas micro-terminal on real execution, auto-fade 10s after completion
    LaunchedEffect(hasLiveExec, robotState.toolTraceUpdatedMs, robotState.toolTrace.size) {
        if (hasLiveExec) {
            traceVisible = true
        } else if (robotState.toolTrace.isNotEmpty() && robotState.toolTraceUpdatedMs > 0L) {
            val ageMs = System.currentTimeMillis() - robotState.toolTraceUpdatedMs
            if (ageMs < 10_000L) {
                traceVisible = true
                delay((10_000L - ageMs).coerceAtLeast(300L))
                traceVisible = false
            } else {
                traceVisible = false
            }
        } else {
            traceVisible = false
        }
    }

    val robotProfile by AstmoraRobotProfileStore.profile.collectAsState()
    val isGirl = robotProfile.isGirl
    val hubAccent = if (isGirl) Color(0xFFFB7185) else Color(0xFF38BDF8)
    val hubAccentBright = if (isGirl) Color(0xFFFDA4AF) else Color(0xFF7DD3FC)
    val hubAccentSoft = if (isGirl) Color(0xFFFFE4E6) else Color(0xFFE0F2FE)

    val statusDotColor = when {
        robotState.continuousActive -> Color(0xFF34D399)
        phoneAgentState.running -> Color(0xFF818CF8)
        aliveStatus.posture == RobotAlivePosture.ApprovalPending -> Color(0xFFF59E0B)
        aliveStatus.posture == RobotAlivePosture.Charging -> Color(0xFF34D399)
        isGirl && (aliveStatus.posture == RobotAlivePosture.GuardingOnline || aliveStatus.posture == RobotAlivePosture.StandbyLocal) -> hubAccent
        else -> Color(aliveStatus.posture.accentArgb)
    }

    val centerPillText = when {
        phoneAgentState.running -> "执行中 · ${phoneAgentState.progressPercent}%"
        robotState.continuousActive && robotState.phase == RobotVoicePhase.Listening -> "对话中 · 倾听"
        robotState.continuousActive && robotState.phase == RobotVoicePhase.Speaking -> "对话中 · 回应"
        robotState.continuousActive && robotState.phase == RobotVoicePhase.Thinking -> "对话中 · 思考"
        robotState.continuousActive -> "连续对话中"
        robotState.phase == RobotVoicePhase.Listening -> "正在聆听"
        robotState.phase == RobotVoicePhase.Speaking -> "正在回应"
        robotState.phase == RobotVoicePhase.Thinking -> "正在思考"
        duty.pendingApprovalCount > 0 -> "${duty.pendingApprovalCount} 项待确认"
        isCharging && batteryPercent >= 0 -> "充能 $batteryPercent%"
        duty.serverReachable && duty.onlineMeshCount > 0 -> "在线 · ${duty.onlineMeshCount} 设备"
        duty.serverReachable -> "中枢在线"
        else -> aliveStatus.posture.badgeLabel
    }

    val lastUserTurn = remember(robotState.turns) { robotState.turns.lastOrNull { it.isUser } }
    val lastAssistantTurn = remember(robotState.turns) { robotState.turns.lastOrNull { !it.isUser } }

    fun submitDraft() {
        val clean = textDraft.trim()
        if (clean.isEmpty()) return
        textDraft = ""
        onSendRobotMessage(clean)
    }

    val showDutyCard = dutyExpanded && !chatExpanded && !capabilitiesDrawerOpen

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0xFF060912)),
    ) {
        // 1. Full-Bleed 60fps Living Ceramic-White Robot Stage (Gaze Tracking + Situational Expressions)
        AstmoraLivingRobotStage(
            mood = mood,
            voicePhase = robotState.phase,
            micRms = robotState.micRms,
            speakingRms = robotState.speakingRms,
            progressPercent = if (phoneAgentState.running) phoneAgentState.progressPercent else 0,
            compactMode = chatExpanded,
            dutyExpandedShift = showDutyCard,
            animate = isActivePage,
            alivePosture = aliveStatus.posture,
            batteryPercent = batteryPercent,
            isCharging = isCharging,
            enableGazeTracking = true,
            sfxMuted = robotState.ttsMuted,
            suppressPhaseSfx = robotState.continuousActive,
            modifier = Modifier.fillMaxSize(),
            onTapRobot = {
                when {
                    chatExpanded -> chatExpanded = false
                    dutyExpanded -> {
                        dutyExpanded = false
                        AstmoraDutyPrefs.setDutyCardExpanded(context, false)
                    }
                    else -> onTapRobot()
                }
            },
        )

        // 2. Mathematically Symmetrical 3-Zone Top Bar (80dp Left | Dead-Center Single Pill | 80dp Right)
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .align(Alignment.TopCenter)
                .fillMaxWidth()
                .statusBarsPadding()
                .padding(horizontal = 18.dp, vertical = 12.dp),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(38.dp),
            ) {
                // Left Cluster (36 + 8 + 36 = 80dp exact)
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.align(Alignment.CenterStart),
                ) {
                    HubGlassCircleButton(
                        iconRes = R.drawable.ic_lucide_layout_grid,
                        contentDescription = "打开工作台",
                        size = 36.dp,
                    ) {
                        runCatching {
                            context.startActivity(
                                Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                            )
                        }
                    }

                    // Compact Sculpted Persona Switcher Circle (墨 / 柠) — 1-tap Boy/Girl sync
                    SpringPressableBox(
                        pressedScale = 0.90f,
                        onClick = {
                            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            AstmoraRobotProfileStore.togglePersona(context, muted = robotState.ttsMuted)
                        },
                    ) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(36.dp)
                                .clip(CircleShape)
                                .background(
                                    Brush.verticalGradient(
                                        listOf(
                                            hubAccent.copy(alpha = 0.22f),
                                            Color(0x66101829),
                                        ),
                                    ),
                                )
                                .border(0.75.dp, hubAccent.copy(alpha = 0.56f), CircleShape),
                        ) {
                            Text(
                                text = if (isGirl) "柠" else "墨",
                                color = hubAccentSoft,
                                fontSize = 12.5.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Box(
                                modifier = Modifier
                                    .align(Alignment.BottomEnd)
                                    .padding(end = 5.dp, bottom = 5.dp)
                                    .size(5.dp)
                                    .clip(CircleShape)
                                    .background(hubAccent),
                            )
                        }
                    }
                }

                // Dead-Centered Single Unified Living Status Pill (tap: duty briefing, long-press: StandBy)
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .align(Alignment.Center)
                        .padding(horizontal = 88.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .height(34.dp)
                            .clip(CircleShape)
                            .background(Color(0x660B1222))
                            .border(
                                0.65.dp,
                                Brush.verticalGradient(
                                    listOf(
                                        statusDotColor.copy(alpha = 0.44f),
                                        Color(0x20FFFFFF),
                                    ),
                                ),
                                CircleShape,
                            )
                            .combinedClickable(
                                onClick = {
                                    haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                    val next = !dutyExpanded
                                    dutyExpanded = next
                                    AstmoraDutyPrefs.setDutyCardExpanded(context, next)
                                },
                                onLongClick = {
                                    haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                                    onOpenStandBy()
                                },
                            )
                            .padding(horizontal = 13.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(6.dp)
                                .clip(CircleShape)
                                .background(statusDotColor),
                        )
                        Text(
                            text = centerPillText,
                            color = Color(0xF2F8FAFC),
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.Medium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_chevron_down),
                            contentDescription = if (dutyExpanded) "收起值守面板" else "展开值守面板",
                            tint = Color(0x99CBD5E1),
                            modifier = Modifier
                                .size(13.dp)
                                .graphicsLayer { rotationZ = if (dutyExpanded) 180f else 0f },
                        )
                    }
                }

                // Right Cluster (36 + 8 + 36 = 80dp exact — mirrors Left 1:1!)
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.align(Alignment.CenterEnd),
                ) {
                    HubGlassCircleButton(
                        iconRes = if (robotState.ttsMuted) R.drawable.ic_lucide_volume_x else R.drawable.ic_lucide_volume_2,
                        contentDescription = if (robotState.ttsMuted) "取消静音" else "语音静音",
                        tint = if (robotState.ttsMuted) Color(0x88CBD5E1) else Color(0xF5FFFFFF),
                        size = 36.dp,
                    ) {
                        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                        onToggleMute()
                    }
                    HubGlassCircleButton(
                        iconRes = R.drawable.ic_lucide_settings,
                        contentDescription = "模型与引擎配置",
                        size = 36.dp,
                    ) { onOpenEngineSettings() }
                }
            }

            // Expandable Obsidian Glass Workstation Briefing Card (glides robot gently below — zero overlap!)
            AnimatedVisibility(
                visible = showDutyCard,
                enter = fadeIn(tween(180)) + expandVertically(tween(220)),
                exit = fadeOut(tween(140)) + shrinkVertically(tween(180)),
            ) {
                HubLivingDutyBriefingCard(
                    context = context,
                    agentName = robotState.activeAgentName.ifBlank { "Astmora 智能中枢" },
                    isGirl = isGirl,
                    hubAccent = hubAccent,
                    duty = duty,
                    aliveStatus = aliveStatus,
                    onTogglePersona = {
                        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                        AstmoraRobotProfileStore.togglePersona(context, muted = robotState.ttsMuted)
                    },
                    onOpenStandBy = {
                        dutyExpanded = false
                        AstmoraDutyPrefs.setDutyCardExpanded(context, false)
                        onOpenStandBy()
                    },
                    onCollapse = {
                        dutyExpanded = false
                        AstmoraDutyPrefs.setDutyCardExpanded(context, false)
                    },
                    onRefresh = onRefreshDuty,
                )
            }
        }

        // 3. Bottom 3-Tier Fluid Conversation Output + Minimal Voice Trigger Cluster
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(14.dp),
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .fillMaxWidth()
                .navigationBarsPadding()
                .imePadding()
                .padding(horizontal = 20.dp, vertical = 14.dp),
        ) {
            // Atlas On-Demand Holographic Execution Micro-Terminal (materializes only during live tool/agent activity)
            AnimatedVisibility(
                visible = traceVisible && !chatExpanded,
                enter = fadeIn() + slideInVertically(
                    animationSpec = spring(dampingRatio = 0.84f, stiffness = 360f),
                    initialOffsetY = { it / 3 },
                ),
                exit = fadeOut() + slideOutVertically { it / 3 },
            ) {
                AtlasHolographicExecCard(
                    phoneAgentState = phoneAgentState,
                    hasVirtualBg = hasVirtualBg,
                    activeToolNote = robotState.activeToolNote,
                    toolTrace = robotState.toolTrace,
                    onBringVirtualToFront = onBringVirtualToFront,
                    onStopAgent = onStopAgent,
                    onDismiss = {
                        traceVisible = false
                        onClearToolTrace()
                    },
                )
            }

            // Tier 2 (Expanded Frosted Multi-Turn Chat Stream) OR Tier 1 (Cinematic Subtitles)
            AnimatedContent(
                targetState = chatExpanded,
                transitionSpec = { fadeIn() togetherWith fadeOut() },
                label = "chatOutputTier",
            ) { expanded ->
                if (expanded) {
                    ExpandedRobotChatStream(
                        context = context,
                        turns = robotState.turns,
                        streamingReply = robotState.streamingReply,
                        phase = robotState.phase,
                        accent = hubAccent,
                        accentBright = hubAccentBright,
                        onCollapse = { chatExpanded = false },
                        onClear = onClearChatHistory,
                    )
                } else {
                    val subtitleReply = robotState.streamingReply.ifBlank { lastAssistantTurn?.text.orEmpty() }
                    val userLine = robotState.liveTranscript.ifBlank {
                        if (robotState.streamingReply.isNotBlank() || robotState.phase != RobotVoicePhase.Idle) {
                            lastUserTurn?.text.orEmpty()
                        } else {
                            ""
                        }
                    }
                    val hasLiveSubtitle = userLine.isNotBlank() ||
                        subtitleReply.isNotBlank() ||
                        robotState.phase == RobotVoicePhase.Thinking
                    val subtitleShape = RoundedCornerShape(22.dp)
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .then(
                                if (hasLiveSubtitle) {
                                    Modifier
                                        .clip(subtitleShape)
                                        .background(Color(0xB8070B16))
                                        .border(
                                            0.65.dp,
                                            Brush.verticalGradient(
                                                listOf(
                                                    hubAccent.copy(alpha = 0.30f),
                                                    Color(0x16FFFFFF),
                                                ),
                                            ),
                                            subtitleShape,
                                        )
                                        .padding(horizontal = 16.dp, vertical = 11.dp)
                                } else {
                                    Modifier.padding(horizontal = 10.dp, vertical = 4.dp)
                                },
                            )
                            .pointerInput(robotState.turns.size) {
                                detectVerticalDragGestures { _, dy ->
                                    if (dy < -18f && (robotState.turns.isNotEmpty() || subtitleReply.isNotBlank())) {
                                        chatExpanded = true
                                    }
                                }
                            }
                            .clickable(
                                interactionSource = remember { MutableInteractionSource() },
                                indication = null,
                            ) {
                                if (robotState.turns.isNotEmpty() || subtitleReply.isNotBlank()) {
                                    chatExpanded = true
                                } else {
                                    onToggleVoice()
                                }
                            },
                    ) {
                        if (userLine.isNotBlank()) {
                            Text(
                                text = userLine,
                                color = Color(0xC8CBD5E1),
                                fontSize = 12.5.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                textAlign = TextAlign.Center,
                            )
                        }
                        if (subtitleReply.isNotBlank()) {
                            Text(
                                text = subtitleReply,
                                color = Color(0xFAFFFFFF),
                                fontSize = 15.5.sp,
                                fontWeight = FontWeight.Medium,
                                lineHeight = 22.sp,
                                maxLines = 3,
                                overflow = TextOverflow.Ellipsis,
                                textAlign = TextAlign.Center,
                            )
                            if (robotState.continuousActive && robotState.phase == RobotVoicePhase.Speaking) {
                                Text(
                                    text = "连续对话中 · 开口说话即可打断",
                                    color = Color(0xCC34D399),
                                    fontSize = 11.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                            } else if (robotState.continuousActive && robotState.phase == RobotVoicePhase.Listening) {
                                Text(
                                    text = "连续对话中 · 直接说下一句",
                                    color = Color(0xCC34D399),
                                    fontSize = 11.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                            } else if (robotState.turns.size >= 2 || subtitleReply.length > 48) {
                                Text(
                                    text = "轻点展开对话 ↑",
                                    color = hubAccentBright.copy(alpha = 0.88f),
                                    fontSize = 11.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                            }
                        } else if (robotState.phase == RobotVoicePhase.Thinking) {
                            Text(
                                text = "正在思考…",
                                color = hubAccentBright,
                                fontSize = 14.sp,
                                fontWeight = FontWeight.Medium,
                            )
                        } else if (robotState.continuousActive) {
                            Text(
                                text = robotState.continuousStatusNote.ifBlank { "正在倾听，随时可打断" },
                                color = Color(0xE66EE7B7),
                                fontSize = 12.5.sp,
                                fontWeight = FontWeight.Medium,
                                textAlign = TextAlign.Center,
                            )
                        } else if (robotState.phase == RobotVoicePhase.Idle) {
                            Text(
                                text = robotState.continuousStatusNote.ifBlank { "轻点互动，或按下方开始语音" },
                                color = Color(0x7ACBD5E1),
                                fontSize = 12.sp,
                                letterSpacing = 0.2.sp,
                                textAlign = TextAlign.Center,
                            )
                        }
                    }
                }
            }

            // Tier 3 (Silent Keyboard Input Bar) OR Clean Voice Orb Cluster
            AnimatedContent(
                targetState = keyboardMode,
                transitionSpec = { fadeIn() togetherWith fadeOut() },
                label = "hubInputCluster",
            ) { typing ->
                if (typing) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(52.dp)
                            .clip(CircleShape)
                            .background(Color(0xCC11192B))
                            .border(0.65.dp, Color(0x36FFFFFF), CircleShape)
                            .padding(horizontal = 7.dp),
                    ) {
                        SpringPressableBox(pressedScale = 0.90f, onClick = { keyboardMode = false }) {
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(38.dp)
                                    .clip(CircleShape)
                                    .background(Color(0x1EFFFFFF)),
                            ) {
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_mic),
                                    contentDescription = "切回语音",
                                    tint = Color.White,
                                    modifier = Modifier.size(17.dp),
                                )
                            }
                        }
                        Box(contentAlignment = Alignment.CenterStart, modifier = Modifier.weight(1f)) {
                            if (textDraft.isEmpty()) {
                                Text(
                                    text = "和 Astmora 对话，或下达控屏指令…",
                                    color = Color(0x70FFFFFF),
                                    fontSize = 13.5.sp,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            BasicTextField(
                                value = textDraft,
                                onValueChange = { textDraft = it },
                                singleLine = true,
                                textStyle = TextStyle(color = Color.White, fontSize = 14.sp),
                                cursorBrush = SolidColor(hubAccentBright),
                                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
                                keyboardActions = KeyboardActions(onSend = { submitDraft() }),
                                modifier = Modifier.fillMaxWidth(),
                            )
                        }
                        val canSend = textDraft.isNotBlank()
                        SpringPressableBox(pressedScale = 0.90f, onClick = { submitDraft() }) {
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(38.dp)
                                    .clip(CircleShape)
                                    .background(if (canSend) hubAccent else Color(0x18FFFFFF)),
                            ) {
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_arrow_up),
                                    contentDescription = "发送",
                                    tint = if (canSend) Color.White else Color(0x66FFFFFF),
                                    modifier = Modifier.size(17.dp),
                                )
                            }
                        }
                    }
                } else {
                    val isActiveVoice = robotState.continuousActive ||
                        robotState.phase == RobotVoicePhase.Listening ||
                        robotState.phase == RobotVoicePhase.Speaking
                    val orbBrush = when (robotState.phase) {
                        RobotVoicePhase.Listening -> Brush.linearGradient(
                            listOf(Color(0xFFEF4444), Color(0xFFF97316)),
                        )
                        RobotVoicePhase.Speaking -> if (isGirl) {
                            Brush.linearGradient(listOf(Color(0xFFFB7185), Color(0xFFF472B6)))
                        } else {
                            Brush.linearGradient(listOf(Color(0xFF14B8A6), Color(0xFF38BDF8)))
                        }
                        RobotVoicePhase.Thinking -> Brush.linearGradient(
                            listOf(Color(0xFF6366F1), Color(0xFF8B5CF6)),
                        )
                        RobotVoicePhase.Idle -> if (isGirl) {
                            Brush.verticalGradient(listOf(Color(0xFF281A2B), Color(0xFF130E1A)))
                        } else {
                            Brush.verticalGradient(listOf(Color(0xFF1A2538), Color(0xFF0E1525)))
                        }
                    }
                    val orbRimBrush = when {
                        isActiveVoice -> Brush.linearGradient(
                            listOf(statusDotColor, Color.White.copy(alpha = 0.72f), statusDotColor),
                        )
                        else -> Brush.linearGradient(
                            listOf(
                                hubAccentBright.copy(alpha = 0.85f),
                                Color.White.copy(alpha = 0.45f),
                                hubAccent.copy(alpha = 0.65f),
                            ),
                        )
                    }
                    val sideRimBrush = Brush.verticalGradient(
                        listOf(Color(0x36FFFFFF), Color(0x10FFFFFF)),
                    )

                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(26.dp),
                    ) {
                        SpringPressableBox(
                            pressedScale = 0.90f,
                            onClick = {
                                if (robotState.continuousActive) onStopContinuous()
                                keyboardMode = true
                            },
                        ) {
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(46.dp)
                                    .clip(CircleShape)
                                    .background(Color(0x660E1627))
                                    .border(0.65.dp, sideRimBrush, CircleShape),
                            ) {
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_message_square),
                                    contentDescription = "文字对话",
                                    tint = Color(0xE8FFFFFF),
                                    modifier = Modifier.size(18.dp),
                                )
                            }
                        }

                        // Sculpted Pearl-Obsidian Jewel Voice Orb with Persona Aurora Ring
                        SpringPressableBox(
                            pressedScale = 0.91f,
                            onClick = {
                                haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                onToggleVoice()
                            },
                        ) {
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(68.dp)
                                    .shadow(
                                        elevation = if (isActiveVoice) 16.dp else 10.dp,
                                        shape = CircleShape,
                                        ambientColor = (if (isActiveVoice) statusDotColor else hubAccent).copy(alpha = 0.42f),
                                        spotColor = (if (isActiveVoice) statusDotColor else hubAccent).copy(alpha = 0.50f),
                                    )
                                    .clip(CircleShape)
                                    .background(
                                        if (isActiveVoice) statusDotColor.copy(alpha = 0.22f)
                                        else hubAccent.copy(alpha = 0.14f),
                                    )
                                    .border(
                                        0.75.dp,
                                        if (isActiveVoice) statusDotColor.copy(alpha = 0.65f)
                                        else hubAccent.copy(alpha = 0.36f),
                                        CircleShape,
                                    ),
                            ) {
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .size(54.dp)
                                        .clip(CircleShape)
                                        .background(orbBrush)
                                        .border(1.1.dp, orbRimBrush, CircleShape),
                                ) {
                                    Icon(
                                        painter = painterResource(
                                            if (isActiveVoice) R.drawable.ic_lucide_circle_stop else R.drawable.ic_lucide_mic,
                                        ),
                                        contentDescription = if (isActiveVoice) "结束连续对话" else "开启连续对话",
                                        tint = Color(0xFFF8FAFC),
                                        modifier = Modifier.size(22.dp),
                                    )
                                }
                            }
                        }

                        SpringPressableBox(pressedScale = 0.90f, onClick = { capabilitiesDrawerOpen = true }) {
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(46.dp)
                                    .clip(CircleShape)
                                    .background(Color(0x660E1627))
                                    .border(0.65.dp, sideRimBrush, CircleShape),
                            ) {
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_zap),
                                    contentDescription = "中枢能力面板",
                                    tint = Color(0xE8FFFFFF),
                                    modifier = Modifier.size(19.dp),
                                )
                            }
                        }
                    }
                }
            }

            // Unified 3-Page Orientation Dots (matches Home Screen seamlessly — zero color jump!)
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                    ) { onSwipeToHome() }
                    .padding(top = 2.dp, bottom = 2.dp),
            ) {
                Box(
                    modifier = Modifier
                        .width(16.dp)
                        .height(4.dp)
                        .clip(CircleShape)
                        .background(Color(0xEBFFFFFF)),
                )
                Box(
                    modifier = Modifier
                        .size(4.dp)
                        .clip(CircleShape)
                        .background(Color(0x45FFFFFF)),
                )
                Box(
                    modifier = Modifier
                        .size(4.dp)
                        .clip(CircleShape)
                        .background(Color(0x30FFFFFF)),
                )
            }
        }

        // 4. REAL Live Capabilities Drawer (Real Agents | Real Installed Plugins | Real Stateful Controls & Mesh Devices)
        AnimatedVisibility(
            visible = capabilitiesDrawerOpen,
            enter = fadeIn() + slideInVertically(
                animationSpec = spring(dampingRatio = 0.86f, stiffness = 400f),
                initialOffsetY = { it / 2 },
            ),
            exit = fadeOut() + slideOutVertically { it / 2 },
            modifier = Modifier.fillMaxSize(),
        ) {
            HubRealCapabilitiesDrawer(
                context = context,
                activeAgentId = robotState.activeAgentId,
                accent = hubAccent,
                accentBright = hubAccentBright,
                accentSoft = hubAccentSoft,
                customSkills = skills,
                onDismiss = { capabilitiesDrawerOpen = false },
                onSelectAgent = { id, name ->
                    onSelectAgent(id, name)
                    capabilitiesDrawerOpen = false
                    Toast.makeText(context, "已切换为「$name」", Toast.LENGTH_SHORT).show()
                },
                onRunCustomCommand = { cmd ->
                    capabilitiesDrawerOpen = false
                    onSendRobotMessage(cmd)
                },
                onRemoveCustomSkill = { skill ->
                    LauncherSkillsStore.removeSkill(context, skill.id)
                    onSkillsChanged()
                    Toast.makeText(context, "已移除快捷指令「${skill.title}」", Toast.LENGTH_SHORT).show()
                },
                onOpenAddSkill = {
                    capabilitiesDrawerOpen = false
                    showAddSkillModal = true
                },
                onOpenStandBy = {
                    capabilitiesDrawerOpen = false
                    onOpenStandBy()
                },
                onOpenCustomize = {
                    capabilitiesDrawerOpen = false
                    onOpenCustomize()
                },
                onOpenWorkbench = {
                    capabilitiesDrawerOpen = false
                    runCatching {
                        context.startActivity(
                            Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                        )
                    }
                },
            )
        }

        // 5. Add Custom Shortcut Overlay
        AnimatedVisibility(
            visible = showAddSkillModal,
            enter = fadeIn(),
            exit = fadeOut(),
            modifier = Modifier.fillMaxSize(),
        ) {
            HubAddSkillOverlay(
                onDismiss = { showAddSkillModal = false },
                onCreate = { title, command ->
                    LauncherSkillsStore.addCustomSkill(context, title = title, command = command)
                    onSkillsChanged()
                    showAddSkillModal = false
                    Toast.makeText(context, "已添加快捷指令「$title」", Toast.LENGTH_SHORT).show()
                },
            )
        }
    }
}

@Composable
private fun HubLivingDutyBriefingCard(
    context: Context,
    agentName: String,
    isGirl: Boolean,
    hubAccent: Color,
    duty: HubDutySnapshot,
    aliveStatus: RobotAliveStatus,
    onTogglePersona: () -> Unit,
    onOpenStandBy: () -> Unit,
    onCollapse: () -> Unit,
    onRefresh: () -> Unit,
) {
    val accent = when {
        aliveStatus.posture == RobotAlivePosture.ApprovalPending -> Color(0xFFF59E0B)
        aliveStatus.posture == RobotAlivePosture.Charging -> Color(0xFF34D399)
        isGirl && (aliveStatus.posture == RobotAlivePosture.GuardingOnline || aliveStatus.posture == RobotAlivePosture.StandbyLocal) -> hubAccent
        else -> Color(aliveStatus.posture.accentArgb)
    }
    val cardShape = RoundedCornerShape(22.dp)
    val secondVal = if (duty.onlineMeshCount > 0 || !duty.serverReachable) {
        duty.onlineMeshCount.toString()
    } else {
        duty.enabledPluginCount.toString()
    }
    val secondLabel = if (duty.onlineMeshCount > 0 || !duty.serverReachable) {
        "在线设备"
    } else {
        "已启插件"
    }
    val alertColor = when {
        duty.pendingApprovalCount > 0 -> Color(0xFFF59E0B)
        aliveStatus.attentionCount > 0 -> hubAccent
        else -> Color(0xFFF8FAFC)
    }

    Column(
        verticalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(cardShape)
            .background(Color(0xD80A1120))
            .border(
                0.7.dp,
                Brush.verticalGradient(listOf(accent.copy(alpha = 0.44f), Color(0x18FFFFFF))),
                cardShape,
            )
            .padding(horizontal = 14.dp, vertical = 12.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Box(
                modifier = Modifier
                    .size(7.dp)
                    .clip(CircleShape)
                    .background(accent),
            )
            Text(
                text = agentName,
                color = Color.White,
                fontSize = 13.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Text(
                text = if (isGirl) "女·小柠" else "男·小墨",
                color = hubAccent,
                fontSize = 10.5.sp,
                fontWeight = FontWeight.SemiBold,
                modifier = Modifier
                    .clip(CircleShape)
                    .background(hubAccent.copy(alpha = 0.14f))
                    .border(0.5.dp, hubAccent.copy(alpha = 0.35f), CircleShape)
                    .clickable(onClick = onTogglePersona)
                    .padding(horizontal = 8.dp, vertical = 2.5.dp),
            )
            Text(
                text = "桌搭 ↗",
                color = Color(0xE8F8FAFC),
                fontSize = 10.5.sp,
                fontWeight = FontWeight.Medium,
                modifier = Modifier
                    .clip(CircleShape)
                    .background(Color(0x1CFFFFFF))
                    .clickable(onClick = onOpenStandBy)
                    .padding(horizontal = 8.dp, vertical = 2.5.dp),
            )
            Icon(
                painter = painterResource(R.drawable.ic_lucide_refresh_cw),
                contentDescription = "刷新状态",
                tint = if (duty.loading) accent else Color(0x99CBD5E1),
                modifier = Modifier
                    .size(14.dp)
                    .clickable(onClick = onRefresh),
            )
            Icon(
                painter = painterResource(R.drawable.ic_lucide_chevron_down),
                contentDescription = "收起工位",
                tint = Color(0x99CBD5E1),
                modifier = Modifier
                    .size(15.dp)
                    .graphicsLayer { rotationZ = 180f }
                    .clickable(onClick = onCollapse),
            )
        }

        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            HubDutyMetricBox(
                value = duty.todayDialogueCount.toString(),
                label = "今日对话",
                accent = Color(0xFFF8FAFC),
                modifier = Modifier.weight(1f),
            )
            HubDutyMetricBox(
                value = secondVal,
                label = secondLabel,
                accent = if (duty.serverReachable) Color(0xFF34D399) else Color(0x99CBD5E1),
                modifier = Modifier.weight(1f),
            )
            HubDutyMetricBox(
                value = aliveStatus.attentionCount.toString(),
                label = if (duty.pendingApprovalCount > 0) "待确认/未读" else "待办与未读",
                accent = alertColor,
                modifier = Modifier.weight(1f),
            )
        }

        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(14.dp))
                .background(Color(0x14FFFFFF))
                .border(0.5.dp, Color(0x1EFFFFFF), RoundedCornerShape(14.dp))
                .padding(horizontal = 11.dp, vertical = 8.dp),
        ) {
            Text(
                text = aliveStatus.monologue,
                color = Color(0xE0E2E8F0),
                fontSize = 11.5.sp,
                lineHeight = 16.5.sp,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (duty.pendingApprovalCount > 0 || duty.unreadNoticeCount > 0) {
                GlassActionPill(label = "去处理", accent = accent) {
                    runCatching {
                        context.startActivity(
                            Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun HubDutyMetricBox(
    value: String,
    label: String,
    accent: Color,
    modifier: Modifier = Modifier,
) {
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(1.dp),
        modifier = modifier
            .clip(RoundedCornerShape(13.dp))
            .background(Color(0x14FFFFFF))
            .border(0.5.dp, Color(0x1EFFFFFF), RoundedCornerShape(13.dp))
            .padding(vertical = 7.dp, horizontal = 6.dp),
    ) {
        Text(
            text = value,
            color = accent,
            fontSize = 16.sp,
            fontWeight = FontWeight.SemiBold,
            fontFamily = FontFamily.Monospace,
        )
        Text(
            text = label,
            color = Color(0x94CBD5E1),
            fontSize = 10.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun AtlasHolographicExecCard(
    phoneAgentState: PhoneAgentRunState,
    hasVirtualBg: Boolean,
    activeToolNote: String,
    toolTrace: List<RobotToolTraceEntry>,
    onBringVirtualToFront: () -> Unit,
    onStopAgent: () -> Unit,
    onDismiss: () -> Unit,
) {
    val animProgress by animateFloatAsState(
        targetValue = (phoneAgentState.progressPercent.coerceIn(8, 100)) / 100f,
        animationSpec = spring(dampingRatio = 0.85f, stiffness = 260f),
        label = "atlasMicroTerminalProgress",
    )
    val isRunning = phoneAgentState.running || activeToolNote.isNotBlank() || toolTrace.any { it.running }
    val shape = RoundedCornerShape(22.dp)

    // Combine real PhoneAgent steps + real SSE tool invocations into compact monospace terminal lines
    val logLines = remember(phoneAgentState.stepLog, phoneAgentState.statusText, toolTrace, activeToolNote) {
        buildList {
            toolTrace.takeLast(3).forEach { entry ->
                val prefix = when {
                    entry.running -> "▸"
                    entry.ok -> "✓"
                    else -> "!"
                }
                add(Triple(prefix, entry.label, entry.running))
            }
            if (phoneAgentState.stepLog.isNotEmpty()) {
                phoneAgentState.stepLog.takeLast(2).forEach { step ->
                    add(Triple("▸", step, phoneAgentState.running))
                }
            } else if (phoneAgentState.statusText.isNotBlank()) {
                add(Triple("▸", phoneAgentState.statusText, phoneAgentState.running))
            } else if (activeToolNote.isNotBlank() && isEmpty()) {
                add(Triple("▸", activeToolNote, true))
            }
        }.takeLast(3)
    }

    Column(
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(shape)
            .background(Color(0xC80B1326))
            .border(
                0.7.dp,
                Brush.verticalGradient(
                    listOf(
                        if (isRunning) Color(0x667DD3FC) else Color(0x38FFFFFF),
                        Color(0x14FFFFFF),
                    ),
                ),
                shape,
            )
            .padding(horizontal = 14.dp, vertical = 11.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(7.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_lucide_terminal),
                contentDescription = null,
                tint = if (isRunning) Color(0xFF7DD3FC) else Color(0xFF6EE7B7),
                modifier = Modifier.size(13.dp),
            )
            Text(
                text = when {
                    phoneAgentState.running -> "ATLAS · 控屏执行 ${phoneAgentState.progressPercent}%"
                    isRunning -> "ATLAS · 工具协同中"
                    hasVirtualBg -> "ATLAS · 隔离屏已就绪"
                    else -> "ATLAS · 执行完成"
                },
                color = Color(0xF0F8FAFC),
                fontSize = 11.5.sp,
                fontWeight = FontWeight.SemiBold,
                fontFamily = FontFamily.Monospace,
                modifier = Modifier.weight(1f),
            )
            if (hasVirtualBg) {
                GlassActionPill(label = "前台", accent = Color(0xFF38BDF8), onClick = onBringVirtualToFront)
            }
            if (phoneAgentState.running) {
                GlassActionPill(label = "急停", accent = Color(0xFFEF4444), onClick = onStopAgent)
            } else {
                Text(
                    text = "✕",
                    color = Color(0x80CBD5E1),
                    fontSize = 12.sp,
                    modifier = Modifier
                        .clickable(onClick = onDismiss)
                        .padding(horizontal = 4.dp),
                )
            }
        }

        if (logLines.isNotEmpty()) {
            Column(
                verticalArrangement = Arrangement.spacedBy(3.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .background(Color(0x52050914))
                    .padding(horizontal = 10.dp, vertical = 7.dp),
            ) {
                logLines.forEach { (prefix, text, active) ->
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            text = prefix,
                            color = when {
                                active -> Color(0xFF7DD3FC)
                                prefix == "✓" -> Color(0xFF6EE7B7)
                                else -> Color(0xFFFCA5A5)
                            },
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                        )
                        Text(
                            text = text,
                            color = if (active) Color(0xF0F8FAFC) else Color(0xB8CBD5E1),
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }

        if (phoneAgentState.running) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(4.dp)
                    .clip(CircleShape)
                    .background(Color(0x24FFFFFF)),
            ) {
                Box(
                    modifier = Modifier
                        .fillMaxWidth(animProgress)
                        .height(4.dp)
                        .clip(CircleShape)
                        .background(
                            Brush.horizontalGradient(
                                listOf(Color(0xFFF8FAFC), Color(0xFF38BDF8), Color(0xFF818CF8)),
                            ),
                        ),
                )
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                listOf("规划", "启动", "操控", "校验").forEachIndexed { idx, label ->
                    val done = phoneAgentState.phaseIndex > idx
                    val active = phoneAgentState.phaseIndex == idx
                    Text(
                        text = when {
                            done -> "✓ $label"
                            active -> "● $label"
                            else -> "○ $label"
                        },
                        color = when {
                            done -> Color(0xFF6EE7B7)
                            active -> Color(0xFF7DD3FC)
                            else -> Color(0x55FFFFFF)
                        },
                        fontSize = 10.5.sp,
                    )
                }
            }
        }
    }
}

@Composable
private fun HubGlassCircleButton(
    @DrawableRes iconRes: Int,
    contentDescription: String,
    tint: Color = Color(0xF0F8FAFC),
    size: androidx.compose.ui.unit.Dp = 38.dp,
    onClick: () -> Unit,
) {
    SpringPressableBox(pressedScale = 0.90f, onClick = onClick) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(size)
                .clip(CircleShape)
                .background(Color(0x5E0E1627))
                .border(
                    0.65.dp,
                    Brush.verticalGradient(listOf(Color(0x36FFFFFF), Color(0x12FFFFFF))),
                    CircleShape,
                ),
        ) {
            Icon(
                painter = painterResource(iconRes),
                contentDescription = contentDescription,
                tint = tint,
                modifier = Modifier.size(16.5.dp),
            )
        }
    }
}

@Composable
private fun ExpandedRobotChatStream(
    context: Context,
    turns: List<RobotChatTurn>,
    streamingReply: String,
    phase: RobotVoicePhase,
    accent: Color,
    accentBright: Color,
    onCollapse: () -> Unit,
    onClear: () -> Unit,
) {
    val listState = rememberLazyListState()
    val showLiveTail = streamingReply.isNotBlank() &&
        turns.lastOrNull()?.let { !it.isUser && it.text == streamingReply } != true

    LaunchedEffect(turns.size, streamingReply.length) {
        val total = turns.size + if (showLiveTail) 1 else 0
        if (total > 0) {
            listState.animateScrollToItem((total - 1).coerceAtLeast(0))
        }
    }

    val panelShape = RoundedCornerShape(26.dp)
    Column(
        verticalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 180.dp, max = 380.dp)
            .clip(panelShape)
            .background(Color(0xD90B1222))
            .border(
                0.75.dp,
                Brush.verticalGradient(listOf(Color(0x42FFFFFF), Color(0x14FFFFFF))),
                panelShape,
            )
            .padding(horizontal = 15.dp, vertical = 12.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
            modifier = Modifier
                .fillMaxWidth()
                .pointerInput(Unit) {
                    detectVerticalDragGestures { _, dy ->
                        if (dy > 20f) onCollapse()
                    }
                },
        ) {
            Text(
                text = "对话流 · ${turns.size} 条",
                color = Color(0xCCFFFFFF),
                fontSize = 12.sp,
                fontWeight = FontWeight.SemiBold,
            )
            Box(
                modifier = Modifier
                    .width(34.dp)
                    .height(3.5.dp)
                    .clip(CircleShape)
                    .background(Color(0x48FFFFFF))
                    .clickable { onCollapse() },
            )
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                if (turns.isNotEmpty()) {
                    Text(
                        text = "清空",
                        color = Color(0x88CBD5E1),
                        fontSize = 11.5.sp,
                        modifier = Modifier.clickable { onClear() },
                    )
                }
                Text(
                    text = "收起",
                    color = accentBright,
                    fontSize = 11.5.sp,
                    fontWeight = FontWeight.Medium,
                    modifier = Modifier.clickable { onCollapse() },
                )
            }
        }

        if (turns.isEmpty() && !showLiveTail) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(120.dp),
            ) {
                Text("还没有对话记录，随时开口或打字聊聊吧。", color = Color(0x78CBD5E1), fontSize = 12.5.sp)
            }
        } else {
            LazyColumn(
                state = listState,
                verticalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f, fill = false),
            ) {
                items(turns, key = { it.id }) { turn ->
                    RobotChatBubbleRow(
                        text = turn.text,
                        isUser = turn.isUser,
                        ok = turn.ok,
                        accent = accent,
                        onCopy = {
                            val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                            cm?.setPrimaryClip(ClipData.newPlainText("Astmora", turn.text))
                            Toast.makeText(context, "已复制内容", Toast.LENGTH_SHORT).show()
                        },
                    )
                }
                if (showLiveTail) {
                    item(key = "live_stream_tail") {
                        RobotChatBubbleRow(text = streamingReply, isUser = false, ok = true, accent = accent, onCopy = {})
                    }
                } else if (phase == RobotVoicePhase.Thinking) {
                    item(key = "thinking_tail") {
                        Text("正在思考…", color = accentBright.copy(alpha = 0.8f), fontSize = 12.5.sp)
                    }
                }
            }
        }
    }
}

@Composable
private fun RobotChatBubbleRow(
    text: String,
    isUser: Boolean,
    ok: Boolean,
    accent: Color,
    onCopy: () -> Unit,
) {
    Row(
        horizontalArrangement = if (isUser) Arrangement.End else Arrangement.Start,
        modifier = Modifier.fillMaxWidth(),
    ) {
        val bubbleShape = RoundedCornerShape(
            topStart = 18.dp,
            topEnd = 18.dp,
            bottomStart = if (isUser) 18.dp else 5.dp,
            bottomEnd = if (isUser) 5.dp else 18.dp,
        )
        Box(
            modifier = Modifier
                .clip(bubbleShape)
                .background(
                    when {
                        isUser -> accent.copy(alpha = 0.22f)
                        !ok -> Color(0x2AEF4444)
                        else -> Color(0x18FFFFFF)
                    },
                )
                .border(
                    0.55.dp,
                    when {
                        isUser -> accent.copy(alpha = 0.42f)
                        !ok -> Color(0x55F87171)
                        else -> Color(0x26FFFFFF)
                    },
                    bubbleShape,
                )
                .clickable(enabled = !isUser) { onCopy() }
                .padding(horizontal = 13.dp, vertical = 9.dp),
        ) {
            Text(
                text = text,
                color = if (!ok && !isUser) Color(0xFFFECACA) else Color(0xF5FFFFFF),
                fontSize = 13.5.sp,
                lineHeight = 19.sp,
            )
        }
    }
}

/**
 * 100% Real Data Capabilities Drawer:
 * - Tab 1: Real Astmora Agents (`WorkbenchApi.agents()`) — switch who the Living Robot is!
 * - Tab 2: Real Installed Plugins (`WorkbenchApi.listPlugins()`) with live enable/disable toggles + user's own shortcuts.
 * - Tab 3: Real Live Stateful Hardware Toggles (ON ↔ OFF in-place) + Real Online Mesh Remote Devices.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun HubRealCapabilitiesDrawer(
    context: Context,
    activeAgentId: String,
    accent: Color,
    accentBright: Color,
    accentSoft: Color,
    customSkills: List<LauncherSkill>,
    onDismiss: () -> Unit,
    onSelectAgent: (agentId: String, agentName: String) -> Unit,
    onRunCustomCommand: (String) -> Unit,
    onRemoveCustomSkill: (LauncherSkill) -> Unit,
    onOpenAddSkill: () -> Unit,
    onOpenStandBy: () -> Unit,
    onOpenCustomize: () -> Unit,
    onOpenWorkbench: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val haptics = LocalHapticFeedback.current
    var activeTab by remember { mutableStateOf(RealDrawerTab.Agents) }

    val hasServer = remember {
        ServerEndpointStore.init(context)
        ServerEndpointStore.activeBaseUrl(context).isNotBlank()
    }
    var loadingServerData by remember { mutableStateOf(hasServer) }
    var agents by remember { mutableStateOf<List<AgentSummary>>(emptyList()) }
    var plugins by remember { mutableStateOf<List<InstalledPluginItem>>(emptyList()) }
    var devices by remember { mutableStateOf<List<ControlDeviceItem>>(emptyList()) }
    var togglingPluginId by remember { mutableStateOf<String?>(null) }
    var hwSnapshot by remember { mutableStateOf(LauncherSkillsStore.readLiveDeviceSnapshot(context)) }
    var hwBusyKey by remember { mutableStateOf<String?>(null) }

    DisposableEffect(context) {
        val unregisterTorch = LauncherSkillsStore.observeTorchState(context) { on ->
            hwSnapshot = hwSnapshot.copy(torchOn = on)
        }
        onDispose { unregisterTorch() }
    }

    LaunchedEffect(Unit) {
        hwSnapshot = LauncherSkillsStore.readLiveDeviceSnapshot(context)
        if (!hasServer) {
            loadingServerData = false
            return@LaunchedEffect
        }
        loadingServerData = true
        val agentsJob = launch {
            agents = WorkbenchApi.agents().getOrDefault(emptyList())
        }
        val pluginsJob = launch {
            plugins = WorkbenchApi.listPlugins().getOrNull()?.plugins.orEmpty()
        }
        val devicesJob = launch {
            devices = RemoteControlApi.fetchControlDevices(context, refresh = true)
                .getOrDefault(emptyList())
                .filter { it.online }
        }
        agentsJob.join()
        pluginsJob.join()
        devicesJob.join()
        loadingServerData = false
    }

    fun toggleHardware(key: String, runAction: suspend () -> LocalCommandOutcome) {
        if (hwBusyKey != null) return
        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        hwBusyKey = key
        scope.launch {
            val outcome = runAction()
            delay(220L)
            hwSnapshot = LauncherSkillsStore.readLiveDeviceSnapshot(context)
            hwBusyKey = null
            if (!outcome.ok && outcome.message.isNotBlank()) {
                Toast.makeText(context, outcome.message, Toast.LENGTH_SHORT).show()
            }
        }
    }

    val sheetShape = RoundedCornerShape(topStart = 30.dp, topEnd = 30.dp)
    Box(
        contentAlignment = Alignment.BottomCenter,
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0x8804070E))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onDismiss,
            ),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 560.dp)
                .clip(sheetShape)
                .background(Color(0xF80B1221))
                .border(
                    0.8.dp,
                    Brush.verticalGradient(listOf(Color(0x45FFFFFF), Color(0x14FFFFFF))),
                    sheetShape,
                )
                .clickable(enabled = false) {}
                .navigationBarsPadding()
                .padding(horizontal = 18.dp, vertical = 14.dp),
        ) {
            Box(modifier = Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                Box(
                    modifier = Modifier
                        .width(38.dp)
                        .height(4.dp)
                        .clip(CircleShape)
                        .background(Color(0x4AFFFFFF)),
                )
            }

            // Header
            Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
                Column(modifier = Modifier.weight(1f)) {
                    Text("Astmora 中枢能力", color = Color.White, fontSize = 16.sp, fontWeight = FontWeight.SemiBold)
                    Text(
                        text = if (hasServer) {
                            "${agents.size} 智能体 · ${plugins.count { it.enabled }} 已启插件 · ${devices.size} 在线设备"
                        } else {
                            "未绑定主机 · 仅显示本机硬件控制"
                        },
                        color = Color(0x99CBD5E1),
                        fontSize = 11.5.sp,
                    )
                }
                GlassActionPill(label = "桌搭 ↗", accent = accent) { onOpenStandBy() }
                Spacer(modifier = Modifier.width(6.dp))
                GlassActionPill(label = "定制") { onOpenCustomize() }
            }

            // Real 3-Tab Segmented Switch
            Row(
                horizontalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(CircleShape)
                    .background(Color(0x18FFFFFF))
                    .border(0.6.dp, Color(0x28FFFFFF), CircleShape)
                    .padding(4.dp),
            ) {
                RealDrawerTab.entries.forEach { tab ->
                    val selected = activeTab == tab
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .weight(1f)
                            .height(34.dp)
                            .clip(CircleShape)
                            .background(if (selected) Color(0x2CFFFFFF) else Color.Transparent)
                            .clickable(
                                interactionSource = remember { MutableInteractionSource() },
                                indication = null,
                            ) {
                                haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                activeTab = tab
                            },
                    ) {
                        Text(
                            text = tab.label,
                            color = if (selected) Color.White else Color(0x99CBD5E1),
                            fontSize = 12.5.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                        )
                    }
                }
            }

            // Scrollable Real Tab Body
            Column(
                verticalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f, fill = false)
                    .verticalScroll(rememberScrollState()),
            ) {
                when (activeTab) {
                    RealDrawerTab.Agents -> {
                        if (!hasServer) {
                            DrawerEmptyNotice(
                                title = "尚未连接 Astmora 主机",
                                detail = "进入工作台绑定你的 Astmora 主机或开启 Mesh 组网后，这里会实时同步你的全部智能体。",
                                actionLabel = "前往工作台连接",
                                onAction = onOpenWorkbench,
                            )
                        } else if (loadingServerData && agents.isEmpty()) {
                            Text("正在从主机拉取智能体列表…", color = Color(0x99CBD5E1), fontSize = 12.5.sp)
                        } else if (agents.isEmpty()) {
                            DrawerEmptyNotice(
                                title = "暂无可用智能体",
                                detail = "未能从当前主机获取到智能体列表，可进入工作台检查连接状态或新建智能体。",
                                actionLabel = "打开工作台",
                                onAction = onOpenWorkbench,
                            )
                        } else {
                            agents.forEach { agent ->
                                val selected = agent.id == activeAgentId
                                val displayName = agent.nickname.ifBlank { agent.name }.ifBlank { agent.id }
                                val isRunning = agent.status.equals("running", ignoreCase = true) ||
                                    agent.status.equals("busy", ignoreCase = true)
                                val cardShape = RoundedCornerShape(18.dp)
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(11.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(cardShape)
                                        .background(if (selected) accent.copy(alpha = 0.16f) else Color(0x16FFFFFF))
                                        .border(
                                            0.7.dp,
                                            if (selected) accent.copy(alpha = 0.54f) else Color(0x26FFFFFF),
                                            cardShape,
                                        )
                                        .clickable { onSelectAgent(agent.id, displayName) }
                                        .padding(horizontal = 13.dp, vertical = 11.dp),
                                ) {
                                    Box(
                                        modifier = Modifier
                                            .size(8.dp)
                                            .clip(CircleShape)
                                            .background(if (isRunning) Color(0xFF34D399) else accent),
                                    )
                                    Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                        Text(
                                            text = displayName,
                                            color = Color.White,
                                            fontSize = 13.5.sp,
                                            fontWeight = FontWeight.SemiBold,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        Text(
                                            text = listOfNotNull(
                                                agent.role.takeIf { it.isNotBlank() },
                                                agent.model.takeIf { it.isNotBlank() }?.substringAfterLast('/'),
                                                if (agent.plugins.isNotEmpty()) "${agent.plugins.size} 插件" else null,
                                            ).joinToString(" · ").ifBlank { agent.id },
                                            color = Color(0xA6CBD5E1),
                                            fontSize = 11.sp,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                    Text(
                                        text = if (selected) "✓ 当前" else "切换",
                                        color = if (selected) accentBright else Color(0x99FFFFFF),
                                        fontSize = 11.5.sp,
                                        fontWeight = FontWeight.SemiBold,
                                    )
                                }
                            }
                        }
                    }

                    RealDrawerTab.Plugins -> {
                        if (hasServer && loadingServerData && plugins.isEmpty()) {
                            Text("正在从主机同步已安装插件…", color = Color(0x99CBD5E1), fontSize = 12.5.sp)
                        } else if (plugins.isNotEmpty()) {
                            Text("主机已装插件（实时开关）", color = Color(0xB8CBD5E1), fontSize = 11.5.sp, fontWeight = FontWeight.Medium)
                            plugins.forEach { plugin ->
                                val cardShape = RoundedCornerShape(16.dp)
                                val busy = togglingPluginId == plugin.id
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(cardShape)
                                        .background(if (plugin.enabled) Color(0x1EFFFFFF) else Color(0x10FFFFFF))
                                        .border(
                                            0.65.dp,
                                            if (plugin.enabled) accent.copy(alpha = 0.30f) else Color(0x22FFFFFF),
                                            cardShape,
                                        )
                                        .padding(horizontal = 13.dp, vertical = 10.dp),
                                ) {
                                    Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                                        ) {
                                            Text(
                                                text = plugin.name.ifBlank { plugin.id },
                                                color = Color.White,
                                                fontSize = 13.sp,
                                                fontWeight = FontWeight.SemiBold,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                            if (plugin.tools.isNotEmpty()) {
                                                Text(
                                                    text = "${plugin.tools.size} 工具",
                                                    color = accentBright,
                                                    fontSize = 10.sp,
                                                )
                                            }
                                        }
                                        Text(
                                            text = plugin.summary.ifBlank { plugin.description }.ifBlank { plugin.category },
                                            color = Color(0x9ECBD5E1),
                                            fontSize = 11.sp,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                    Box(
                                        modifier = Modifier
                                            .clip(CircleShape)
                                            .background(if (plugin.enabled) accent.copy(alpha = 0.22f) else Color(0x1EFFFFFF))
                                            .border(
                                                0.6.dp,
                                                if (plugin.enabled) accent.copy(alpha = 0.56f) else Color(0x30FFFFFF),
                                                CircleShape,
                                            )
                                            .clickable(enabled = !busy) {
                                                togglingPluginId = plugin.id
                                                scope.launch {
                                                    val next = !plugin.enabled
                                                    val res = WorkbenchApi.setPluginEnabled(plugin.id, next)
                                                    res.onSuccess { updated ->
                                                        plugins = plugins.map { if (it.id == plugin.id) updated else it }
                                                    }.onFailure { err ->
                                                        Toast.makeText(
                                                            context,
                                                            "切换失败：${err.message?.take(40) ?: "请重试"}",
                                                            Toast.LENGTH_SHORT,
                                                        ).show()
                                                    }
                                                    togglingPluginId = null
                                                }
                                            }
                                            .padding(horizontal = 11.dp, vertical = 5.dp),
                                    ) {
                                        Text(
                                            text = if (busy) "…" else if (plugin.enabled) "已启用" else "已停用",
                                            color = if (plugin.enabled) accentSoft else Color(0x99CBD5E1),
                                            fontSize = 11.sp,
                                            fontWeight = FontWeight.Medium,
                                        )
                                    }
                                }
                            }
                        } else if (!hasServer) {
                            DrawerEmptyNotice(
                                title = "未连接 Astmora 主机",
                                detail = "连接主机后将在此展示你真实安装的插件与工具开关。",
                                actionLabel = "打开工作台",
                                onAction = onOpenWorkbench,
                            )
                        }

                        // Real User-Created Custom Shortcuts (zero fake defaults!)
                        Spacer(modifier = Modifier.height(2.dp))
                        Text("我的快捷指令", color = Color(0xB8CBD5E1), fontSize = 11.5.sp, fontWeight = FontWeight.Medium)
                        if (customSkills.isNotEmpty()) {
                            customSkills.forEach { skill ->
                                val cardShape = RoundedCornerShape(15.dp)
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(cardShape)
                                        .background(Color(0x16FFFFFF))
                                        .border(0.6.dp, Color(0x28FFFFFF), cardShape)
                                        .combinedClickable(
                                            onClick = { onRunCustomCommand(skill.command) },
                                            onLongClick = { onRemoveCustomSkill(skill) },
                                        )
                                        .padding(horizontal = 13.dp, vertical = 10.dp),
                                ) {
                                    Column(modifier = Modifier.weight(1f)) {
                                        Text(skill.title, color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
                                        Text(skill.command, color = Color(0x99CBD5E1), fontSize = 11.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    }
                                    Text("运行 →", color = accentBright, fontSize = 11.5.sp, fontWeight = FontWeight.SemiBold)
                                }
                            }
                        }
                        SpringPressableBox(pressedScale = 0.96f, onClick = onOpenAddSkill) {
                            val addShape = RoundedCornerShape(15.dp)
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.Center,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(addShape)
                                    .background(Color(0x1CFFFFFF))
                                    .border(0.6.dp, Color(0x32FFFFFF), addShape)
                                    .padding(vertical = 10.dp),
                            ) {
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_plus),
                                    contentDescription = null,
                                    tint = Color.White,
                                    modifier = Modifier.size(14.dp),
                                )
                                Spacer(modifier = Modifier.width(6.dp))
                                Text("添加自定义快捷指令（长按已存项可删除）", color = Color(0xE8FFFFFF), fontSize = 12.sp)
                            }
                        }
                    }

                    RealDrawerTab.Controls -> {
                        // Real Live Stateful Hardware Toggles (ON ↔ OFF in-place, never pollutes chat!)
                        Text("本机实时硬件控制（状态同步）", color = Color(0xB8CBD5E1), fontSize = 11.5.sp, fontWeight = FontWeight.Medium)
                        Row(horizontalArrangement = Arrangement.spacedBy(9.dp), modifier = Modifier.fillMaxWidth()) {
                            LiveHardwareTile(
                                iconRes = R.drawable.ic_lucide_zap,
                                label = "手电筒",
                                active = hwSnapshot.torchOn,
                                busy = hwBusyKey == "torch",
                                accent = accent,
                                accentBright = accentBright,
                                accentSoft = accentSoft,
                                modifier = Modifier.weight(1f),
                            ) {
                                val next = !hwSnapshot.torchOn
                                toggleHardware("torch") {
                                    val res = LauncherLocalCommandRouter.executeAsync(context, LocalLauncherAction.SetTorch(next))
                                    if (res.ok) LauncherSkillsStore.updateTorchState(next)
                                    res
                                }
                            }
                            LiveHardwareTile(
                                iconRes = R.drawable.ic_lucide_shield_check,
                                label = "勿扰",
                                active = hwSnapshot.dndOn,
                                busy = hwBusyKey == "dnd",
                                accent = accent,
                                accentBright = accentBright,
                                accentSoft = accentSoft,
                                modifier = Modifier.weight(1f),
                            ) {
                                val next = !hwSnapshot.dndOn
                                toggleHardware("dnd") {
                                    LauncherLocalCommandRouter.executeAsync(
                                        context,
                                        LocalLauncherAction.SystemToggle(RootSystemToggle.Dnd, next),
                                    )
                                }
                            }
                            LiveHardwareTile(
                                iconRes = R.drawable.ic_lucide_globe,
                                label = "Wi-Fi",
                                active = hwSnapshot.wifiOn,
                                busy = hwBusyKey == "wifi",
                                accent = accent,
                                accentBright = accentBright,
                                accentSoft = accentSoft,
                                modifier = Modifier.weight(1f),
                            ) {
                                val next = !hwSnapshot.wifiOn
                                toggleHardware("wifi") {
                                    LauncherLocalCommandRouter.executeAsync(
                                        context,
                                        LocalLauncherAction.SystemToggle(RootSystemToggle.Wifi, next),
                                    )
                                }
                            }
                            LiveHardwareTile(
                                iconRes = R.drawable.ic_lucide_audio_lines,
                                label = "蓝牙",
                                active = hwSnapshot.bluetoothOn,
                                busy = hwBusyKey == "bt",
                                accent = accent,
                                accentBright = accentBright,
                                accentSoft = accentSoft,
                                modifier = Modifier.weight(1f),
                            ) {
                                val next = !hwSnapshot.bluetoothOn
                                toggleHardware("bt") {
                                    LauncherLocalCommandRouter.executeAsync(
                                        context,
                                        LocalLauncherAction.SystemToggle(RootSystemToggle.Bluetooth, next),
                                    )
                                }
                            }
                        }

                        Row(horizontalArrangement = Arrangement.spacedBy(9.dp), modifier = Modifier.fillMaxWidth()) {
                            LiveHardwareTile(
                                iconRes = R.drawable.ic_lucide_palette,
                                label = if (hwSnapshot.darkModeOn) "深色" else "浅色",
                                active = hwSnapshot.darkModeOn,
                                busy = hwBusyKey == "dark",
                                accent = accent,
                                accentBright = accentBright,
                                accentSoft = accentSoft,
                                modifier = Modifier.weight(1f),
                            ) {
                                val next = !hwSnapshot.darkModeOn
                                toggleHardware("dark") {
                                    LauncherLocalCommandRouter.executeAsync(
                                        context,
                                        LocalLauncherAction.SystemToggle(RootSystemToggle.DarkMode, next),
                                    )
                                }
                            }
                            LiveHardwareTile(
                                iconRes = R.drawable.ic_lucide_bell,
                                label = if (hwSnapshot.muted) "已静音" else "响铃",
                                active = hwSnapshot.muted,
                                busy = hwBusyKey == "mute",
                                accent = accent,
                                accentBright = accentBright,
                                accentSoft = accentSoft,
                                modifier = Modifier.weight(1f),
                            ) {
                                val next = !hwSnapshot.muted
                                toggleHardware("mute") {
                                    withContext(Dispatchers.IO) {
                                        LauncherSkillsStore.toggleSilentRinger(context, next)
                                    }
                                }
                            }
                            LiveHardwareTile(
                                iconRes = R.drawable.ic_lucide_chevron_down,
                                label = "通知栏",
                                active = false,
                                busy = false,
                                accent = accent,
                                accentBright = accentBright,
                                accentSoft = accentSoft,
                                modifier = Modifier.weight(1f),
                            ) {
                                onDismiss()
                                scope.launch {
                                    LauncherLocalCommandRouter.executeAsync(
                                        context,
                                        LocalLauncherAction.SystemAction("notifications", "展开通知栏"),
                                    )
                                }
                            }
                            LiveHardwareTile(
                                iconRes = R.drawable.ic_lucide_circle_dot,
                                label = "锁屏",
                                active = false,
                                busy = false,
                                accent = accent,
                                accentBright = accentBright,
                                accentSoft = accentSoft,
                                modifier = Modifier.weight(1f),
                            ) {
                                onDismiss()
                                scope.launch {
                                    LauncherLocalCommandRouter.executeAsync(
                                        context,
                                        LocalLauncherAction.SystemAction("lock", "锁屏"),
                                    )
                                }
                            }
                        }

                        // Real Online Mesh Remote Devices inline
                        Spacer(modifier = Modifier.height(4.dp))
                        Text("在线组网设备（直达远程桌面）", color = Color(0xB8CBD5E1), fontSize = 11.5.sp, fontWeight = FontWeight.Medium)
                        if (loadingServerData && devices.isEmpty()) {
                            Text("正在探测在线节点…", color = Color(0x88CBD5E1), fontSize = 12.sp)
                        } else if (devices.isEmpty()) {
                            DrawerEmptyNotice(
                                title = "暂无在线远控节点",
                                detail = if (hasServer) "当前组网未发现其他在线电脑或设备。" else "连接 Astmora 主机或 Mesh 后可在此一键远控。",
                                actionLabel = "打开工作台管理组网",
                                onAction = onOpenWorkbench,
                            )
                        } else {
                            devices.forEach { dev ->
                                val rowShape = RoundedCornerShape(16.dp)
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(rowShape)
                                        .background(Color(0x18FFFFFF))
                                        .border(0.6.dp, Color(0x2AFFFFFF), rowShape)
                                        .clickable {
                                            onDismiss()
                                            RemoteDesktopActivity.launch(context, dev)
                                        }
                                        .padding(horizontal = 13.dp, vertical = 10.dp),
                                ) {
                                    Box(
                                        modifier = Modifier
                                            .size(8.dp)
                                            .clip(CircleShape)
                                            .background(Color(0xFF34D399)),
                                    )
                                    Column(modifier = Modifier.weight(1f)) {
                                        Text(dev.name, color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.Medium)
                                        Text(
                                            text = listOfNotNull(
                                                dev.hostPlatform.takeIf { it.isNotBlank() },
                                                if (dev.isLocal) "当前主机" else "Mesh 节点",
                                            ).joinToString(" · "),
                                            color = Color(0x99CBD5E1),
                                            fontSize = 11.sp,
                                        )
                                    }
                                    Text("远程桌面 →", color = accentBright, fontSize = 12.sp, fontWeight = FontWeight.SemiBold)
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
private fun LiveHardwareTile(
    @DrawableRes iconRes: Int,
    label: String,
    active: Boolean,
    busy: Boolean,
    accent: Color,
    accentBright: Color,
    accentSoft: Color,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val shape = RoundedCornerShape(18.dp)
    SpringPressableBox(pressedScale = 0.92f, modifier = modifier, onClick = onClick) {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(if (active) accent.copy(alpha = 0.22f) else Color(0x16FFFFFF))
                .border(
                    0.7.dp,
                    if (active) accentBright.copy(alpha = 0.60f) else Color(0x26FFFFFF),
                    shape,
                )
                .padding(vertical = 12.dp, horizontal = 6.dp),
        ) {
            Icon(
                painter = painterResource(iconRes),
                contentDescription = label,
                tint = if (active) accentSoft else Color(0xD8CBD5E1),
                modifier = Modifier.size(19.dp),
            )
            Text(
                text = if (busy) "…" else label,
                color = if (active) Color.White else Color(0xD8FFFFFF),
                fontSize = 11.5.sp,
                fontWeight = if (active) FontWeight.SemiBold else FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun DrawerEmptyNotice(
    title: String,
    detail: String,
    actionLabel: String,
    onAction: () -> Unit,
) {
    val shape = RoundedCornerShape(18.dp)
    Column(
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(shape)
            .background(Color(0x14FFFFFF))
            .border(0.6.dp, Color(0x26FFFFFF), shape)
            .padding(14.dp),
    ) {
        Text(title, color = Color.White, fontSize = 13.5.sp, fontWeight = FontWeight.SemiBold)
        Text(detail, color = Color(0xA6CBD5E1), fontSize = 12.sp, lineHeight = 17.sp)
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .fillMaxWidth()
                .height(38.dp)
                .clip(CircleShape)
                .background(Color(0xFFF8FAFC))
                .clickable { onAction() },
        ) {
            Text(actionLabel, color = Color(0xFF0A0F1C), fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold)
        }
    }
}

@Composable
private fun HubAddSkillOverlay(
    onDismiss: () -> Unit,
    onCreate: (title: String, command: String) -> Unit,
) {
    var title by remember { mutableStateOf("") }
    var command by remember { mutableStateOf("") }
    val cardShape = RoundedCornerShape(24.dp)

    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0x9904070E))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onDismiss,
            )
            .padding(16.dp),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .clip(cardShape)
                .background(Color(0xF5111827))
                .border(0.75.dp, Color(0x38FFFFFF), cardShape)
                .clickable(enabled = false) {}
                .padding(18.dp),
        ) {
            Text("添加自定义快捷指令", color = Color.White, fontSize = 16.sp, fontWeight = FontWeight.SemiBold)
            Text(
                "把你常发给智能体的一句话存为快捷指令，一键直发给当前智能体执行。",
                color = Color(0xA6CBD5E1),
                fontSize = 12.sp,
            )
            HubInputField(value = title, placeholder = "指令标题（例如：汇总今日待办）") { title = it }
            HubInputField(value = command, placeholder = "发送给智能体的完整指令") { command = it }
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp), modifier = Modifier.fillMaxWidth()) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .weight(1f)
                        .height(42.dp)
                        .clip(CircleShape)
                        .background(Color(0x1EFFFFFF))
                        .clickable { onDismiss() },
                ) {
                    Text("取消", color = Color.White, fontSize = 13.sp)
                }
                val valid = title.isNotBlank() && command.isNotBlank()
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .weight(1f)
                        .height(42.dp)
                        .clip(CircleShape)
                        .background(if (valid) Color(0xFFF8FAFC) else Color(0x28FFFFFF))
                        .clickable(enabled = valid) { onCreate(title, command) },
                ) {
                    Text(
                        "保存",
                        color = if (valid) Color(0xFF0A0F1C) else Color(0x70FFFFFF),
                        fontSize = 13.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }
        }
    }
}

@Composable
private fun HubInputField(
    value: String,
    placeholder: String,
    onValueChange: (String) -> Unit,
) {
    val shape = RoundedCornerShape(14.dp)
    Box(
        contentAlignment = Alignment.CenterStart,
        modifier = Modifier
            .fillMaxWidth()
            .height(44.dp)
            .clip(shape)
            .background(Color(0x16FFFFFF))
            .border(0.6.dp, Color(0x2AFFFFFF), shape)
            .padding(horizontal = 13.dp),
    ) {
        if (value.isEmpty()) {
            Text(placeholder, color = Color(0x6EFFFFFF), fontSize = 12.5.sp, maxLines = 1)
        }
        BasicTextField(
            value = value,
            onValueChange = onValueChange,
            singleLine = true,
            textStyle = TextStyle(color = Color.White, fontSize = 13.5.sp),
            cursorBrush = SolidColor(Color(0xFF7DD3FC)),
            modifier = Modifier.fillMaxWidth(),
        )
    }
}

@DrawableRes
internal fun resolveHubIconRes(key: String): Int = when (key) {
    "zap" -> R.drawable.ic_lucide_zap
    "shield" -> R.drawable.ic_lucide_shield_check
    "scan" -> R.drawable.ic_lucide_scan
    "crosshair" -> R.drawable.ic_lucide_crosshair
    "palette" -> R.drawable.ic_lucide_palette
    "globe" -> R.drawable.ic_lucide_globe
    "audio" -> R.drawable.ic_lucide_audio_lines
    "bell" -> R.drawable.ic_lucide_bell
    "circle_dot" -> R.drawable.ic_lucide_circle_dot
    "circle_stop" -> R.drawable.ic_lucide_circle_stop
    "chevron_down" -> R.drawable.ic_lucide_chevron_down
    "brain" -> R.drawable.ic_lucide_brain
    else -> R.drawable.ic_lucide_sparkles
}
