package ai.astmora.workbench.launcher

import android.graphics.BlurMaskFilter
import android.graphics.Color as AndroidColor
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.PorterDuff
import android.graphics.PorterDuffXfermode
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.Typeface
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.IntSize
import ai.astmora.workbench.AstmoraCoreMood
import ai.astmora.workbench.R
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.sin

/**
 * Full-Screen 60fps Living Ceramic-White Robot Stage.
 * Combines the 9:16 photorealistic blank-visor ceramic robot bust with:
 * - Organic breathing float, micro-scale respiration, gentle head sway & touch bounce.
 * - Non-consuming touch gaze tracking ("指哪看哪") + micro 3D ceramic bust parallax tilt.
 * - EVE × Atlas Volumetric OLED Eye Engine inside the pixel-locked Obsidian Visor:
 *   real multi-radius Gaussian bloom, luminous vertical phosphor gradients, organic eyelid
 *   sculpting (blinking, happy smile, charging calm, sleepy night, curious alert, listening),
 *   faint OLED micro-scanlines, and top obsidian glass reflection sheen.
 */
@Composable
internal fun AstmoraLivingRobotStage(
    mood: AstmoraCoreMood,
    voicePhase: RobotVoicePhase,
    micRms: Float,
    speakingRms: Float,
    progressPercent: Int,
    compactMode: Boolean,
    animate: Boolean = true,
    alivePosture: RobotAlivePosture = RobotAlivePosture.StandbyLocal,
    batteryPercent: Int = -1,
    isCharging: Boolean = false,
    enableGazeTracking: Boolean = true,
    modifier: Modifier = Modifier,
    onTapRobot: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val haptics = LocalHapticFeedback.current
    val density = LocalDensity.current.density

    var happyUntilMs by remember { mutableLongStateOf(0L) }
    val touchScale = remember { Animatable(1f) }
    var stageSize by remember { mutableStateOf(IntSize.Zero) }

    // Non-consuming pointer gaze target in [-1f..+1f] relative to the robot's visor center
    var gazeTargetX by remember { mutableFloatStateOf(0f) }
    var gazeTargetY by remember { mutableFloatStateOf(0f) }
    var gazeNonce by remember { mutableIntStateOf(0) }

    LaunchedEffect(gazeNonce) {
        if (gazeNonce <= 0) return@LaunchedEffect
        delay(2_600L)
        gazeTargetX = 0f
        gazeTargetY = 0f
    }

    val smoothGazeX by animateFloatAsState(
        targetValue = gazeTargetX,
        animationSpec = spring(dampingRatio = 0.78f, stiffness = 210f),
        label = "robotGazeX",
    )
    val smoothGazeY by animateFloatAsState(
        targetValue = gazeTargetY,
        animationSpec = spring(dampingRatio = 0.78f, stiffness = 210f),
        label = "robotGazeY",
    )

    val breathPhase: Float
    val glancePhase: Float
    val fastWavePhase: Float
    if (animate) {
        val transition = rememberInfiniteTransition(label = "living_robot_life")
        breathPhase = transition.animateFloat(
            initialValue = 0f,
            targetValue = (2.0 * PI).toFloat(),
            animationSpec = infiniteRepeatable(
                animation = tween(
                    durationMillis = if (alivePosture == RobotAlivePosture.LateNight) 5400 else 4200,
                    easing = LinearEasing,
                ),
                repeatMode = RepeatMode.Restart,
            ),
            label = "breathPhase",
        ).value
        glancePhase = transition.animateFloat(
            initialValue = 0f,
            targetValue = (2.0 * PI).toFloat(),
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = 8400, easing = LinearEasing),
                repeatMode = RepeatMode.Restart,
            ),
            label = "glancePhase",
        ).value
        fastWavePhase = transition.animateFloat(
            initialValue = 0f,
            targetValue = (2.0 * PI).toFloat(),
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = 1500, easing = LinearEasing),
                repeatMode = RepeatMode.Restart,
            ),
            label = "fastWavePhase",
        ).value
    } else {
        breathPhase = 0f
        glancePhase = 0f
        fastWavePhase = 0f
    }

    val effectiveMood = when {
        mood == AstmoraCoreMood.Confirm || alivePosture == RobotAlivePosture.ApprovalPending -> AstmoraCoreMood.Confirm
        mood == AstmoraCoreMood.Stopped -> AstmoraCoreMood.Stopped
        voicePhase == RobotVoicePhase.Listening -> AstmoraCoreMood.Listening
        voicePhase == RobotVoicePhase.Speaking -> AstmoraCoreMood.Speaking
        voicePhase == RobotVoicePhase.Thinking ||
            mood == AstmoraCoreMood.Thinking ||
            alivePosture == RobotAlivePosture.Executing -> AstmoraCoreMood.Thinking
        else -> mood
    }

    val activeRms = when (voicePhase) {
        RobotVoicePhase.Listening -> micRms.coerceIn(0f, 1f)
        RobotVoicePhase.Speaking -> speakingRms.coerceIn(0f, 1f)
        else -> 0f
    }
    val smoothRms by animateFloatAsState(
        targetValue = activeRms,
        animationSpec = spring(dampingRatio = 0.72f, stiffness = 420f),
        label = "smoothVoiceRms",
    )

    val auraTargetArgb = when (effectiveMood) {
        AstmoraCoreMood.Standby, AstmoraCoreMood.Drive -> alivePosture.accentArgb
        else -> effectiveMood.accentArgb
    }
    val auraColor by animateColorAsState(
        targetValue = Color(auraTargetArgb),
        animationSpec = tween(durationMillis = 520),
        label = "robotAuraColor",
    )

    val stageShiftFrac by animateFloatAsState(
        targetValue = if (compactMode) 1f else 0f,
        animationSpec = spring(dampingRatio = 0.86f, stiffness = 340f),
        label = "compactShift",
    )

    val calmFactor = if (alivePosture == RobotAlivePosture.LateNight && voicePhase == RobotVoicePhase.Idle) 0.65f else 1f
    val breathSin = sin(breathPhase.toDouble()).toFloat()
    val swaySin = sin(glancePhase.toDouble()).toFloat()
    val floatY = breathSin * 4.8f * calmFactor * density
    val breathScale = 1f + breathSin * 0.009f * calmFactor + smoothRms * 0.014f
    val headSwayDeg = swaySin * 0.65f * calmFactor

    val scratch = remember(density) { VisorPaintScratch(density) }

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(Color(0xFF060912))
            .onSizeChanged { stageSize = it }
            .pointerInput(enableGazeTracking) {
                if (!enableGazeTracking) return@pointerInput
                awaitPointerEventScope {
                    while (true) {
                        val event = awaitPointerEvent(PointerEventPass.Initial)
                        val pt = event.changes.firstOrNull { it.pressed }?.position
                        if (pt != null && stageSize.width > 1 && stageSize.height > 1) {
                            val w = stageSize.width.toFloat()
                            val h = stageSize.height.toFloat()
                            val nx = ((pt.x - w * 0.5f) / (w * 0.48f)).coerceIn(-1f, 1f)
                            val ny = ((pt.y - h * 0.448f) / (h * 0.42f)).coerceIn(-1f, 1f)
                            gazeTargetX = nx
                            gazeTargetY = ny
                            gazeNonce++
                        }
                    }
                }
            }
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) {
                haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                happyUntilMs = System.currentTimeMillis() + 2400L
                scope.launch {
                    touchScale.animateTo(0.972f, spring(dampingRatio = 0.7f, stiffness = 680f))
                    touchScale.animateTo(1.016f, spring(dampingRatio = 0.55f, stiffness = 420f))
                    touchScale.animateTo(1f, spring(dampingRatio = 0.76f, stiffness = 360f))
                }
                onTapRobot()
            },
    ) {
        // Layer 1: Dynamic Atmospheric Aurora Halo behind the Robot's Head & Ear Pods
        Canvas(modifier = Modifier.fillMaxSize()) {
            val w = size.width
            val h = size.height
            val haloAlphaBase = if (alivePosture == RobotAlivePosture.LateNight && voicePhase == RobotVoicePhase.Idle) {
                0.15f
            } else {
                0.24f
            }
            val center = Offset(
                w * (0.5f + smoothGazeX * 0.03f),
                h * (0.40f - stageShiftFrac * 0.16f + smoothGazeY * 0.02f),
            )
            val radius = (w * (0.68f + breathSin * 0.03f + smoothRms * 0.16f)).coerceAtLeast(1f)
            drawCircle(
                brush = Brush.radialGradient(
                    colors = listOf(
                        auraColor.copy(alpha = (haloAlphaBase + smoothRms * 0.22f).coerceAtMost(0.48f)),
                        auraColor.copy(alpha = 0.08f + smoothRms * 0.08f),
                        Color.Transparent,
                    ),
                    center = center,
                    radius = radius,
                ),
                radius = radius,
                center = center,
            )
        }

        // Layer 2 + 3: Unified Transparent Floating EVE × Atlas Ceramic Robot + Pixel-Locked 60fps Volumetric OLED Visor
        Box(
            modifier = Modifier
                .fillMaxSize()
                .graphicsLayer {
                    val s = breathScale * touchScale.value * (1f - stageShiftFrac * 0.22f)
                    scaleX = s
                    scaleY = s
                    translationY = floatY - stageShiftFrac * size.height * 0.16f
                    rotationZ = headSwayDeg * (1f - stageShiftFrac * 0.6f)
                    cameraDistance = 18f * density
                    val tiltDamp = 1f - stageShiftFrac * 0.65f
                    rotationY = smoothGazeX * 3.1f * tiltDamp
                    rotationX = -smoothGazeY * 1.9f * tiltDamp
                },
        ) {
            BoxWithConstraints(modifier = Modifier.fillMaxSize()) {
                val boxW = constraints.maxWidth.toFloat()
                val boxH = constraints.maxHeight.toFloat()
                val drawSizePx = minOf(boxW * 0.88f, boxH * 0.56f).coerceAtLeast(1f)
                val offX = (boxW - drawSizePx) * 0.5f
                val offY = (boxH - drawSizePx) * 0.42f
                val drawSizeDp = with(androidx.compose.ui.platform.LocalDensity.current) { drawSizePx.toDp() }
                val offXDp = with(androidx.compose.ui.platform.LocalDensity.current) { offX.toDp() }
                val offYDp = with(androidx.compose.ui.platform.LocalDensity.current) { offY.toDp() }

                Image(
                    painter = painterResource(R.drawable.astmora_living_robot),
                    contentDescription = "Astmora 智能中枢机器人",
                    contentScale = ContentScale.Fit,
                    modifier = Modifier
                        .offset(x = offXDp, y = offYDp)
                        .size(drawSizeDp),
                )

                // 60fps Interactive Perspective-Matched Atlas Optical Visor — pixel-locked to 768x768 3/4 Atlas robot
                Canvas(modifier = Modifier.fillMaxSize()) {
                    if (boxW <= 1f || boxH <= 1f) return@Canvas

                    val visorCx = offX + drawSizePx * 0.4520f
                    val visorCy = offY + drawSizePx * 0.4680f
                    val visorW = drawSizePx * 0.3050f
                    val visorH = drawSizePx * 0.4400f

                    val blinkAmount = computeBlinkFactor(breathPhase)
                    val pointerStrength = maxOf(abs(smoothGazeX), abs(smoothGazeY)).coerceIn(0f, 1f)
                    val idleGlanceX = computeGentleGlance(glancePhase) * visorW * 0.055f
                    val idleGlanceY = sin((glancePhase * 0.5f).toDouble()).toFloat() * visorH * 0.018f
                    val pointerGlanceX = smoothGazeX * visorW * 0.095f
                    val pointerGlanceY = smoothGazeY * visorH * 0.065f
                    val combinedGlanceX = idleGlanceX * (1f - pointerStrength) + pointerGlanceX
                    val combinedGlanceY = idleGlanceY * (1f - pointerStrength) + pointerGlanceY

                    val isHappy = System.currentTimeMillis() < happyUntilMs

                    drawIntoCanvas { canvas ->
                        drawLivingVisorHud(
                            canvas = canvas.nativeCanvas,
                            s = scratch,
                            cx = visorCx,
                            cy = visorCy,
                            visorW = visorW,
                            visorH = visorH,
                            density = density,
                            mood = effectiveMood,
                            alivePosture = alivePosture,
                            voicePhase = voicePhase,
                            rms = smoothRms,
                            wavePhase = fastWavePhase,
                            blinkAmount = blinkAmount,
                            glanceX = combinedGlanceX,
                            glanceY = combinedGlanceY,
                            isHappy = isHappy,
                            progressPercent = progressPercent,
                            batteryPercent = batteryPercent,
                            isCharging = isCharging,
                        )
                    }
                }
            }
        }

        // Layer 4: Subtle OLED Top & Bottom Edge Scrims so corner controls & subtitles read cleanly
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(
                    Brush.verticalGradient(
                        0.0f to Color(0xC0060912),
                        0.16f to Color(0x00060912),
                        0.60f to Color(0x00060912),
                        0.78f to Color(0xBA060912),
                        1.0f to Color(0xFA060912),
                    ),
                ),
        )
    }
}

private enum class VolumetricEyeStyle {
    Standby,
    Happy,
    Charging,
    Sleepy,
    Curious,
    Listening,
    Speaking,
}

private class VisorPaintScratch(density: Float) {
    val fill = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.FILL }
    val stroke = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
    }
    val text = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        textAlign = Paint.Align.CENTER
        typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
    }
    val eyeGradient = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
        maskFilter = BlurMaskFilter((0.8f * density).coerceAtLeast(1f), BlurMaskFilter.Blur.NORMAL)
    }
    val bloomWide = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
        maskFilter = BlurMaskFilter((15f * density).coerceAtLeast(14f), BlurMaskFilter.Blur.NORMAL)
    }
    val bloomTight = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
        maskFilter = BlurMaskFilter((5f * density).coerceAtLeast(5f), BlurMaskFilter.Blur.NORMAL)
    }
    val lidClear = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
        xfermode = PorterDuffXfermode(PorterDuff.Mode.CLEAR)
        maskFilter = BlurMaskFilter((1.1f * density).coerceAtLeast(1.2f), BlurMaskFilter.Blur.NORMAL)
    }
    val scanline = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = (0.85f * density).coerceAtLeast(1f)
        color = AndroidColor.argb(30, 4, 10, 20)
        xfermode = PorterDuffXfermode(PorterDuff.Mode.SRC_ATOP)
    }
    val glassSheen = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
        color = AndroidColor.argb(15, 255, 255, 255)
        maskFilter = BlurMaskFilter((10f * density).coerceAtLeast(10f), BlurMaskFilter.Blur.NORMAL)
    }
    val rect = RectF()
    val layerRect = RectF()
    val path = Path()

    // Cached vertical LinearGradient so we don't allocate a shader on every 60fps frame unless colors/Y move
    private var lastGradKey: Long = 0L
    private var cachedShader: LinearGradient? = null

    fun eyeShader(y0: Float, y1: Float, topColor: Int, botColor: Int): LinearGradient {
        val q0 = (y0 * 0.5f).toInt().toLong()
        val q1 = (y1 * 0.5f).toInt().toLong()
        val key = (topColor.toLong() shl 32) xor (botColor.toLong() and 0xFFFFFFFFL) xor (q0 shl 12) xor q1
        val existing = cachedShader
        if (existing != null && key == lastGradKey) return existing
        val created = LinearGradient(0f, y0, 0f, y1, topColor, botColor, Shader.TileMode.CLAMP)
        cachedShader = created
        lastGradKey = key
        return created
    }
}

private fun computeBlinkFactor(phase: Float): Float {
    val start = 5.72f
    val mid = 5.89f
    val end = 6.06f
    return when {
        phase < start || phase > end -> 0f
        phase <= mid -> ((phase - start) / (mid - start)).coerceIn(0f, 1f)
        else -> ((end - phase) / (end - mid)).coerceIn(0f, 1f)
    }
}

private fun computeGentleGlance(phase: Float): Float {
    val raw = sin(phase.toDouble()).toFloat()
    return when {
        abs(raw) < 0.35f -> 0f
        raw > 0f -> ((raw - 0.35f) / 0.65f).coerceIn(0f, 1f)
        else -> ((raw + 0.35f) / 0.65f).coerceIn(-1f, 0f)
    }
}

private fun drawLivingVisorHud(
    canvas: android.graphics.Canvas,
    s: VisorPaintScratch,
    cx: Float,
    cy: Float,
    visorW: Float,
    visorH: Float,
    density: Float,
    mood: AstmoraCoreMood,
    alivePosture: RobotAlivePosture,
    voicePhase: RobotVoicePhase,
    rms: Float,
    wavePhase: Float,
    blinkAmount: Float,
    glanceX: Float,
    glanceY: Float,
    isHappy: Boolean,
    progressPercent: Int,
    batteryPercent: Int,
    isCharging: Boolean,
) {
    val eyeY = cy - visorH * 0.055f + glanceY
    val baseStroke = (visorW * 0.044f).coerceAtLeast(2.4f * density)

    when {
        mood == AstmoraCoreMood.Confirm -> {
            val pulse = 0.88f + 0.12f * sin(wavePhase.toDouble()).toFloat()
            val hBar = visorH * 0.20f * pulse
            s.bloomWide.color = AndroidColor.argb(120, 245, 158, 11)
            s.rect.set(cx - baseStroke * 0.7f, cy - hBar, cx + baseStroke * 0.7f, cy + visorH * 0.03f)
            canvas.drawRoundRect(s.rect, baseStroke, baseStroke, s.bloomWide)
            s.fill.color = AndroidColor.rgb(253, 224, 71)
            canvas.drawRoundRect(s.rect, baseStroke, baseStroke, s.fill)
            s.fill.color = AndroidColor.rgb(254, 249, 195)
            canvas.drawCircle(cx, cy + visorH * 0.14f, baseStroke * 0.56f, s.fill)

            s.text.textSize = (visorW * 0.092f).coerceAtLeast(10f * density)
            s.text.color = AndroidColor.argb(215, 253, 230, 138)
            canvas.drawText("CONFIRM", cx, cy + visorH * 0.32f, s.text)
        }

        mood == AstmoraCoreMood.Stopped -> {
            val bx = visorW * 0.12f
            val bh = visorH * 0.16f
            val bw = baseStroke * 0.65f
            s.bloomTight.color = AndroidColor.argb(130, 244, 63, 94)
            for (dir in intArrayOf(-1, 1)) {
                val x = cx + dir * bx
                s.rect.set(x - bw, cy - bh, x + bw, cy + bh)
                canvas.drawRoundRect(s.rect, bw, bw, s.bloomTight)
                s.fill.color = AndroidColor.rgb(251, 113, 133)
                canvas.drawRoundRect(s.rect, bw, bw, s.fill)
            }
        }

        voicePhase == RobotVoicePhase.Listening -> {
            canvas.save()
            canvas.translate(cx + visorW * 0.035f + glanceX * 0.4f, cy + glanceY * 0.4f)
            canvas.rotate(-4.5f)
            drawVoiceWaveBars(
                canvas = canvas,
                s = s,
                cx = 0f,
                cy = 0f,
                spanW = visorW * 0.44f,
                maxHalfH = visorH * 0.155f,
                barCount = 5,
                rms = rms.coerceAtLeast(0.16f),
                wavePhase = wavePhase,
                primaryColor = AndroidColor.rgb(71, 157, 255),
                secondaryColor = AndroidColor.rgb(186, 230, 253),
                barWidth = (visorW * 0.044f).coerceAtLeast(2.3f * density),
            )
            canvas.restore()
        }

        voicePhase == RobotVoicePhase.Speaking -> {
            canvas.save()
            canvas.translate(cx + visorW * 0.035f + glanceX * 0.35f, cy + glanceY * 0.35f)
            canvas.rotate(-4.5f)
            drawVoiceWaveBars(
                canvas = canvas,
                s = s,
                cx = 0f,
                cy = 0f,
                spanW = visorW * 0.48f,
                maxHalfH = visorH * 0.155f,
                barCount = 7,
                rms = rms.coerceAtLeast(0.24f),
                wavePhase = wavePhase * 1.35f,
                primaryColor = AndroidColor.rgb(45, 212, 191),
                secondaryColor = AndroidColor.rgb(207, 250, 254),
                barWidth = (visorW * 0.036f).coerceAtLeast(2.0f * density),
            )
            canvas.restore()
        }

        voicePhase == RobotVoicePhase.Thinking || mood == AstmoraCoreMood.Thinking -> {
            // Iconic Atlas single razor vertical optical scanner sweeping across curved 3/4 obsidian glass
            val scanOffset = cos((wavePhase * 1.15f).toDouble()).toFloat() * visorW * 0.22f
            val beamHalfW = (visorW * 0.036f).coerceAtLeast(2.2f * density)
            val beamHalfH = visorH * 0.135f

            canvas.save()
            canvas.translate(cx + scanOffset, cy)
            canvas.rotate(-4.5f)
            s.rect.set(-beamHalfW * 2.4f, -beamHalfH * 1.15f, beamHalfW * 2.4f, beamHalfH * 1.15f)
            s.bloomWide.color = AndroidColor.argb(160, 129, 140, 248)
            canvas.drawRoundRect(s.rect, beamHalfW * 2.4f, beamHalfW * 2.4f, s.bloomWide)

            s.rect.set(-beamHalfW * 1.45f, -beamHalfH * 1.05f, beamHalfW * 1.45f, beamHalfH * 1.05f)
            s.bloomTight.color = AndroidColor.argb(200, 56, 189, 248)
            canvas.drawRoundRect(s.rect, beamHalfW * 1.45f, beamHalfW * 1.45f, s.bloomTight)

            s.rect.set(-beamHalfW, -beamHalfH, beamHalfW, beamHalfH)
            s.fill.color = AndroidColor.rgb(244, 253, 255)
            canvas.drawRoundRect(s.rect, beamHalfW, beamHalfW, s.fill)
            canvas.restore()

            val label = when {
                progressPercent in 1..99 -> "${progressPercent}%"
                alivePosture == RobotAlivePosture.Executing -> "EXEC"
                else -> "THINKING"
            }
            s.text.textSize = (visorW * 0.105f).coerceAtLeast(10f * density)
            s.text.color = AndroidColor.argb(215, 186, 230, 253)
            canvas.drawText(label, cx, cy + visorH * 0.26f, s.text)
        }

        isHappy -> {
            drawVolumetricOledEyes(
                canvas = canvas,
                s = s,
                cx = cx + glanceX * 0.45f,
                eyeY = eyeY,
                visorW = visorW,
                visorH = visorH,
                density = density,
                style = VolumetricEyeStyle.Happy,
                blinkAmount = 0f,
                rmsBoost = 0f,
                topColor = AndroidColor.rgb(224, 242, 254),
                botColor = AndroidColor.rgb(129, 140, 248),
                bloomColor = AndroidColor.argb(185, 99, 102, 241),
            )
        }

        alivePosture == RobotAlivePosture.LateNight -> {
            drawVolumetricOledEyes(
                canvas = canvas,
                s = s,
                cx = cx + glanceX * 0.65f,
                eyeY = eyeY + visorH * 0.02f,
                visorW = visorW,
                visorH = visorH,
                density = density,
                style = VolumetricEyeStyle.Sleepy,
                blinkAmount = blinkAmount,
                rmsBoost = 0f,
                topColor = AndroidColor.rgb(199, 210, 254),
                botColor = AndroidColor.rgb(99, 102, 241),
                bloomColor = AndroidColor.argb(120, 99, 102, 241),
            )
        }

        alivePosture == RobotAlivePosture.Charging || isCharging -> {
            drawVolumetricOledEyes(
                canvas = canvas,
                s = s,
                cx = cx + glanceX,
                eyeY = eyeY,
                visorW = visorW,
                visorH = visorH,
                density = density,
                style = VolumetricEyeStyle.Charging,
                blinkAmount = blinkAmount,
                rmsBoost = 0f,
                topColor = AndroidColor.rgb(220, 252, 240),
                botColor = AndroidColor.rgb(45, 212, 191),
                bloomColor = AndroidColor.argb(175, 16, 185, 129),
            )
            drawChargingBezelPill(
                canvas = canvas,
                s = s,
                cx = cx,
                pillCenterY = cy + visorH * 0.34f,
                visorW = visorW,
                density = density,
                batteryPercent = batteryPercent,
                wavePhase = wavePhase,
            )
        }

        alivePosture == RobotAlivePosture.NoticeAlert -> {
            drawVolumetricOledEyes(
                canvas = canvas,
                s = s,
                cx = cx + glanceX,
                eyeY = eyeY,
                visorW = visorW,
                visorH = visorH,
                density = density,
                style = VolumetricEyeStyle.Curious,
                blinkAmount = blinkAmount,
                rmsBoost = 0f,
                topColor = AndroidColor.rgb(224, 247, 255),
                botColor = AndroidColor.rgb(56, 189, 248),
                bloomColor = AndroidColor.argb(175, 56, 189, 248),
            )
            val pingAlpha = (100 + 115 * (0.5f + 0.5f * sin(wavePhase.toDouble()).toFloat())).toInt()
            s.bloomTight.color = AndroidColor.argb(pingAlpha, 56, 189, 248)
            canvas.drawCircle(cx, cy + visorH * 0.31f, baseStroke * 0.52f, s.bloomTight)
            s.fill.color = AndroidColor.argb(pingAlpha, 186, 230, 253)
            canvas.drawCircle(cx, cy + visorH * 0.31f, baseStroke * 0.30f, s.fill)
        }

        else -> {
            val isDrive = mood == AstmoraCoreMood.Drive
            drawVolumetricOledEyes(
                canvas = canvas,
                s = s,
                cx = cx + glanceX,
                eyeY = eyeY,
                visorW = visorW,
                visorH = visorH,
                density = density,
                style = VolumetricEyeStyle.Standby,
                blinkAmount = blinkAmount,
                rmsBoost = 0f,
                topColor = if (isDrive) AndroidColor.rgb(209, 250, 229) else AndroidColor.rgb(224, 247, 255),
                botColor = if (isDrive) AndroidColor.rgb(16, 185, 129) else AndroidColor.rgb(56, 189, 248),
                bloomColor = if (isDrive) AndroidColor.argb(170, 16, 185, 129) else AndroidColor.argb(170, 56, 189, 248),
            )
        }
    }

    // Subtle diagonal curved obsidian glass specular sheen OVER the HUD so OLED graphics sit behind glass
    s.path.reset()
    s.path.moveTo(cx - visorW * 0.45f, cy - visorH * 0.44f)
    s.path.lineTo(cx + visorW * 0.04f, cy - visorH * 0.44f)
    s.path.lineTo(cx - visorW * 0.18f, cy + visorH * 0.14f)
    s.path.lineTo(cx - visorW * 0.45f, cy + visorH * 0.04f)
    s.path.close()
    canvas.drawPath(s.path, s.glassSheen)
}

/**
 * Flagship 3/4 Atlas Perspective-Matched Optical Light-Slit Engine:
 * Renders razor-sleek incandescent white-core optical slits with multi-radius Gaussian bloom
 * tilted -4.5° along the curved obsidian glass, with natural 3/4 foreshortening (far slit 0.86x).
 */
private fun drawVolumetricOledEyes(
    canvas: android.graphics.Canvas,
    s: VisorPaintScratch,
    cx: Float,
    eyeY: Float,
    visorW: Float,
    visorH: Float,
    density: Float,
    style: VolumetricEyeStyle,
    blinkAmount: Float,
    rmsBoost: Float,
    topColor: Int,
    botColor: Int,
    bloomColor: Int,
) {
    val blinkClosure = blinkAmount.coerceIn(0f, 0.96f)
    val baseW = (visorW * 0.072f).coerceAtLeast(3.0f * density)
    val baseH = (visorH * 0.255f).coerceAtLeast(baseW * 2.6f)

    canvas.save()
    canvas.translate(cx, eyeY)
    canvas.rotate(-4.5f)

    if (style == VolumetricEyeStyle.Sleepy) {
        // Ultra-calm single whisper-thin sleeping sapphire optical line
        val hw = visorW * 0.18f
        val hh = (baseW * 0.36f).coerceAtLeast(1.8f * density)
        s.bloomWide.color = AndroidColor.argb(120, AndroidColor.red(bloomColor), AndroidColor.green(bloomColor), AndroidColor.blue(bloomColor))
        s.rect.set(-hw * 1.15f, -hh * 2.2f, hw * 1.15f, hh * 2.2f)
        canvas.drawRoundRect(s.rect, hh * 2.2f, hh * 2.2f, s.bloomWide)
        s.fill.color = topColor
        s.rect.set(-hw, -hh, hw, hh)
        canvas.drawRoundRect(s.rect, hh, hh, s.fill)
        canvas.restore()
        return
    }

    val heightScale = when (style) {
        VolumetricEyeStyle.Happy, VolumetricEyeStyle.Speaking -> 1.14f
        VolumetricEyeStyle.Charging -> 1.04f
        VolumetricEyeStyle.Listening -> 1.08f + rmsBoost * 0.14f
        else -> 1.0f
    }
    val openFactor = (1f - blinkClosure * 0.88f).coerceAtLeast(0.10f)
    val bloomVis = (1f - blinkClosure * 0.72f).coerceAtLeast(0.24f)

    val wideAlpha = (AndroidColor.alpha(bloomColor) * 0.72f * bloomVis).toInt().coerceIn(0, 255)
    val tightAlpha = (AndroidColor.alpha(bloomColor) * 0.88f * bloomVis).toInt().coerceIn(0, 255)
    s.bloomWide.color = AndroidColor.argb(wideAlpha, AndroidColor.red(bloomColor), AndroidColor.green(bloomColor), AndroidColor.blue(bloomColor))
    s.bloomTight.color = AndroidColor.argb(tightAlpha, AndroidColor.red(botColor), AndroidColor.green(botColor), AndroidColor.blue(botColor))
    s.fill.color = AndroidColor.rgb(245, 253, 255)

    // Pair of perspective-matched optical light-slits (far left slit foreshortened 0.86x, near right slit 1.0x)
    val specs = arrayOf(
        floatArrayOf(-visorW * 0.165f, -visorH * 0.018f, baseW * 0.85f, baseH * 0.88f * heightScale * openFactor),
        floatArrayOf(visorW * 0.155f, visorH * 0.012f, baseW, baseH * heightScale * openFactor),
    )
    for (spec in specs) {
        val ex = spec[0]
        val ey = spec[1]
        val w = spec[2]
        val h = spec[3].coerceAtLeast(w)
        val hw = w * 0.5f
        val hh = h * 0.5f

        s.rect.set(ex - hw * 2.6f, ey - hh * 1.18f, ex + hw * 2.6f, ey + hh * 1.18f)
        canvas.drawRoundRect(s.rect, hw * 2.6f, hw * 2.6f, s.bloomWide)

        s.rect.set(ex - hw * 1.55f, ey - hh * 1.06f, ex + hw * 1.55f, ey + hh * 1.06f)
        canvas.drawRoundRect(s.rect, hw * 1.55f, hw * 1.55f, s.bloomTight)

        s.rect.set(ex - hw, ey - hh, ex + hw, ey + hh)
        canvas.drawRoundRect(s.rect, hw, hw, s.fill)
    }

    canvas.restore()
}

private fun drawChargingBezelPill(
    canvas: android.graphics.Canvas,
    s: VisorPaintScratch,
    cx: Float,
    pillCenterY: Float,
    visorW: Float,
    density: Float,
    batteryPercent: Int,
    wavePhase: Float,
) {
    val labelText = if (batteryPercent >= 0) "$batteryPercent%" else "CHG"
    val textSize = (visorW * 0.080f).coerceAtLeast(9.5f * density)
    s.text.textSize = textSize
    val textW = s.text.measureText(labelText)
    val fm = s.text.fontMetrics
    val textBaselineOffset = -(fm.ascent + fm.descent) * 0.5f

    val boltH = textSize * 0.84f
    val boltW = boltH * 0.56f
    val gap = textSize * 0.24f
    val contentW = boltW + gap + textW

    val pillPadX = textSize * 0.62f
    val pillPadY = textSize * 0.34f
    val pillW = contentW + pillPadX * 2f
    val pillH = textSize + pillPadY * 2f
    val pillR = pillH * 0.5f
    val pulse = 0.78f + 0.22f * sin(wavePhase.toDouble()).toFloat()

    s.rect.set(
        cx - pillW * 0.5f,
        pillCenterY - pillH * 0.5f,
        cx + pillW * 0.5f,
        pillCenterY + pillH * 0.5f,
    )

    s.fill.color = AndroidColor.argb((28 + 12 * pulse).toInt(), 16, 185, 129)
    canvas.drawRoundRect(s.rect, pillR, pillR, s.fill)

    s.stroke.color = AndroidColor.argb((88 + 32 * pulse).toInt(), 94, 234, 212)
    s.stroke.strokeWidth = (0.9f * density).coerceAtLeast(1.1f)
    canvas.drawRoundRect(s.rect, pillR, pillR, s.stroke)

    val contentLeft = cx - contentW * 0.5f
    drawMiniVectorBolt(
        canvas = canvas,
        s = s,
        cx = contentLeft + boltW * 0.5f,
        cy = pillCenterY,
        w = boltW,
        h = boltH,
        color = AndroidColor.argb((215 + 35 * pulse).toInt().coerceAtMost(255), 110, 231, 183),
    )
    s.text.color = AndroidColor.argb(240, 209, 250, 229)
    canvas.drawText(
        labelText,
        contentLeft + boltW + gap + textW * 0.5f,
        pillCenterY + textBaselineOffset,
        s.text,
    )
}

private fun drawMiniVectorBolt(
    canvas: android.graphics.Canvas,
    s: VisorPaintScratch,
    cx: Float,
    cy: Float,
    w: Float,
    h: Float,
    color: Int,
) {
    val hw = w * 0.5f
    val hh = h * 0.5f
    s.path.reset()
    s.path.moveTo(cx + hw * 0.18f, cy - hh)
    s.path.lineTo(cx - hw, cy + hh * 0.08f)
    s.path.lineTo(cx - hw * 0.06f, cy + hh * 0.08f)
    s.path.lineTo(cx - hw * 0.22f, cy + hh)
    s.path.lineTo(cx + hw, cy - hh * 0.12f)
    s.path.lineTo(cx + hw * 0.06f, cy - hh * 0.12f)
    s.path.close()
    s.fill.color = color
    canvas.drawPath(s.path, s.fill)
}

private fun drawVoiceWaveBars(
    canvas: android.graphics.Canvas,
    s: VisorPaintScratch,
    cx: Float,
    cy: Float,
    spanW: Float,
    maxHalfH: Float,
    barCount: Int,
    rms: Float,
    wavePhase: Float,
    primaryColor: Int,
    secondaryColor: Int,
    barWidth: Float,
) {
    val startX = cx - spanW * 0.5f
    val stepX = spanW / (barCount - 1).coerceAtLeast(1)
    val mid = (barCount - 1) * 0.5f
    for (i in 0 until barCount) {
        val bx = startX + i * stepX
        val taper = (1f - abs(i - mid) / (mid + 0.65f)).coerceIn(0.28f, 1f)
        val osc = 0.5f + 0.5f * sin((wavePhase * 2.2f + i * 0.95f).toDouble()).toFloat()
        val amp = (0.18f + rms * 0.62f + osc * 0.28f * (0.35f + rms)) * taper
        val halfH = (maxHalfH * amp).coerceAtLeast(barWidth * 0.7f)
        val col = if (i % 2 == 0) primaryColor else secondaryColor

        s.bloomTight.color = AndroidColor.argb(95, AndroidColor.red(col), AndroidColor.green(col), AndroidColor.blue(col))
        s.rect.set(bx - barWidth * 0.6f, cy - halfH, bx + barWidth * 0.6f, cy + halfH)
        canvas.drawRoundRect(s.rect, barWidth, barWidth, s.bloomTight)

        s.fill.color = col
        s.rect.set(bx - barWidth * 0.5f, cy - halfH, bx + barWidth * 0.5f, cy + halfH)
        canvas.drawRoundRect(s.rect, barWidth * 0.5f, barWidth * 0.5f, s.fill)
    }
}
