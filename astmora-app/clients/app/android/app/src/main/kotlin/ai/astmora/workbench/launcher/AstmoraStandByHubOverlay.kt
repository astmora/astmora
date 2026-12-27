package ai.astmora.workbench.launcher

import android.content.Context
import android.content.Intent
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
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
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import ai.astmora.workbench.AstmoraCoreMood
import ai.astmora.workbench.MainActivity
import ai.astmora.workbench.MeshLiveUiState
import ai.astmora.workbench.R
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * Full-Screen Desk StandBy Intelligence Workstation Mode.
 * Combines our 60fps living ceramic robot stage (with live gaze tracking, charging/night
 * expressions & lip-sync), giant sculpted Light editorial clock, real 3-column workstation
 * telemetry (dialogues / online Mesh devices / alerts & unread), live duty monologue,
 * Atlas execution progress card, and stateful hardware quick controls.
 */
@Composable
internal fun AstmoraStandByHubOverlay(
    context: Context,
    timeText: String,
    dateText: String,
    batteryPercent: Int,
    isCharging: Boolean,
    mood: AstmoraCoreMood,
    ui: MeshLiveUiState,
    robotState: RobotVoiceUiState,
    phoneAgentState: PhoneAgentRunState,
    duty: HubDutySnapshot,
    aliveStatus: RobotAliveStatus,
    onDismiss: () -> Unit,
    onTapRobot: () -> Unit,
    onVoiceCommand: () -> Unit,
    onRefreshDuty: () -> Unit,
    onStopAgent: () -> Unit,
    onBringVirtualToFront: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    var torchOn by remember { mutableStateOf(false) }
    var deviceSnapshot by remember { mutableStateOf(LauncherSkillsStore.readLiveDeviceSnapshot(context)) }

    DisposableEffect(context) {
        val cleanup = LauncherSkillsStore.observeTorchState(context) { enabled -> torchOn = enabled }
        onDispose { cleanup() }
    }
    LaunchedEffect(Unit) {
        while (true) {
            deviceSnapshot = LauncherSkillsStore.readLiveDeviceSnapshot(context)
            delay(4_000L)
        }
    }

    val hasVirtualBg = phoneAgentState.displayId > 0 || phoneAgentState.virtualPkg.isNotEmpty()
    val progressFrac by animateFloatAsState(
        targetValue = (phoneAgentState.progressPercent.coerceIn(8, 100)) / 100f,
        animationSpec = spring(dampingRatio = 0.85f, stiffness = 260f),
        label = "standbyProgress",
    )
    val postureColor = Color(aliveStatus.posture.accentArgb)

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0xFF060912))
            .pointerInput(Unit) {
                var accumUp = 0f
                detectVerticalDragGestures(
                    onDragStart = { accumUp = 0f },
                    onVerticalDrag = { _, dy ->
                        if (dy < 0f) accumUp += -dy
                        if (accumUp > 140f) {
                            accumUp = 0f
                            onDismiss()
                        }
                    },
                )
            },
    ) {
        // 60fps Living Ceramic Robot Backdrop with Gaze Tracking, Situational Expressions & Lip-Sync
        AstmoraLivingRobotStage(
            mood = mood,
            voicePhase = robotState.phase,
            micRms = robotState.micRms,
            speakingRms = robotState.speakingRms,
            progressPercent = if (phoneAgentState.running) phoneAgentState.progressPercent else 0,
            compactMode = false,
            animate = true,
            alivePosture = aliveStatus.posture,
            batteryPercent = batteryPercent,
            isCharging = isCharging,
            enableGazeTracking = true,
            sfxMuted = robotState.ttsMuted,
            suppressPhaseSfx = robotState.continuousActive,
            modifier = Modifier.fillMaxSize(),
            onTapRobot = onTapRobot,
        )

        // Subtle Editorial Top/Bottom Vignette so the 78sp Clock & Desk Card read with OLED clarity
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(
                    Brush.verticalGradient(
                        0.0f to Color(0xD8060912),
                        0.28f to Color(0x40060912),
                        0.58f to Color(0x0A060912),
                        0.76f to Color(0xB8060912),
                        1.0f to Color(0xFA060912),
                    ),
                ),
        )

        Column(
            modifier = Modifier
                .fillMaxSize()
                .statusBarsPadding()
                .navigationBarsPadding()
                .padding(horizontal = 24.dp, vertical = 14.dp),
        ) {
            // 1. Minimal Editorial Top Telemetry Bar
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                    modifier = Modifier
                        .clip(CircleShape)
                        .background(Color(0x4D0A101E))
                        .border(0.55.dp, Color(0x2EFFFFFF), CircleShape)
                        .clickable { onRefreshDuty() }
                        .padding(horizontal = 11.dp, vertical = 5.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(7.dp)
                            .clip(CircleShape)
                            .background(postureColor),
                    )
                    Text(
                        text = "ASTMORA · ${aliveStatus.posture.badgeLabel}",
                        color = Color(0xECFFFFFF),
                        fontSize = 11.sp,
                        fontWeight = FontWeight.SemiBold,
                        fontFamily = FontFamily.Monospace,
                        letterSpacing = 0.8.sp,
                    )
                }

                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (batteryPercent >= 0) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                            modifier = Modifier
                                .clip(CircleShape)
                                .background(Color(0x280A101E))
                                .border(0.6.dp, Color(0x2EFFFFFF), CircleShape)
                                .padding(horizontal = 10.dp, vertical = 5.dp),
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
                                fontFamily = FontFamily.Monospace,
                            )
                        }
                    }

                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(34.dp)
                            .clip(CircleShape)
                            .background(Color(0x380A101E))
                            .border(0.6.dp, Color(0x32FFFFFF), CircleShape)
                            .clickable(
                                interactionSource = remember { MutableInteractionSource() },
                                indication = null,
                                onClick = onDismiss,
                            ),
                    ) {
                        Text("✕", color = Color(0xD8FFFFFF), fontSize = 13.sp)
                    }
                }
            }

            Spacer(modifier = Modifier.height(16.dp))

            // 2. Sculpted Giant Editorial Clock (Atlas / StandBy Typography)
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(
                    text = timeText,
                    color = Color(0xFAFFFFFF),
                    fontSize = 76.sp,
                    fontWeight = FontWeight.ExtraLight,
                    letterSpacing = (-3.0).sp,
                    lineHeight = 78.sp,
                    style = TextStyle(fontFeatureSettings = "tnum"),
                )
                Text(
                    text = "$dateText  ·  ${aliveStatus.headline}",
                    color = Color(0xCCCBD5E1),
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            Spacer(modifier = Modifier.weight(1f))

            // 3. Foreground Liquid Glass Workstation Telemetry & Live Execution Card
            val cardShape = RoundedCornerShape(26.dp)
            Column(
                verticalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(cardShape)
                    .background(Color(0xBA0B1222))
                    .border(
                        0.75.dp,
                        Brush.verticalGradient(listOf(Color(0x46FFFFFF), Color(0x14FFFFFF))),
                        cardShape,
                    )
                    .padding(horizontal = 16.dp, vertical = 15.dp),
            ) {
                if (phoneAgentState.running || hasVirtualBg || robotState.activeToolNote.isNotBlank()) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = when {
                                    phoneAgentState.running -> "ATLAS · 任务执行中"
                                    robotState.activeToolNote.isNotBlank() -> "ATLAS · 智能体工具协同"
                                    else -> "后台隔离屏已就绪"
                                },
                                color = Color.White,
                                fontSize = 13.5.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                text = robotState.activeToolNote.ifBlank {
                                    phoneAgentState.statusText.ifBlank { phoneAgentState.goal }
                                },
                                color = Color(0xC8E2E8F0),
                                fontSize = 12.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        if (phoneAgentState.running) {
                            Text(
                                text = "${phoneAgentState.progressPercent}%",
                                color = Color.White,
                                fontSize = 17.sp,
                                fontWeight = FontWeight.SemiBold,
                                fontFamily = FontFamily.Monospace,
                            )
                        }
                    }

                    if (phoneAgentState.running) {
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .height(5.5.dp)
                                .clip(CircleShape)
                                .background(Color(0x26FFFFFF)),
                        ) {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth(progressFrac)
                                    .height(5.5.dp)
                                    .clip(CircleShape)
                                    .background(
                                        Brush.horizontalGradient(
                                            listOf(Color(0xFFF8FAFC), Color(0xFF38BDF8), Color(0xFF818CF8)),
                                        ),
                                    ),
                            )
                        }

                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                                listOf("规划", "启动", "操控", "校验").forEachIndexed { idx, label ->
                                    val done = phoneAgentState.phaseIndex > idx
                                    val active = phoneAgentState.phaseIndex == idx && phoneAgentState.running
                                    Text(
                                        text = when {
                                            done -> "✓ $label"
                                            active -> "● $label"
                                            else -> "○ $label"
                                        },
                                        color = when {
                                            done -> Color(0xFF6EE7B7)
                                            active -> Color(0xFF7DD3FC)
                                            else -> Color(0x66FFFFFF)
                                        },
                                        fontSize = 11.5.sp,
                                    )
                                }
                            }
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                if (hasVirtualBg) {
                                    GlassActionPill(label = "前台", accent = Color(0xFF38BDF8)) {
                                        onBringVirtualToFront()
                                        onDismiss()
                                    }
                                }
                                GlassActionPill(label = "急停", accent = Color(0xFFEF4444)) {
                                    onStopAgent()
                                }
                            }
                        }
                    }
                } else {
                    // Real 3-Column Live Workstation Metrics (zero placeholder numbers)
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
                    val alertAccent = when {
                        duty.pendingApprovalCount > 0 -> Color(0xFFF59E0B)
                        aliveStatus.attentionCount > 0 -> Color(0xFF38BDF8)
                        else -> Color(0xFFF8FAFC)
                    }

                    Row(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        StandByMetricTile(
                            value = duty.todayDialogueCount.toString(),
                            label = "今日对话",
                            accent = Color(0xFFF8FAFC),
                            modifier = Modifier.weight(1f),
                        )
                        StandByMetricTile(
                            value = secondVal,
                            label = secondLabel,
                            accent = if (duty.serverReachable) Color(0xFF34D399) else Color(0x99CBD5E1),
                            modifier = Modifier.weight(1f),
                        )
                        StandByMetricTile(
                            value = aliveStatus.attentionCount.toString(),
                            label = if (duty.pendingApprovalCount > 0) "待确认/未读" else "待办与未读",
                            accent = alertAccent,
                            modifier = Modifier.weight(1f),
                        )
                    }

                    // Live Real Duty Monologue / Notice / Recent Subtitle Strip
                    val activeLine = robotState.streamingReply.ifBlank {
                        aliveStatus.monologue
                    }
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(16.dp))
                            .background(Color(0x16FFFFFF))
                            .border(0.5.dp, Color(0x22FFFFFF), RoundedCornerShape(16.dp))
                            .padding(horizontal = 12.dp, vertical = 10.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(6.dp)
                                .clip(CircleShape)
                                .background(postureColor),
                        )
                        Text(
                            text = activeLine,
                            color = Color(0xE8F1F5F9),
                            fontSize = 12.5.sp,
                            lineHeight = 18.sp,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        if (duty.pendingApprovalCount > 0 || duty.unreadNoticeCount > 0) {
                            GlassActionPill(label = "查看", accent = postureColor) {
                                onDismiss()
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

            Spacer(modifier = Modifier.height(14.dp))

            // 4. Bottom Minimal StandBy Control Strip (Real Stateful Torch / Live Voice / Real Stateful DND)
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                SpringPressableBox(
                    pressedScale = 0.92f,
                    onClick = {
                        val next = !torchOn
                        scope.launch {
                            val res = LauncherLocalCommandRouter.executeAsync(
                                context,
                                LocalLauncherAction.SetTorch(next),
                            )
                            if (res.ok) LauncherSkillsStore.updateTorchState(next)
                        }
                    },
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(50.dp)
                            .clip(CircleShape)
                            .background(if (torchOn) Color(0x45F59E0B) else Color(0x24101829))
                            .border(
                                0.65.dp,
                                if (torchOn) Color(0x99FBBF24) else Color(0x32FFFFFF),
                                CircleShape,
                            ),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_zap),
                            contentDescription = "手电筒",
                            tint = if (torchOn) Color(0xFFFDE68A) else Color.White,
                            modifier = Modifier.size(19.dp),
                        )
                    }
                }

                val isVoiceActive = robotState.phase == RobotVoicePhase.Listening ||
                    robotState.phase == RobotVoicePhase.Speaking
                SpringPressableBox(
                    pressedScale = 0.96f,
                    modifier = Modifier.weight(1f),
                    onClick = onVoiceCommand,
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.Center,
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(50.dp)
                            .clip(CircleShape)
                            .background(if (isVoiceActive) postureColor else Color(0xF5F8FAFC)),
                    ) {
                        Icon(
                            painter = painterResource(
                                if (isVoiceActive) R.drawable.ic_lucide_circle_stop else R.drawable.ic_lucide_mic,
                            ),
                            contentDescription = "语音对话",
                            tint = if (isVoiceActive) Color.White else Color(0xFF0A0F1C),
                            modifier = Modifier.size(18.dp),
                        )
                        Spacer(modifier = Modifier.width(8.dp))
                        Text(
                            text = when (robotState.phase) {
                                RobotVoicePhase.Listening -> "正在聆听… 点此结束"
                                RobotVoicePhase.Speaking -> "回应中… 点此打断"
                                RobotVoicePhase.Thinking -> "思考中…"
                                RobotVoicePhase.Idle -> "语音对话智能中枢"
                            },
                            color = if (isVoiceActive) Color.White else Color(0xFF0A0F1C),
                            fontSize = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                }

                SpringPressableBox(
                    pressedScale = 0.92f,
                    onClick = {
                        val next = !deviceSnapshot.dndOn
                        scope.launch {
                            LauncherLocalCommandRouter.executeAsync(
                                context,
                                LocalLauncherAction.SystemToggle(RootSystemToggle.Dnd, next),
                            )
                            delay(250L)
                            deviceSnapshot = LauncherSkillsStore.readLiveDeviceSnapshot(context)
                        }
                    },
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(50.dp)
                            .clip(CircleShape)
                            .background(if (deviceSnapshot.dndOn) Color(0x45818CF8) else Color(0x24101829))
                            .border(
                                0.65.dp,
                                if (deviceSnapshot.dndOn) Color(0x99A5B4FC) else Color(0x32FFFFFF),
                                CircleShape,
                            ),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_shield_check),
                            contentDescription = "勿扰模式",
                            tint = if (deviceSnapshot.dndOn) Color(0xFFE0E7FF) else Color.White,
                            modifier = Modifier.size(19.dp),
                        )
                    }
                }
            }

            Spacer(modifier = Modifier.height(10.dp))
            Text(
                text = "上滑退出桌搭模式",
                color = Color(0x52FFFFFF),
                fontSize = 11.sp,
                modifier = Modifier.align(Alignment.CenterHorizontally),
            )
        }
    }
}

@Composable
private fun StandByMetricTile(
    value: String,
    label: String,
    accent: Color,
    modifier: Modifier = Modifier,
) {
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(2.dp),
        modifier = modifier
            .clip(RoundedCornerShape(15.dp))
            .background(Color(0x14FFFFFF))
            .border(0.5.dp, Color(0x1EFFFFFF), RoundedCornerShape(15.dp))
            .padding(vertical = 8.dp, horizontal = 6.dp),
    ) {
        Text(
            text = value,
            color = accent,
            fontSize = 18.sp,
            fontWeight = FontWeight.SemiBold,
            fontFamily = FontFamily.Monospace,
            style = TextStyle(fontFeatureSettings = "tnum"),
        )
        Text(
            text = label,
            color = Color(0x99CBD5E1),
            fontSize = 10.5.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
