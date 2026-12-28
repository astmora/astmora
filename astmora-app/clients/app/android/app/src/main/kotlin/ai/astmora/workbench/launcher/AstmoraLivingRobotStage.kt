package ai.astmora.workbench.launcher

import android.graphics.Color as AndroidColor
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RadialGradient
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.Typeface
import androidx.compose.animation.Crossfade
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
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.IntSize
import ai.astmora.workbench.AstmoraCoreMood
import ai.astmora.workbench.AstmoraRobotProfileStore
import ai.astmora.workbench.AstmoraRobotSfx
import ai.astmora.workbench.AstmoraRobotSfxKind
import ai.astmora.workbench.R
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.PI
import kotlin.math.abs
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
    dutyExpandedShift: Boolean = false,
    animate: Boolean = true,
    alivePosture: RobotAlivePosture = RobotAlivePosture.StandbyLocal,
    batteryPercent: Int = -1,
    isCharging: Boolean = false,
    enableGazeTracking: Boolean = true,
    sfxMuted: Boolean = false,
    suppressPhaseSfx: Boolean = false,
    modifier: Modifier = Modifier,
    onTapRobot: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val haptics = LocalHapticFeedback.current
    val density = LocalDensity.current.density
    val robotProfile by AstmoraRobotProfileStore.profile.collectAsState()
    val isGirl = robotProfile.isGirl

    LaunchedEffect(Unit) {
        AstmoraRobotProfileStore.refreshFromServer(context)
    }

    var prevVoicePhase by remember { mutableStateOf(voicePhase) }
    LaunchedEffect(voicePhase, robotProfile.sfxEnabled, sfxMuted, suppressPhaseSfx, isGirl) {
        if (voicePhase != prevVoicePhase) {
            if (robotProfile.sfxEnabled && !sfxMuted && !suppressPhaseSfx) {
                when (voicePhase) {
                    RobotVoicePhase.Listening -> AstmoraRobotSfx.play(AstmoraRobotSfxKind.Listen, isGirl)
                    RobotVoicePhase.Thinking -> AstmoraRobotSfx.play(AstmoraRobotSfxKind.Thinking, isGirl)
                    else -> {}
                }
            }
            prevVoicePhase = voicePhase
        }
    }

    val happyUntilMsRef = remember { LongArray(1) }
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

    // Keep ALL continuous animation states deferred (never unwrap .value in composition!)
    // so AstmoraLivingRobotStage achieves 0 recompositions/sec during breathing, blinking,
    // gaze tracking, and voice reactivity — all reads happen strictly in graphicsLayer/Canvas.
    val smoothGazeXState = animateFloatAsState(
        targetValue = gazeTargetX,
        animationSpec = spring(dampingRatio = 0.78f, stiffness = 210f),
        label = "robotGazeX",
    )
    val smoothGazeYState = animateFloatAsState(
        targetValue = gazeTargetY,
        animationSpec = spring(dampingRatio = 0.78f, stiffness = 210f),
        label = "robotGazeY",
    )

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

    val needsFastWave = animate && (
        effectiveMood == AstmoraCoreMood.Confirm ||
            effectiveMood == AstmoraCoreMood.Thinking ||
            voicePhase == RobotVoicePhase.Listening ||
            voicePhase == RobotVoicePhase.Speaking ||
            voicePhase == RobotVoicePhase.Thinking ||
            alivePosture == RobotAlivePosture.Charging ||
            alivePosture == RobotAlivePosture.NoticeAlert ||
            isCharging
        )

    val zeroPhaseState = remember { mutableFloatStateOf(0f) }
    val breathPhaseState: State<Float>
    val glancePhaseState: State<Float>
    val fastWavePhaseState: State<Float>
    if (animate) {
        val transition = rememberInfiniteTransition(label = "living_robot_life")
        breathPhaseState = transition.animateFloat(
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
        )
        glancePhaseState = transition.animateFloat(
            initialValue = 0f,
            targetValue = (2.0 * PI).toFloat(),
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = 8400, easing = LinearEasing),
                repeatMode = RepeatMode.Restart,
            ),
            label = "glancePhase",
        )
        fastWavePhaseState = if (needsFastWave) {
            transition.animateFloat(
                initialValue = 0f,
                targetValue = (2.0 * PI).toFloat(),
                animationSpec = infiniteRepeatable(
                    animation = tween(durationMillis = 1500, easing = LinearEasing),
                    repeatMode = RepeatMode.Restart,
                ),
                label = "fastWavePhase",
            )
        } else {
            zeroPhaseState
        }
    } else {
        breathPhaseState = zeroPhaseState
        glancePhaseState = zeroPhaseState
        fastWavePhaseState = zeroPhaseState
    }

    val activeRms = when (voicePhase) {
        RobotVoicePhase.Listening -> micRms.coerceIn(0f, 1f)
        RobotVoicePhase.Speaking -> speakingRms.coerceIn(0f, 1f)
        else -> 0f
    }
    val smoothRmsState = animateFloatAsState(
        targetValue = activeRms,
        animationSpec = spring(dampingRatio = 0.72f, stiffness = 420f),
        label = "smoothVoiceRms",
    )

    val auraTargetArgb = when {
        isGirl && (effectiveMood == AstmoraCoreMood.Standby || effectiveMood == AstmoraCoreMood.Drive || effectiveMood == AstmoraCoreMood.Listening) ->
            0xFFFB7185.toInt()
        isGirl && effectiveMood == AstmoraCoreMood.Speaking -> 0xFFFDA4AF.toInt()
        effectiveMood == AstmoraCoreMood.Standby || effectiveMood == AstmoraCoreMood.Drive -> alivePosture.accentArgb
        else -> effectiveMood.accentArgb
    }
    val auraColorState = animateColorAsState(
        targetValue = Color(auraTargetArgb),
        animationSpec = tween(durationMillis = 520),
        label = "robotAuraColor",
    )

    val stageShiftState = animateFloatAsState(
        targetValue = if (compactMode) 1f else 0f,
        animationSpec = spring(dampingRatio = 0.86f, stiffness = 340f),
        label = "compactShift",
    )
    val dutyShiftState = animateFloatAsState(
        targetValue = if (dutyExpandedShift && !compactMode) 1f else 0f,
        animationSpec = spring(dampingRatio = 0.84f, stiffness = 320f),
        label = "dutyExpandedShift",
    )

    val calmFactor = if (alivePosture == RobotAlivePosture.LateNight && voicePhase == RobotVoicePhase.Idle) 0.65f else 1f
    val scratch = remember(density) { VisorPaintScratch(density) }
    val edgeScrimBrush = remember {
        Brush.verticalGradient(
            0.0f to Color(0xA8060912),
            0.14f to Color(0x00060912),
            0.70f to Color(0x00060912),
            0.84f to Color(0xB8060912),
            1.0f to Color(0xF6060912),
        )
    }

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
                if (robotProfile.sfxEnabled && !sfxMuted) {
                    AstmoraRobotSfx.play(AstmoraRobotSfxKind.Greet, isGirl)
                }
                happyUntilMsRef[0] = System.currentTimeMillis() + 2400L
                scope.launch {
                    touchScale.animateTo(0.972f, spring(dampingRatio = 0.7f, stiffness = 680f))
                    touchScale.animateTo(1.016f, spring(dampingRatio = 0.55f, stiffness = 420f))
                    touchScale.animateTo(1f, spring(dampingRatio = 0.76f, stiffness = 360f))
                }
                onTapRobot()
            },
    ) {
        // Layer 1: Dynamic Atmospheric Aurora Halo behind the Robot's Head & Ear Pods
        // Zero per-frame allocations via cached unit-radius RadialGradient + canvas matrix scale.
        Canvas(modifier = Modifier.fillMaxSize()) {
            val w = size.width
            val h = size.height
            if (w <= 1f || h <= 1f) return@Canvas
            val breathSin = sin(breathPhaseState.value.toDouble()).toFloat()
            val smoothRms = smoothRmsState.value
            val smoothGazeX = smoothGazeXState.value
            val smoothGazeY = smoothGazeYState.value
            val stageShiftFrac = stageShiftState.value
            val dutyShiftFrac = dutyShiftState.value
            val auraArgb = auraColorState.value.toArgb()
            val haloAlphaBase = if (alivePosture == RobotAlivePosture.LateNight && voicePhase == RobotVoicePhase.Idle) {
                0.15f
            } else {
                0.24f
            }
            val cx = w * (0.5f + smoothGazeX * 0.03f)
            val cy = h * (0.35f - stageShiftFrac * 0.14f + dutyShiftFrac * 0.08f + smoothGazeY * 0.02f)
            val radius = (w * (0.68f + breathSin * 0.03f + smoothRms * 0.16f)).coerceAtLeast(1f)
            val peakAlpha = (haloAlphaBase + smoothRms * 0.22f).coerceIn(0f, 0.48f)
            drawIntoCanvas { canvas ->
                scratch.drawAuroraHalo(
                    canvas = canvas.nativeCanvas,
                    cx = cx,
                    cy = cy,
                    radius = radius,
                    argbColor = auraArgb,
                    peakAlpha = peakAlpha,
                )
            }
        }

        // Layer 2 + 3: Container-Consistent Multi-Form Stage
        // - Tall 9:16 Phone Screen: Consistently stays the Full-Body Knit Hoodie Robot across ALL moods
        //   (standby, listening, thinking, speaking, chat compact) — never swaps outfits mid-chat!
        // - True Square Screen (aspect >= 0.78, e.g. cover screen / square split): Consistently stays
        //   the Waist-Up Square Desk Companion (headset mic + fish mug + keyboard).
        Box(
            modifier = Modifier
                .fillMaxSize()
                .graphicsLayer {
                    val breathSin = sin(breathPhaseState.value.toDouble()).toFloat()
                    val swaySin = sin(glancePhaseState.value.toDouble()).toFloat()
                    val smoothRms = smoothRmsState.value
                    val stageShiftFrac = stageShiftState.value
                    val dutyShiftFrac = dutyShiftState.value
                    val smoothGazeX = smoothGazeXState.value
                    val smoothGazeY = smoothGazeYState.value
                    val floatY = breathSin * 4.8f * calmFactor * density
                    val breathScale = 1f + breathSin * 0.009f * calmFactor + smoothRms * 0.014f
                    val headSwayDeg = swaySin * 0.65f * calmFactor
                    val s = breathScale * touchScale.value * (1f - stageShiftFrac * 0.22f - dutyShiftFrac * 0.06f)
                    scaleX = s
                    scaleY = s
                    translationY = floatY - stageShiftFrac * size.height * 0.15f + dutyShiftFrac * size.height * 0.095f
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
                val isSquareContainer = boxH > 1f && (boxW / boxH) >= 0.78f
                val stageForm = if (isSquareContainer) {
                    PhoneStageForm.SquareDesk
                } else {
                    PhoneStageForm.HoodieStandby
                }

                Crossfade(
                    targetState = stageForm,
                    animationSpec = tween(durationMillis = 320),
                    label = "robotPhoneFormCrossfade",
                    modifier = Modifier.fillMaxSize(),
                ) { form ->
                    val (drawW, drawH) = when (form) {
                        PhoneStageForm.HoodieStandby -> {
                            val h = minOf(boxH * 0.60f, boxW * 0.88f / 0.80f).coerceAtLeast(1f)
                            (h * 0.80f) to h
                        }
                        PhoneStageForm.SquareDesk -> {
                            val s = minOf(boxW * 0.86f, boxH * 0.84f).coerceAtLeast(1f)
                            s to s
                        }
                    }
                    val offX = (boxW - drawW) * 0.5f
                    val offY = (boxH - drawH) * (if (isSquareContainer) 0.50f else 0.38f)
                    val drawWDp = with(androidx.compose.ui.platform.LocalDensity.current) { drawW.toDp() }
                    val drawHDp = with(androidx.compose.ui.platform.LocalDensity.current) { drawH.toDp() }
                    val offXDp = with(androidx.compose.ui.platform.LocalDensity.current) { offX.toDp() }
                    val offYDp = with(androidx.compose.ui.platform.LocalDensity.current) { offY.toDp() }

                    val drawableRes = when (form) {
                        PhoneStageForm.HoodieStandby ->
                            if (isGirl) R.drawable.astmora_girl_living_robot else R.drawable.astmora_living_robot
                        PhoneStageForm.SquareDesk ->
                            if (isGirl) R.drawable.astmora_girl_hub_robot else R.drawable.astmora_hub_robot
                    }

                    Image(
                        painter = painterResource(drawableRes),
                        contentDescription = "Astmora 智能中枢机器人",
                        contentScale = ContentScale.Fit,
                        modifier = Modifier
                            .offset(x = offXDp, y = offYDp)
                            .size(width = drawWDp, height = drawHDp),
                    )

                    // 60fps/120fps Interactive Volumetric OLED Visor — pixel-locked to each form's blank obsidian face screen
                    Canvas(modifier = Modifier.fillMaxSize()) {
                        if (boxW <= 1f || boxH <= 1f) return@Canvas

                        val (vCxF, vCyF, vWF, vHF) = when (form) {
                            PhoneStageForm.HoodieStandby ->
                                if (isGirl) floatArrayOf(0.5078f, 0.2700f, 0.3854f, 0.1875f)
                                else floatArrayOf(0.5065f, 0.2680f, 0.3776f, 0.1833f)
                            PhoneStageForm.SquareDesk ->
                                if (isGirl) floatArrayOf(0.4401f, 0.3300f, 0.3906f, 0.2500f)
                                else floatArrayOf(0.4453f, 0.3250f, 0.3802f, 0.2405f)
                        }
                        val visorCx = offX + drawW * vCxF
                        val visorCy = offY + drawH * vCyF
                        val visorW = drawW * vWF
                        val visorH = drawH * vHF

                        val breathPhase = breathPhaseState.value
                        val glancePhase = glancePhaseState.value
                        val fastWavePhase = fastWavePhaseState.value
                        val smoothGazeX = smoothGazeXState.value
                        val smoothGazeY = smoothGazeYState.value
                        val smoothRms = smoothRmsState.value

                        val blinkAmount = computeBlinkFactor(breathPhase)
                        val pointerStrength = maxOf(abs(smoothGazeX), abs(smoothGazeY)).coerceIn(0f, 1f)
                        val idleGlanceX = computeGentleGlance(glancePhase) * visorW * 0.065f
                        val idleGlanceY = sin((glancePhase * 0.5f).toDouble()).toFloat() * visorH * 0.024f
                        val pointerGlanceX = smoothGazeX * visorW * 0.105f
                        val pointerGlanceY = smoothGazeY * visorH * 0.075f
                        val combinedGlanceX = idleGlanceX * (1f - pointerStrength) + pointerGlanceX
                        val combinedGlanceY = idleGlanceY * (1f - pointerStrength) + pointerGlanceY

                        val isHappy = System.currentTimeMillis() < happyUntilMsRef[0]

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
                                isGirl = isGirl,
                                progressPercent = progressPercent,
                                batteryPercent = batteryPercent,
                                isCharging = isCharging,
                            )
                        }
                    }
                }
            }
        }

        // Layer 4: Subtle OLED Top & Bottom Edge Scrims so corner controls & subtitles read cleanly
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(edgeScrimBrush),
        )
    }
}

private enum class PhoneStageForm {
    HoodieStandby,
    SquareDesk,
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

/**
 * Zero-BlurMaskFilter, zero-allocation GPU-accelerated Visor Paint scratch buffer.
 * Replaces offscreen Skia Gaussian blur RenderTargets (which caused 133MB scratch surface churn)
 * with cached unit-radius Gaussian-falloff RadialGradients & diagonal glass sheen shaders.
 */
private class VisorPaintScratch(@Suppress("UNUSED_PARAMETER") density: Float) {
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
    }
    private val glowPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
    }
    private val auroraPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
    }
    val glassSheen = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
    }
    val rect = RectF()
    val path = Path()

    // Cached vertical LinearGradient for OLED phosphor capsule eyes
    private var lastGradKey: Long = 0L
    private var cachedShader: LinearGradient? = null

    // Tiny 4-slot ring cache for unit-radius soft Gaussian RadialGradients keyed by pure RGB
    private val glowRgbKeys = IntArray(4) { -1 }
    private val glowShaders = arrayOfNulls<RadialGradient>(4)
    private var glowNextSlot = 0

    // Cached unit-radius Aurora background RadialGradient keyed by pure RGB
    private var lastAuroraRgb: Int = -1
    private var cachedAuroraShader: RadialGradient? = null

    // Cached diagonal glass specular sheen shader
    private var lastSheenKey: Long = 0L
    private var cachedSheenShader: LinearGradient? = null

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

    private fun softGlowShader(rgb: Int): RadialGradient {
        for (i in 0 until 4) {
            if (glowRgbKeys[i] == rgb) {
                glowShaders[i]?.let { return it }
            }
        }
        val r = AndroidColor.red(rgb)
        val g = AndroidColor.green(rgb)
        val b = AndroidColor.blue(rgb)
        val created = RadialGradient(
            0f,
            0f,
            1f,
            intArrayOf(
                AndroidColor.argb(255, r, g, b),
                AndroidColor.argb(122, r, g, b),
                AndroidColor.argb(34, r, g, b),
                AndroidColor.argb(0, r, g, b),
            ),
            floatArrayOf(0f, 0.34f, 0.68f, 1f),
            Shader.TileMode.CLAMP,
        )
        val slot = glowNextSlot
        glowNextSlot = (glowNextSlot + 1) and 3
        glowRgbKeys[slot] = rgb
        glowShaders[slot] = created
        return created
    }

    /** Single-pass GPU elliptical Gaussian bloom — zero BlurMaskFilter, zero offscreen FBOs. */
    fun drawSoftGlow(
        canvas: android.graphics.Canvas,
        cx: Float,
        cy: Float,
        rx: Float,
        ry: Float,
        argbColor: Int,
    ) {
        val a = AndroidColor.alpha(argbColor)
        if (a <= 1 || rx <= 0.5f || ry <= 0.5f) return
        glowPaint.shader = softGlowShader(argbColor and 0x00FFFFFF)
        glowPaint.alpha = a
        canvas.save()
        canvas.translate(cx, cy)
        canvas.scale(rx, ry)
        canvas.drawCircle(0f, 0f, 1f, glowPaint)
        canvas.restore()
    }

    /** Zero-allocation atmospheric aurora halo behind the robot bust. */
    fun drawAuroraHalo(
        canvas: android.graphics.Canvas,
        cx: Float,
        cy: Float,
        radius: Float,
        argbColor: Int,
        peakAlpha: Float,
    ) {
        val a = (peakAlpha * 255f).toInt().coerceIn(0, 255)
        if (a <= 1 || radius <= 1f) return
        val rgb = argbColor and 0x00FFFFFF
        var shader = cachedAuroraShader
        if (shader == null || rgb != lastAuroraRgb) {
            val r = AndroidColor.red(rgb)
            val g = AndroidColor.green(rgb)
            val b = AndroidColor.blue(rgb)
            shader = RadialGradient(
                0f,
                0f,
                1f,
                intArrayOf(
                    AndroidColor.argb(255, r, g, b),
                    AndroidColor.argb(92, r, g, b),
                    AndroidColor.argb(0, r, g, b),
                ),
                floatArrayOf(0f, 0.48f, 1f),
                Shader.TileMode.CLAMP,
            )
            cachedAuroraShader = shader
            lastAuroraRgb = rgb
        }
        auroraPaint.shader = shader
        auroraPaint.alpha = a
        canvas.save()
        canvas.translate(cx, cy)
        canvas.scale(radius, radius)
        canvas.drawCircle(0f, 0f, 1f, auroraPaint)
        canvas.restore()
    }

    fun sheenShader(x0: Float, y0: Float, x1: Float, y1: Float): LinearGradient {
        val key = (x0.toInt().toLong() shl 48) xor
            ((y0.toInt().toLong() and 0xFFFFL) shl 32) xor
            ((x1.toInt().toLong() and 0xFFFFL) shl 16) xor
            (y1.toInt().toLong() and 0xFFFFL)
        val existing = cachedSheenShader
        if (existing != null && key == lastSheenKey) return existing
        val created = LinearGradient(
            x0,
            y0,
            x1,
            y1,
            intArrayOf(
                AndroidColor.argb(24, 255, 255, 255),
                AndroidColor.argb(9, 255, 255, 255),
                AndroidColor.argb(0, 255, 255, 255),
            ),
            floatArrayOf(0f, 0.52f, 1f),
            Shader.TileMode.CLAMP,
        )
        cachedSheenShader = created
        lastSheenKey = key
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
    isGirl: Boolean,
    progressPercent: Int,
    batteryPercent: Int,
    isCharging: Boolean,
) {
    val eyeY = cy + glanceY
    val baseStroke = (visorW * 0.052f).coerceAtLeast(2.4f * density)

    when {
        mood == AstmoraCoreMood.Confirm -> {
            val pulse = 0.88f + 0.12f * sin(wavePhase.toDouble()).toFloat()
            val hBar = visorH * 0.20f * pulse
            s.drawSoftGlow(
                canvas = canvas,
                cx = cx,
                cy = cy - hBar * 0.35f,
                rx = baseStroke * 2.6f,
                ry = (hBar + visorH * 0.08f) * 1.15f,
                argbColor = AndroidColor.argb(128, 245, 158, 11),
            )
            s.rect.set(cx - baseStroke * 0.7f, cy - hBar, cx + baseStroke * 0.7f, cy + visorH * 0.03f)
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
            for (dir in intArrayOf(-1, 1)) {
                val x = cx + dir * bx
                s.drawSoftGlow(canvas, x, cy, bw * 2.4f, bh * 1.45f, AndroidColor.argb(135, 244, 63, 94))
                s.rect.set(x - bw, cy - bh, x + bw, cy + bh)
                s.fill.color = AndroidColor.rgb(251, 113, 133)
                canvas.drawRoundRect(s.rect, bw, bw, s.fill)
            }
        }

        voicePhase == RobotVoicePhase.Listening -> {
            canvas.save()
            canvas.translate(cx + glanceX * 0.4f, cy + glanceY * 0.4f)
            drawVoiceWaveBars(
                canvas = canvas,
                s = s,
                cx = 0f,
                cy = 0f,
                spanW = visorW * 0.56f,
                maxHalfH = visorH * 0.28f,
                barCount = 5,
                rms = rms.coerceAtLeast(0.18f),
                wavePhase = wavePhase,
                primaryColor = AndroidColor.rgb(56, 189, 248),
                secondaryColor = AndroidColor.rgb(186, 230, 253),
                barWidth = (visorW * 0.055f).coerceAtLeast(2.6f * density),
            )
            canvas.restore()
        }

        voicePhase == RobotVoicePhase.Speaking -> {
            canvas.save()
            canvas.translate(cx + glanceX * 0.35f, cy + glanceY * 0.35f)
            drawVoiceWaveBars(
                canvas = canvas,
                s = s,
                cx = 0f,
                cy = 0f,
                spanW = visorW * 0.62f,
                maxHalfH = visorH * 0.29f,
                barCount = 7,
                rms = rms.coerceAtLeast(0.24f),
                wavePhase = wavePhase * 1.35f,
                primaryColor = AndroidColor.rgb(45, 212, 191),
                secondaryColor = AndroidColor.rgb(207, 250, 254),
                barWidth = (visorW * 0.044f).coerceAtLeast(2.2f * density),
            )
            canvas.restore()
        }

        voicePhase == RobotVoicePhase.Thinking || mood == AstmoraCoreMood.Thinking -> {
            // Expressive pondering twin eyes (gently glancing upward & side-to-side) + 3 pulsing thinking dots
            val ponderX = sin((wavePhase * 0.7f).toDouble()).toFloat() * visorW * 0.085f
            val ponderY = -visorH * 0.095f
            drawVolumetricOledEyes(
                canvas = canvas,
                s = s,
                cx = cx + ponderX,
                eyeY = cy + ponderY,
                visorW = visorW,
                visorH = visorH * 0.88f,
                density = density,
                style = VolumetricEyeStyle.Curious,
                blinkAmount = blinkAmount * 0.45f,
                rmsBoost = 0f,
                topColor = AndroidColor.rgb(224, 231, 255),
                botColor = AndroidColor.rgb(129, 140, 248),
                bloomColor = AndroidColor.argb(175, 99, 102, 241),
            )

            if (progressPercent in 1..99) {
                s.text.textSize = (visorW * 0.11f).coerceAtLeast(10f * density)
                s.text.color = AndroidColor.argb(230, 199, 210, 254)
                canvas.drawText("${progressPercent}%", cx, cy + visorH * 0.34f, s.text)
            } else {
                val dotY = cy + visorH * 0.29f
                val dotGap = visorW * 0.095f
                val dotR = (visorW * 0.028f).coerceAtLeast(2.2f * density)
                for (i in 0..2) {
                    val dx = (i - 1) * dotGap
                    val pulse = 0.35f + 0.65f * ((sin((wavePhase * 1.8f - i * 0.9f).toDouble()).toFloat() + 1f) * 0.5f)
                    val a = (255 * pulse).toInt().coerceIn(50, 255)
                    s.drawSoftGlow(
                        canvas = canvas,
                        cx = cx + dx,
                        cy = dotY,
                        rx = dotR * 2.8f,
                        ry = dotR * 2.8f,
                        argbColor = AndroidColor.argb((a * 0.72f).toInt(), 129, 140, 248),
                    )
                    s.fill.color = AndroidColor.argb(a, 224, 242, 254)
                    canvas.drawCircle(cx + dx, dotY, dotR, s.fill)
                }
            }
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
                topColor = if (isGirl) AndroidColor.rgb(255, 241, 244) else AndroidColor.rgb(224, 247, 255),
                botColor = if (isGirl) AndroidColor.rgb(251, 113, 133) else AndroidColor.rgb(56, 189, 248),
                bloomColor = if (isGirl) AndroidColor.argb(180, 251, 113, 133) else AndroidColor.argb(175, 56, 189, 248),
            )
            val pingAlpha = (100 + 115 * (0.5f + 0.5f * sin(wavePhase.toDouble()).toFloat())).toInt()
            val pingGlow = if (isGirl) AndroidColor.argb(pingAlpha, 251, 113, 133) else AndroidColor.argb(pingAlpha, 56, 189, 248)
            s.drawSoftGlow(canvas, cx, cy + visorH * 0.31f, baseStroke * 1.25f, baseStroke * 1.25f, pingGlow)
            s.fill.color = if (isGirl) AndroidColor.argb(pingAlpha, 254, 205, 211) else AndroidColor.argb(pingAlpha, 186, 230, 253)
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
                topColor = when {
                    isGirl -> AndroidColor.rgb(255, 241, 244)
                    isDrive -> AndroidColor.rgb(209, 250, 229)
                    else -> AndroidColor.rgb(224, 247, 255)
                },
                botColor = when {
                    isGirl -> AndroidColor.rgb(251, 113, 133)
                    isDrive -> AndroidColor.rgb(16, 185, 129)
                    else -> AndroidColor.rgb(56, 189, 248)
                },
                bloomColor = when {
                    isGirl -> AndroidColor.argb(175, 251, 113, 133)
                    isDrive -> AndroidColor.argb(170, 16, 185, 129)
                    else -> AndroidColor.argb(170, 56, 189, 248)
                },
            )
        }
    }

    // Subtle diagonal curved obsidian glass specular sheen OVER the HUD (cached LinearGradient, zero blur FBO)
    val sx0 = cx - visorW * 0.45f
    val sy0 = cy - visorH * 0.44f
    val sx1 = cx + visorW * 0.04f
    val sy1 = cy + visorH * 0.14f
    s.path.reset()
    s.path.moveTo(sx0, sy0)
    s.path.lineTo(sx1, sy0)
    s.path.lineTo(cx - visorW * 0.18f, sy1)
    s.path.lineTo(sx0, cy + visorH * 0.04f)
    s.path.close()
    s.glassSheen.shader = s.sheenShader(sx0, sy0, sx1, sy1)
    canvas.drawPath(s.path, s.glassSheen)
}

/**
 * Unified Front-Facing Volumetric OLED Capsule Eye Engine:
 * Renders lush glowing cyan-white capsule eyes, joyous `^ ^` smile arcs, and calm sleeping bars
 * cleanly centered inside the curved obsidian face screen.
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
    val eyeGap = visorW * 0.215f
    val baseW = (visorW * 0.142f).coerceAtLeast(4.5f * density)
    val baseH = (visorH * 0.44f).coerceAtLeast(baseW * 1.55f)

    canvas.save()
    canvas.translate(cx, eyeY)

    if (style == VolumetricEyeStyle.Sleepy) {
        // Twin calm closed-eyelid breathing bars
        val hw = visorW * 0.105f
        val hh = (baseW * 0.24f).coerceAtLeast(1.8f * density)
        val sleepyGlow = AndroidColor.argb(128, AndroidColor.red(bloomColor), AndroidColor.green(bloomColor), AndroidColor.blue(bloomColor))
        s.fill.color = topColor
        for (dir in intArrayOf(-1, 1)) {
            val ex = dir * eyeGap
            s.drawSoftGlow(canvas, ex, 0f, hw * 1.9f, hh * 4.2f, sleepyGlow)
            s.rect.set(ex - hw, -hh, ex + hw, hh)
            canvas.drawRoundRect(s.rect, hh, hh, s.fill)
        }
        canvas.restore()
        return
    }

    if (style == VolumetricEyeStyle.Happy) {
        // Joyous curved `^ ^` smiling OLED eyes
        val r = (visorW * 0.115f).coerceAtLeast(5.5f * density)
        val strokeW = (baseW * 0.44f).coerceAtLeast(2.6f * density)
        for (dir in intArrayOf(-1, 1)) {
            val ex = dir * eyeGap
            s.path.reset()
            s.path.moveTo(ex - r, r * 0.26f)
            s.path.quadTo(ex, -r * 0.95f, ex + r, r * 0.26f)
            s.stroke.color = AndroidColor.argb(135, AndroidColor.red(botColor), AndroidColor.green(botColor), AndroidColor.blue(botColor))
            s.stroke.strokeWidth = strokeW * 2.1f
            canvas.drawPath(s.path, s.stroke)
            s.stroke.color = AndroidColor.rgb(245, 253, 255)
            s.stroke.strokeWidth = strokeW
            canvas.drawPath(s.path, s.stroke)
        }
        canvas.restore()
        return
    }

    val heightScale = when (style) {
        VolumetricEyeStyle.Speaking -> 1.12f
        VolumetricEyeStyle.Charging -> 1.04f
        VolumetricEyeStyle.Listening -> 1.08f + rmsBoost * 0.14f
        else -> 1.0f
    }
    val openFactor = (1f - blinkClosure * 0.88f).coerceAtLeast(0.10f)
    val bloomVis = (1f - blinkClosure * 0.72f).coerceAtLeast(0.24f)

    val wideAlpha = (AndroidColor.alpha(bloomColor) * 0.78f * bloomVis).toInt().coerceIn(0, 255)
    val tightAlpha = (AndroidColor.alpha(bloomColor) * 0.88f * bloomVis).toInt().coerceIn(0, 255)
    val wideGlowColor = AndroidColor.argb(wideAlpha, AndroidColor.red(bloomColor), AndroidColor.green(bloomColor), AndroidColor.blue(bloomColor))
    val tightGlowColor = AndroidColor.argb(tightAlpha, AndroidColor.red(botColor), AndroidColor.green(botColor), AndroidColor.blue(botColor))
    s.eyeGradient.shader = s.eyeShader(-baseH * 0.5f, baseH * 0.5f, topColor, botColor)

    for (dir in intArrayOf(-1, 1)) {
        val ex = dir * eyeGap
        val h = (baseH * heightScale * openFactor).coerceAtLeast(baseW * 0.36f)
        val hw = baseW * 0.5f
        val hh = h * 0.5f

        s.drawSoftGlow(canvas, ex, 0f, hw * 3.15f, hh * 2.15f, wideGlowColor)
        s.drawSoftGlow(canvas, ex, 0f, hw * 1.85f, hh * 1.42f, tightGlowColor)

        s.rect.set(ex - hw, -hh, ex + hw, hh)
        canvas.drawRoundRect(s.rect, hw, hw, s.eyeGradient)

        s.fill.color = AndroidColor.rgb(245, 253, 255)
        s.rect.set(ex - hw * 0.78f, -hh * 0.84f, ex + hw * 0.78f, hh * 0.84f)
        canvas.drawRoundRect(s.rect, hw * 0.78f, hw * 0.78f, s.fill)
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

        val glowCol = AndroidColor.argb(108, AndroidColor.red(col), AndroidColor.green(col), AndroidColor.blue(col))
        s.drawSoftGlow(canvas, bx, cy, barWidth * 1.9f, halfH * 1.48f, glowCol)

        s.fill.color = col
        s.rect.set(bx - barWidth * 0.5f, cy - halfH, bx + barWidth * 0.5f, cy + halfH)
        canvas.drawRoundRect(s.rect, barWidth * 0.5f, barWidth * 0.5f, s.fill)
    }
}
