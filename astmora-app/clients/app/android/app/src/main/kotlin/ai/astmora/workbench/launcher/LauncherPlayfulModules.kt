package ai.astmora.workbench.launcher

import android.content.Context
import android.widget.Toast
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import ai.astmora.workbench.AstmoraRobotProfileStore
import ai.astmora.workbench.AstmoraRobotSfx
import ai.astmora.workbench.AstmoraRobotSfxKind
import ai.astmora.workbench.R
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * Playable & Tactile Desktop Modules:
 * 1. Multi-Style Editorial Clock Gallery (Editorial / Stacked Poster / Split-Flap Flip / Minimal Pill)
 *    with 1-tap style cycling right on the desktop.
 * 2. Living Desktop Mini Buddy Companion ("小墨 / 小柠" peeking beside the clock):
 *    - Live OLED expressive visor eyes (0 FPS when idle, springs alive on poke / charge / persona switch)
 *    - Tap to poke for real situational whispers + escalating playful easter eggs
 *    - Double-tap to switch 男·小墨 ↔ 女·小柠 right from the desktop
 *    - Long-press to enter StandBy Workstation Mode
 * 3. Native Obsidian Focus & Breathing Timer Capsule for Page 2 (0 FPS idle, 1Hz while counting).
 */

internal enum class FocusTimerPreset(val minutes: Int, val label: String, val tag: String) {
    Breathe5(5, "5m", "深呼吸"),
    Light15(15, "15m", "轻专注"),
    Pomodoro25(25, "25m", "番茄钟"),
    Deep45(45, "45m", "深度心流"),
}

internal fun formatFocusCountdown(remainingSeconds: Int): String {
    val safe = remainingSeconds.coerceAtLeast(0)
    val mins = safe / 60
    val secs = safe % 60
    return "%02d:%02d".format(mins, secs)
}

internal fun resolveDesktopBuddyWhisper(
    pokeCount: Int,
    isGirl: Boolean,
    hourOfDay: Int,
    batteryPercent: Int,
    isCharging: Boolean,
    onlineMeshCount: Int,
    unreadCount: Int,
): String {
    val name = if (isGirl) "小柠" else "小墨"
    if (pokeCount >= 5) {
        return if (isGirl) "呜哇别戳啦～头都要晕成小圈圈了！" else "警告：再戳下去核心温度要超标啦。"
    }
    if (pokeCount == 3 || pokeCount == 4) {
        return if (isGirl) "嘿嘿，再点两下我可以变身小墨哦 ✨" else "双击我可以秒切小柠，长按直接进桌搭。"
    }
    if (pokeCount == 2) {
        return when {
            isCharging && batteryPercent >= 0 -> "正在咕嘟咕嘟充能 $batteryPercent%，很安心 ⚡"
            onlineMeshCount > 0 -> "已连上 $onlineMeshCount 台设备，随时听候调遣。"
            unreadCount > 0 -> "有 $unreadCount 条消息在等你翻牌呢。"
            else -> "$name 一直都在桌面陪着你呢。"
        }
    }
    return when {
        isCharging && batteryPercent >= 95 -> "电量快满啦，随时准备出发 ⚡"
        batteryPercent in 1..18 && !isCharging -> "电量只剩 $batteryPercent% 了，记得给手机补补电哦。"
        hourOfDay in 0..5 -> if (isGirl) "夜深啦，早点休息，小柠帮你守夜。" else "凌晨时段，已保持低噪静默值守。"
        hourOfDay in 6..10 -> if (isGirl) "早安呀！今天也要元气满满 ✨" else "早安，今日系统状态良好。"
        hourOfDay in 11..13 -> "午休时间到，记得喝口水放松眼睛。"
        hourOfDay in 14..18 -> if (onlineMeshCount > 0) "下午好，$onlineMeshCount 台组网设备在线待命。" else "下午好，点时钟可以切换 4 种风格哦。"
        else -> if (isGirl) "晚上好呀～今天辛苦啦，想聊点什么？" else "晚上好，右滑负一屏可随时开启语音。"
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun DesktopClockAndBuddyHeader(
    context: Context,
    timeText: String,
    dateText: String,
    clockStyle: LauncherClockStyle,
    showClock: Boolean,
    showBuddy: Boolean,
    previewMode: Boolean,
    batteryPercent: Int,
    isCharging: Boolean,
    hourOfDay: Int,
    onlineMeshCount: Int,
    unreadCount: Int,
    glass: LauncherGlassPalette,
    onCycleClockStyle: () -> Unit,
    onOpenCustomize: () -> Unit,
    onOpenStandBy: () -> Unit,
    onExitPreview: () -> Unit,
) {
    val haptics = LocalHapticFeedback.current
    val scope = rememberCoroutineScope()
    val robotProfile by AstmoraRobotProfileStore.profile.collectAsState()
    val isGirl = robotProfile.isGirl
    val buddyAccent = if (isGirl) Color(0xFFFB7185) else Color(0xFF38BDF8)
    val buddyAccentBright = if (isGirl) Color(0xFFFDA4AF) else Color(0xFF7DD3FC)

    var pokeCount by remember { mutableIntStateOf(0) }
    var lastPokeMs by remember { mutableLongStateOf(0L) }
    var happyPulse by remember { mutableStateOf(false) }
    var whisperText by remember { mutableStateOf("") }
    var whisperNonce by remember { mutableIntStateOf(0) }

    LaunchedEffect(whisperNonce) {
        if (whisperNonce <= 0) return@LaunchedEffect
        happyPulse = true
        delay(2_200L)
        happyPulse = false
        delay(1_400L)
        whisperText = ""
    }

    fun pokeBuddy() {
        val now = System.currentTimeMillis()
        pokeCount = if (now - lastPokeMs < 6_000L) (pokeCount + 1).coerceAtMost(6) else 1
        lastPokeMs = now
        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        if (robotProfile.sfxEnabled) {
            AstmoraRobotSfx.play(AstmoraRobotSfxKind.Greet, isGirl)
        }
        whisperText = resolveDesktopBuddyWhisper(
            pokeCount = pokeCount,
            isGirl = isGirl,
            hourOfDay = hourOfDay,
            batteryPercent = batteryPercent,
            isCharging = isCharging,
            onlineMeshCount = onlineMeshCount,
            unreadCount = unreadCount,
        )
        whisperNonce++
    }

    fun toggleBuddyPersona() {
        haptics.performHapticFeedback(HapticFeedbackType.LongPress)
        AstmoraRobotProfileStore.togglePersona(context, muted = !robotProfile.sfxEnabled)
        val nextGirl = !isGirl
        pokeCount = 1
        lastPokeMs = System.currentTimeMillis()
        whisperText = if (nextGirl) "嗨～小柠来接班陪你啦 ✨" else "小墨已上线，桌面待命。"
        whisperNonce++
    }

    if (!showClock && !showBuddy && !previewMode) {
        Spacer(modifier = Modifier.height(14.dp))
        return
    }

    Column(
        verticalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier
            .fillMaxWidth()
            .padding(top = if (showClock) 22.dp else 10.dp, start = 4.dp, end = 4.dp),
    ) {
        Row(
            verticalAlignment = if (clockStyle == LauncherClockStyle.Minimal) Alignment.CenterVertically else Alignment.Bottom,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            if (showClock) {
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .combinedClickable(
                            interactionSource = remember { MutableInteractionSource() },
                            indication = null,
                            onClick = {
                                haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                onCycleClockStyle()
                            },
                            onLongClick = {
                                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                                onOpenCustomize()
                            },
                        ),
                ) {
                    AnimatedContent(
                        targetState = clockStyle,
                        transitionSpec = { fadeIn(tween(180)) togetherWith fadeOut(tween(130)) },
                        label = "desktopClockStyleMorph",
                    ) { style ->
                        when (style) {
                            LauncherClockStyle.Editorial -> EditorialDesktopClock(
                                timeText = timeText,
                                dateText = dateText,
                                glass = glass,
                            )
                            LauncherClockStyle.Stacked -> StackedPosterDesktopClock(
                                timeText = timeText,
                                dateText = dateText,
                                accentBright = buddyAccentBright,
                                glass = glass,
                            )
                            LauncherClockStyle.Flip -> SplitFlapDesktopClock(
                                timeText = timeText,
                                dateText = dateText,
                                accent = buddyAccent,
                                glass = glass,
                            )
                            LauncherClockStyle.Minimal -> MinimalCapsuleDesktopClock(
                                timeText = timeText,
                                dateText = dateText,
                                accentBright = buddyAccentBright,
                                glass = glass,
                            )
                        }
                    }
                }
            } else {
                Spacer(modifier = Modifier.weight(1f))
            }

            // Right Anchor: Preview Exit + Interactive Mini Living Buddy (or Compact Battery Pill)
            Column(
                horizontalAlignment = Alignment.End,
                verticalArrangement = Arrangement.spacedBy(7.dp),
                modifier = Modifier.padding(bottom = 2.dp),
            ) {
                if (previewMode) {
                    GlassActionPill(label = "退出预览", accent = Color(0xFFF59E0B)) { onExitPreview() }
                }
                if (showBuddy) {
                    DesktopMiniBuddyBadge(
                        isGirl = isGirl,
                        accent = buddyAccent,
                        accentBright = buddyAccentBright,
                        batteryPercent = batteryPercent,
                        isCharging = isCharging,
                        happy = happyPulse,
                        dizzy = happyPulse && pokeCount >= 5,
                        onTap = { pokeBuddy() },
                        onDoubleTap = { toggleBuddyPersona() },
                        onLongPress = {
                            haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                            onOpenStandBy()
                        },
                    )
                } else if (batteryPercent >= 0) {
                    CompactDesktopBatteryPill(
                        batteryPercent = batteryPercent,
                        isCharging = isCharging,
                        onClick = onOpenStandBy,
                    )
                }
            }
        }

        // Playable Ephemeral Whisper Bubble (materializes smoothly when user pokes the Mini Buddy)
        AnimatedVisibility(
            visible = whisperText.isNotBlank(),
            enter = fadeIn(tween(180)) + expandVertically(tween(200)),
            exit = fadeOut(tween(220)) + shrinkVertically(tween(180)),
        ) {
            val bubbleShape = RoundedCornerShape(16.dp)
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(bubbleShape)
                    .background(Color(0xB40A101E))
                    .border(
                        0.65.dp,
                        Brush.horizontalGradient(
                            listOf(buddyAccent.copy(alpha = 0.52f), Color(0x22FFFFFF)),
                        ),
                        bubbleShape,
                    )
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                    ) { whisperText = "" }
                    .padding(horizontal = 13.dp, vertical = 9.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(7.dp)
                        .clip(CircleShape)
                        .background(buddyAccentBright),
                )
                Text(
                    text = whisperText,
                    color = Color(0xF5F8FAFC),
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                Text(
                    text = if (isGirl) "小柠" else "小墨",
                    color = buddyAccentBright.copy(alpha = 0.85f),
                    fontSize = 10.5.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }
        }
    }
}

@Composable
private fun EditorialDesktopClock(
    timeText: String,
    dateText: String,
    glass: LauncherGlassPalette,
) {
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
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
}

@Composable
private fun StackedPosterDesktopClock(
    timeText: String,
    dateText: String,
    accentBright: Color,
    glass: LauncherGlassPalette,
) {
    val parts = timeText.split(":")
    val hour = parts.getOrNull(0)?.take(2) ?: "00"
    val minute = parts.getOrNull(1)?.take(2) ?: "00"
    Row(
        verticalAlignment = Alignment.Bottom,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy((-8).dp)) {
            Text(
                text = hour,
                color = Color.White,
                fontSize = 54.sp,
                fontWeight = FontWeight.Bold,
                letterSpacing = (-2.0).sp,
                lineHeight = 52.sp,
                style = TextStyle(shadow = glass.textShadow, fontFeatureSettings = "tnum"),
            )
            Text(
                text = minute,
                color = accentBright.copy(alpha = 0.96f),
                fontSize = 54.sp,
                fontWeight = FontWeight.ExtraLight,
                letterSpacing = (-2.0).sp,
                lineHeight = 52.sp,
                style = TextStyle(shadow = glass.textShadow, fontFeatureSettings = "tnum"),
            )
        }
        Column(
            verticalArrangement = Arrangement.spacedBy(3.dp),
            modifier = Modifier.padding(bottom = 8.dp),
        ) {
            Box(
                modifier = Modifier
                    .width(20.dp)
                    .height(2.5.dp)
                    .clip(CircleShape)
                    .background(accentBright.copy(alpha = 0.8f)),
            )
            Text(
                text = dateText,
                color = Color(0xF0FFFFFF),
                fontSize = 13.sp,
                fontWeight = FontWeight.Medium,
                style = TextStyle(shadow = glass.textShadow),
                maxLines = 2,
            )
        }
    }
}

@Composable
private fun SplitFlapDesktopClock(
    timeText: String,
    dateText: String,
    accent: Color,
    glass: LauncherGlassPalette,
) {
    val parts = timeText.split(":")
    val hour = parts.getOrNull(0)?.take(2) ?: "00"
    val minute = parts.getOrNull(1)?.take(2) ?: "00"
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(7.dp),
        ) {
            SplitFlapTile(digits = hour, accent = accent)
            Column(
                verticalArrangement = Arrangement.spacedBy(8.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Box(
                    modifier = Modifier
                        .size(5.dp)
                        .clip(CircleShape)
                        .background(accent.copy(alpha = 0.85f)),
                )
                Box(
                    modifier = Modifier
                        .size(5.dp)
                        .clip(CircleShape)
                        .background(Color(0x99FFFFFF)),
                )
            }
            SplitFlapTile(digits = minute, accent = accent)
        }
        Text(
            text = dateText,
            color = Color(0xEBFFFFFF),
            fontSize = 13.sp,
            fontWeight = FontWeight.Medium,
            style = TextStyle(shadow = glass.textShadow),
            modifier = Modifier.padding(start = 2.dp),
        )
    }
}

@Composable
private fun SplitFlapTile(
    digits: String,
    accent: Color,
) {
    val tileShape = RoundedCornerShape(15.dp)
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .width(68.dp)
            .height(64.dp)
            .clip(tileShape)
            .background(
                Brush.verticalGradient(
                    listOf(Color(0xD8151D2E), Color(0xE80A0F1A)),
                ),
            )
            .border(
                0.75.dp,
                Brush.verticalGradient(
                    listOf(Color(0x45FFFFFF), accent.copy(alpha = 0.25f)),
                ),
                tileShape,
            ),
    ) {
        Text(
            text = digits,
            color = Color(0xFAF8FAFC),
            fontSize = 36.sp,
            fontWeight = FontWeight.SemiBold,
            fontFamily = FontFamily.Monospace,
            letterSpacing = (-1).sp,
            style = TextStyle(fontFeatureSettings = "tnum"),
        )
        // Mechanical split-flap center hinge hairline
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(1.dp)
                .background(Color(0x8804070D)),
        )
    }
}

@Composable
private fun MinimalCapsuleDesktopClock(
    timeText: String,
    dateText: String,
    accentBright: Color,
    glass: LauncherGlassPalette,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .liquidGlassSurface(
                shape = CircleShape,
                brush = glass.cardBrush,
                rimBrush = glass.rimBrush,
                borderWidth = 0.65.dp,
            )
            .padding(horizontal = 14.dp, vertical = 9.dp),
    ) {
        Text(
            text = timeText,
            color = Color.White,
            fontSize = 20.sp,
            fontWeight = FontWeight.SemiBold,
            style = TextStyle(fontFeatureSettings = "tnum"),
        )
        Box(
            modifier = Modifier
                .size(4.dp)
                .clip(CircleShape)
                .background(accentBright),
        )
        Text(
            text = dateText,
            color = Color(0xDCFFFFFF),
            fontSize = 12.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun DesktopMiniBuddyBadge(
    isGirl: Boolean,
    accent: Color,
    accentBright: Color,
    batteryPercent: Int,
    isCharging: Boolean,
    happy: Boolean,
    dizzy: Boolean,
    onTap: () -> Unit,
    onDoubleTap: () -> Unit,
    onLongPress: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val bounceScale = remember { Animatable(1f) }
    val eyeColor = when {
        isCharging -> Color(0xFF6EE7B7)
        else -> accentBright
    }
    val capsuleShape = RoundedCornerShape(20.dp)

    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(5.dp),
        modifier = Modifier
            .graphicsLayer {
                scaleX = bounceScale.value
                scaleY = bounceScale.value
            }
            .clip(capsuleShape)
            .background(Color(0xB8090F1D))
            .border(
                0.8.dp,
                Brush.verticalGradient(
                    listOf(
                        (if (isCharging) Color(0xFF34D399) else accent).copy(alpha = 0.58f),
                        Color(0x22FFFFFF),
                    ),
                ),
                capsuleShape,
            )
            .combinedClickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = {
                    scope.launch {
                        bounceScale.animateTo(0.88f, spring(stiffness = 780f))
                        bounceScale.animateTo(1.07f, spring(dampingRatio = 0.45f, stiffness = 460f))
                        bounceScale.animateTo(1f, spring(dampingRatio = 0.72f, stiffness = 360f))
                    }
                    onTap()
                },
                onDoubleClick = {
                    scope.launch {
                        bounceScale.animateTo(1.10f, spring(stiffness = 580f))
                        bounceScale.animateTo(1f, spring(dampingRatio = 0.65f, stiffness = 360f))
                    }
                    onDoubleTap()
                },
                onLongClick = onLongPress,
            )
            .padding(horizontal = 11.dp, vertical = 8.dp),
    ) {
        // Miniature Obsidian OLED Visor with Expressive Eyes (0 FPS idle!)
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .width(52.dp)
                .height(26.dp)
                .clip(RoundedCornerShape(10.dp))
                .background(Color(0xFF050810))
                .border(0.6.dp, Color(0x30FFFFFF), RoundedCornerShape(10.dp)),
        ) {
            Canvas(modifier = Modifier.size(width = 44.dp, height = 20.dp)) {
                val cy = size.height * 0.52f
                val leftX = size.width * 0.30f
                val rightX = size.width * 0.70f

                // Soft ambient eye glow
                drawCircle(
                    color = eyeColor.copy(alpha = 0.22f),
                    radius = size.height * 0.48f,
                    center = Offset(leftX, cy),
                )
                drawCircle(
                    color = eyeColor.copy(alpha = 0.22f),
                    radius = size.height * 0.48f,
                    center = Offset(rightX, cy),
                )

                when {
                    dizzy -> {
                        // Cheeky "> <" playful dizzy eyes
                        val stroke = Stroke(width = 2.2.dp.toPx(), cap = StrokeCap.Round)
                        val r = 4.2.dp.toPx()
                        val leftPath = Path().apply {
                            moveTo(leftX - r, cy - r * 0.7f)
                            lineTo(leftX + r * 0.6f, cy)
                            lineTo(leftX - r, cy + r * 0.7f)
                        }
                        val rightPath = Path().apply {
                            moveTo(rightX + r, cy - r * 0.7f)
                            lineTo(rightX - r * 0.6f, cy)
                            lineTo(rightX + r, cy + r * 0.7f)
                        }
                        drawPath(leftPath, color = eyeColor, style = stroke)
                        drawPath(rightPath, color = eyeColor, style = stroke)
                    }
                    happy -> {
                        // Joyful "^ ^" smiling eyes
                        val stroke = Stroke(width = 2.3.dp.toPx(), cap = StrokeCap.Round)
                        val r = 4.8.dp.toPx()
                        listOf(leftX, rightX).forEach { ex ->
                            val arcPath = Path().apply {
                                moveTo(ex - r, cy + r * 0.32f)
                                quadraticTo(ex, cy - r * 0.95f, ex + r, cy + r * 0.32f)
                            }
                            drawPath(arcPath, color = eyeColor, style = stroke)
                        }
                        // Tiny rosy blush cheeks when happy!
                        if (isGirl) {
                            drawCircle(Color(0x66FB7185), radius = 2.2.dp.toPx(), center = Offset(leftX - 5.dp.toPx(), cy + 4.dp.toPx()))
                            drawCircle(Color(0x66FB7185), radius = 2.2.dp.toPx(), center = Offset(rightX + 5.dp.toPx(), cy + 4.dp.toPx()))
                        }
                    }
                    else -> {
                        // Calm luminous OLED capsule eyes
                        val ew = 6.2.dp.toPx()
                        val eh = if (isCharging) 4.4.dp.toPx() else 9.6.dp.toPx()
                        val cr = CornerRadius(ew * 0.5f, ew * 0.5f)
                        drawRoundRect(
                            color = eyeColor,
                            topLeft = Offset(leftX - ew * 0.5f, cy - eh * 0.5f),
                            size = Size(ew, eh),
                            cornerRadius = cr,
                        )
                        drawRoundRect(
                            color = eyeColor,
                            topLeft = Offset(rightX - ew * 0.5f, cy - eh * 0.5f),
                            size = Size(ew, eh),
                            cornerRadius = cr,
                        )
                    }
                }
            }
        }

        // Integrated Name / Battery Micro-Line
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            if (isCharging) {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_zap),
                    contentDescription = "充电中",
                    tint = Color(0xFF6EE7B7),
                    modifier = Modifier.size(10.dp),
                )
            } else {
                Box(
                    modifier = Modifier
                        .size(5.dp)
                        .clip(CircleShape)
                        .background(accent),
                )
            }
            Text(
                text = if (batteryPercent >= 0) "$batteryPercent%" else if (isGirl) "小柠" else "小墨",
                color = if (isCharging) Color(0xFFA7F3D0) else Color(0xEBFFFFFF),
                fontSize = 10.5.sp,
                fontWeight = FontWeight.SemiBold,
                style = TextStyle(fontFeatureSettings = "tnum"),
            )
        }
    }
}

@Composable
private fun CompactDesktopBatteryPill(
    batteryPercent: Int,
    isCharging: Boolean,
    onClick: () -> Unit,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        modifier = Modifier
            .clip(CircleShape)
            .background(if (isCharging) Color(0x38052E1E) else Color(0x280A0D14))
            .border(
                0.6.dp,
                if (isCharging) Color(0x7834D399) else Color(0x2EFFFFFF),
                CircleShape,
            )
            .clickable(onClick = onClick)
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

// ── Page 2 Playable Obsidian Focus & Breathing Capsule ───────────────────────────────

@Composable
internal fun LauncherFocusTimerCard(
    context: Context,
    glass: LauncherGlassPalette,
    onOpenStandBy: () -> Unit,
) {
    val haptics = LocalHapticFeedback.current
    val robotProfile by AstmoraRobotProfileStore.profile.collectAsState()
    val isGirl = robotProfile.isGirl
    val accent = if (isGirl) Color(0xFFFB7185) else Color(0xFF38BDF8)
    val accentBright = if (isGirl) Color(0xFFFDA4AF) else Color(0xFF7DD3FC)

    var selectedPreset by remember { mutableStateOf(FocusTimerPreset.Pomodoro25) }
    var remainingSec by remember { mutableIntStateOf(FocusTimerPreset.Pomodoro25.minutes * 60) }
    var running by remember { mutableStateOf(false) }
    var completedCount by remember { mutableIntStateOf(0) }

    LaunchedEffect(running) {
        if (!running) return@LaunchedEffect
        while (running && remainingSec > 0) {
            delay(1_000L)
            remainingSec = (remainingSec - 1).coerceAtLeast(0)
            if (remainingSec == 0) {
                running = false
                completedCount += 1
                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                if (robotProfile.sfxEnabled) {
                    AstmoraRobotSfx.play(AstmoraRobotSfxKind.Greet, isGirl)
                }
                Toast.makeText(
                    context,
                    "「${selectedPreset.tag}」已完成！休息一下吧 ✨",
                    Toast.LENGTH_SHORT,
                ).show()
            }
        }
    }

    val totalSec = (selectedPreset.minutes * 60).coerceAtLeast(1)
    val targetFraction = (remainingSec.toFloat() / totalSec.toFloat()).coerceIn(0f, 1f)
    val progressFrac by animateFloatAsState(
        targetValue = targetFraction,
        animationSpec = spring(dampingRatio = 0.86f, stiffness = Spring.StiffnessLow),
        label = "focusTimerProgress",
    )

    val cardShape = RoundedCornerShape(24.dp)
    Column(
        verticalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier
            .fillMaxWidth()
            .liquidGlassSurface(
                shape = cardShape,
                brush = glass.cardBrush,
                rimBrush = if (running) {
                    Brush.verticalGradient(listOf(accent.copy(alpha = 0.56f), Color(0x18FFFFFF)))
                } else {
                    glass.rimBrush
                },
                borderWidth = if (running) 0.85.dp else 0.65.dp,
            )
            .padding(horizontal = 15.dp, vertical = 14.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            // Luminous Circular Progress Ring + Monospace Readout
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier.size(60.dp),
            ) {
                Canvas(modifier = Modifier.size(60.dp)) {
                    val strokeW = 4.2.dp.toPx()
                    val inset = strokeW * 0.5f
                    val arcSize = Size(size.width - strokeW, size.height - strokeW)
                    drawArc(
                        color = Color(0x22FFFFFF),
                        startAngle = -90f,
                        sweepAngle = 360f,
                        useCenter = false,
                        topLeft = Offset(inset, inset),
                        size = arcSize,
                        style = Stroke(width = strokeW, cap = StrokeCap.Round),
                    )
                    drawArc(
                        brush = Brush.sweepGradient(
                            listOf(accent, accentBright, accent),
                        ),
                        startAngle = -90f,
                        sweepAngle = 360f * progressFrac,
                        useCenter = false,
                        topLeft = Offset(inset, inset),
                        size = arcSize,
                        style = Stroke(width = strokeW, cap = StrokeCap.Round),
                    )
                }
                Text(
                    text = formatFocusCountdown(remainingSec),
                    color = Color.White,
                    fontSize = 12.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    fontFamily = FontFamily.Monospace,
                    style = TextStyle(fontFeatureSettings = "tnum"),
                )
            }

            Column(
                verticalArrangement = Arrangement.spacedBy(3.dp),
                modifier = Modifier.weight(1f),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        text = if (running) "专注进行中 · ${selectedPreset.tag}" else "极简专注胶囊",
                        color = Color(0xF5FFFFFF),
                        fontSize = 13.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Text(
                    text = when {
                        completedCount > 0 -> "今日已完成 $completedCount 次专注，保持节奏"
                        running -> "静心当下，也可点右侧进入沉浸桌搭"
                        else -> "选个时长，开启无干扰心流或 5 分钟呼吸"
                    },
                    color = Color(0xA8CBD5E1),
                    fontSize = 11.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            // Primary Play / Pause Pill
            SpringPressableBox(
                pressedScale = 0.92f,
                onClick = {
                    haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                    if (remainingSec == 0) {
                        remainingSec = selectedPreset.minutes * 60
                    }
                    running = !running
                },
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(34.dp)
                        .clip(CircleShape)
                        .background(if (running) Color(0x2EFFFFFF) else accent)
                        .border(
                            0.7.dp,
                            if (running) Color(0x45FFFFFF) else accentBright.copy(alpha = 0.6f),
                            CircleShape,
                        )
                        .padding(horizontal = 14.dp),
                ) {
                    Text(
                        text = if (running) "暂停" else "开始",
                        color = Color.White,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }
        }

        // Preset Selector Chips + Reset / StandBy
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            FocusTimerPreset.entries.forEach { preset ->
                val selected = selectedPreset == preset
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .weight(1f)
                        .height(30.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(if (selected) accent.copy(alpha = 0.24f) else Color(0x14FFFFFF))
                        .border(
                            0.65.dp,
                            if (selected) accentBright.copy(alpha = 0.60f) else Color(0x20FFFFFF),
                            RoundedCornerShape(10.dp),
                        )
                        .clickable {
                            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            selectedPreset = preset
                            running = false
                            remainingSec = preset.minutes * 60
                        },
                ) {
                    Text(
                        text = preset.label,
                        color = if (selected) Color.White else Color(0xB8CBD5E1),
                        fontSize = 11.5.sp,
                        fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                    )
                }
            }

            if (remainingSec < totalSec) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(30.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(Color(0x18FFFFFF))
                        .clickable {
                            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            running = false
                            remainingSec = totalSec
                        }
                        .padding(horizontal = 9.dp),
                ) {
                    Text("重置", color = Color(0xCCFFFFFF), fontSize = 11.sp)
                }
            } else {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(30.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(Color(0x18FFFFFF))
                        .clickable { onOpenStandBy() }
                        .padding(horizontal = 9.dp),
                ) {
                    Text("桌搭 ↗", color = accentBright, fontSize = 11.sp, fontWeight = FontWeight.Medium)
                }
            }
        }
    }
}
