package ai.astmora.workbench

import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.view.HapticFeedbackConstants
import android.view.View
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.LocalIndication
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.util.Locale

internal class WorkbenchHaptics(private val view: View?) {
    fun tick() {
        runCatching { view?.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK) }
    }

    fun tap() {
        runCatching { view?.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP) }
    }

    fun longPress() {
        runCatching { view?.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS) }
    }

    fun confirm() {
        runCatching {
            if (Build.VERSION.SDK_INT >= 30) {
                view?.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
            } else {
                tick()
            }
        }
    }

    fun reject() {
        runCatching {
            if (Build.VERSION.SDK_INT >= 30) {
                view?.performHapticFeedback(HapticFeedbackConstants.REJECT)
            } else {
                longPress()
            }
        }
    }
}

@Composable
internal fun rememberWorkbenchHaptics(): WorkbenchHaptics {
    val view = LocalView.current
    return remember(view) { WorkbenchHaptics(view) }
}

@Composable
internal fun WorkbenchSwitch(
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    enabled: Boolean = true,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val light = colors.background.luminance() > 0.5f
    val activeTrack = if (light) colors.brand else colors.brandBright
    val trackColor by animateColorAsState(
        targetValue = when {
            checked && enabled -> activeTrack
            checked -> activeTrack.copy(alpha = 0.45f)
            enabled -> colors.muted
            else -> colors.muted.copy(alpha = 0.55f)
        },
        animationSpec = tween(durationMillis = 160),
        label = "workbench-switch-track",
    )
    val thumbOffset by animateDpAsState(
        targetValue = if (checked) 21.dp else 3.dp,
        animationSpec = spring(stiffness = Spring.StiffnessMedium),
        label = "workbench-switch-thumb",
    )
    val thumbColor by animateColorAsState(
        targetValue = when {
            checked -> if (light) Color.White else colors.background
            enabled -> colors.foreground.copy(alpha = 0.85f)
            else -> colors.mutedForeground.copy(alpha = 0.5f)
        },
        animationSpec = tween(durationMillis = 160),
        label = "workbench-switch-thumb-color",
    )

    Box(
        contentAlignment = Alignment.CenterStart,
        modifier = modifier
            .size(width = 44.dp, height = 26.dp)
            .clip(CircleShape)
            .background(trackColor)
            .then(
                if (checked) {
                    Modifier
                } else {
                    Modifier.border(1.dp, colors.borderAccent, CircleShape)
                },
            )
            .clickable(
                enabled = enabled,
                role = Role.Switch,
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) {
                haptics.tick()
                onCheckedChange(!checked)
            },
    ) {
        Box(
            modifier = Modifier
                .offset(x = thumbOffset)
                .size(20.dp)
                .clip(CircleShape)
                .background(thumbColor),
        )
    }
}

@Composable
internal fun ShimmerSkeletonRows(
    count: Int = 5,
    chatMode: Boolean = false,
) {
    val colors = LocalWorkbenchColors.current
    val light = colors.background.luminance() > 0.5f
    val pureBlack = colors.background == Color.Black
    val density = LocalDensity.current
    val transition = rememberInfiniteTransition(label = "shimmer-skeleton")
    val progress by transition.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 1250, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "shimmer-shift",
    )
    val base = when {
        pureBlack -> Color(0xFF141414)
        light -> colors.muted.copy(alpha = 0.65f)
        else -> colors.muted.copy(alpha = 0.48f)
    }
    val peak = when {
        pureBlack -> Color(0xFF262626)
        light -> colors.borderAccent.copy(alpha = 0.55f)
        else -> colors.surfaceElevated
    }

    BoxWithConstraints(modifier = Modifier.fillMaxWidth()) {
        val widthPx = with(density) { maxWidth.toPx().coerceAtLeast(320f) }
        val bandPx = (widthPx * 0.42f).coerceAtLeast(200f)
        val shift = -bandPx + (widthPx + bandPx * 2f) * progress
        val brush = Brush.linearGradient(
            colors = listOf(base, peak, base),
            start = Offset(shift - bandPx, 0f),
            end = Offset(shift, bandPx * 0.45f),
        )

        Column(
            verticalArrangement = Arrangement.spacedBy(if (chatMode) 14.dp else 10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = if (chatMode) 0.dp else 12.dp, vertical = 10.dp),
        ) {
            repeat(count) { index ->
                if (chatMode) {
                    val mine = index % 2 == 0
                    Column(
                        horizontalAlignment = if (mine) Alignment.End else Alignment.Start,
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Box(
                            modifier = Modifier
                                .fillMaxWidth(if (mine) 0.52f else 0.82f)
                                .height(if (mine) 38.dp else 56.dp)
                                .clip(RoundedCornerShape(12.dp))
                                .background(brush),
                        )
                        if (!mine) {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth(0.58f)
                                    .height(16.dp)
                                    .clip(RoundedCornerShape(6.dp))
                                    .background(brush),
                            )
                        }
                    }
                } else {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 4.dp, vertical = 4.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(38.dp)
                                .clip(RoundedCornerShape(percent = 25))
                                .background(brush),
                        )
                        Column(
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.weight(1f),
                        ) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Box(
                                    modifier = Modifier
                                        .width(if (index % 2 == 0) 96.dp else 124.dp)
                                        .height(14.dp)
                                        .clip(RoundedCornerShape(4.dp))
                                        .background(brush),
                                )
                                Spacer(modifier = Modifier.weight(1f))
                                Box(
                                    modifier = Modifier
                                        .width(34.dp)
                                        .height(10.dp)
                                        .clip(RoundedCornerShape(4.dp))
                                        .background(brush),
                                )
                            }
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth(if (index % 2 == 0) 0.78f else 0.62f)
                                    .height(12.dp)
                                    .clip(RoundedCornerShape(4.dp))
                                    .background(brush),
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
internal fun LiveShimmerLabel(
    text: String,
    color: Color,
    shimmerColor: Color,
    modifier: Modifier = Modifier,
    fontSize: TextUnit = 13.sp,
    fontWeight: FontWeight = FontWeight.Medium,
) {
    val transition = rememberInfiniteTransition(label = "live-shimmer-text")
    val shift by transition.animateFloat(
        initialValue = -160f,
        targetValue = 760f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 1450, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "live-shimmer-shift",
    )
    val brush = Brush.linearGradient(
        colors = listOf(color, shimmerColor, color),
        start = Offset(shift - 140f, 0f),
        end = Offset(shift, 0f),
    )
    Text(
        text = text,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        style = TextStyle(
            brush = brush,
            fontSize = fontSize,
            fontWeight = fontWeight,
        ),
        modifier = modifier,
    )
}

internal class VoiceDictationState(
    val listening: Boolean,
    val transcribing: Boolean = false,
    val rmsLevel: Float,
    val start: () -> Unit,
    val stop: () -> Unit,
    val cancel: () -> Unit = stop,
)

@Composable
internal fun rememberVoiceDictation(
    context: Context,
    onResultText: (String) -> Unit,
    onNotice: (String) -> Unit,
): VoiceDictationState {
    var active by remember { mutableStateOf(false) }
    var transcribing by remember { mutableStateOf(false) }
    var rmsLevel by remember { mutableFloatStateOf(0f) }
    var preferSystemSpeech by remember { mutableStateOf(false) }
    val engineRef = remember { arrayOfNulls<SpeechRecognizer>(1) }
    val streamRef = remember { arrayOfNulls<StreamingVoiceSession>(1) }
    val latestResult by rememberUpdatedState(onResultText)
    val latestNotice by rememberUpdatedState(onNotice)

    fun shutdown() {
        active = false
        transcribing = false
        rmsLevel = 0f
        runCatching { streamRef[0]?.cancel() }
        streamRef[0] = null
        runCatching { engineRef[0]?.destroy() }
        engineRef[0] = null
    }

    fun launchSystemSpeech() {
        if (!SpeechRecognizer.isRecognitionAvailable(context)) {
            latestNotice("系统未安装语音识别服务")
            return
        }
        shutdown()
        runCatching {
            val sr = SpeechRecognizer.createSpeechRecognizer(context)
            engineRef[0] = sr
            sr.setRecognitionListener(
                object : RecognitionListener {
                    override fun onReadyForSpeech(params: Bundle?) {
                        active = true
                        rmsLevel = 0.12f
                        latestNotice("")
                    }

                    override fun onBeginningOfSpeech() = Unit
                    override fun onRmsChanged(rmsdB: Float) {
                        val normalized = ((rmsdB + 2f) / 12f).coerceIn(0f, 1f)
                        rmsLevel = rmsLevel * 0.45f + normalized * 0.55f
                    }
                    override fun onBufferReceived(buffer: ByteArray?) = Unit
                    override fun onEndOfSpeech() {
                        rmsLevel = 0f
                    }
                    override fun onEvent(eventType: Int, params: Bundle?) = Unit

                    override fun onPartialResults(partialResults: Bundle?) {
                        val spoken = partialResults
                            ?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)
                            ?.firstOrNull()
                            ?.trim()
                            .orEmpty()
                        if (spoken.isNotBlank()) latestResult(spoken)
                    }

                    override fun onResults(results: Bundle?) {
                        val spoken = results
                            ?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)
                            ?.firstOrNull()
                            ?.trim()
                            .orEmpty()
                        if (spoken.isNotBlank()) latestResult(spoken)
                        active = false
                        rmsLevel = 0f
                    }

                    override fun onError(error: Int) {
                        val quietError = error == SpeechRecognizer.ERROR_NO_MATCH ||
                            error == SpeechRecognizer.ERROR_SPEECH_TIMEOUT ||
                            error == SpeechRecognizer.ERROR_CLIENT
                        active = false
                        rmsLevel = 0f
                        if (!quietError) {
                            latestNotice("语音识别未完成")
                        }
                    }
                },
            )
            val req = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
                putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                putExtra(RecognizerIntent.EXTRA_LANGUAGE, Locale.getDefault().toLanguageTag())
                putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
            }
            active = true
            sr.startListening(req)
        }.onFailure {
            shutdown()
            latestNotice("语音识别启动失败")
        }
    }

    fun launchServerStreaming() {
        if (transcribing) return
        shutdown()
        latestNotice("")
        active = true
        rmsLevel = 0.14f
        streamRef[0] = StreamingVoiceSession.start(
            context = context,
            listener = object : StreamingVoiceListener {
                override fun onReady() {
                    active = true
                    rmsLevel = 0.14f
                    latestNotice("")
                }

                override fun onRms(level: Float) {
                    rmsLevel = level
                }

                override fun onPartial(text: String) {
                    if (text.isNotBlank()) {
                        latestResult(text)
                    }
                }

                override fun onFinalizing() {
                    active = false
                    rmsLevel = 0f
                    transcribing = true
                }

                override fun onFinal(text: String) {
                    streamRef[0] = null
                    active = false
                    transcribing = false
                    rmsLevel = 0f
                    if (text.isNotBlank()) {
                        latestResult(text)
                    } else {
                        latestNotice("未识别到语音内容")
                    }
                }

                override fun onUnavailable(reason: String) {
                    streamRef[0] = null
                    active = false
                    transcribing = false
                    rmsLevel = 0f
                    if (SpeechRecognizer.isRecognitionAvailable(context)) {
                        preferSystemSpeech = true
                        latestNotice("服务端未启用 ASR，已切回系统语音识别")
                        launchSystemSpeech()
                    } else {
                        latestNotice(reason.ifBlank { "服务端尚未启用语音识别 (ASR)" })
                    }
                }

                override fun onError(message: String) {
                    streamRef[0] = null
                    active = false
                    transcribing = false
                    rmsLevel = 0f
                    latestNotice(message.ifBlank { "语音转写失败" })
                }
            },
        )
    }

    fun launchSession() {
        if (transcribing) return
        if (preferSystemSpeech) {
            launchSystemSpeech()
        } else {
            launchServerStreaming()
        }
    }

    DisposableEffect(Unit) {
        onDispose { shutdown() }
    }

    return VoiceDictationState(
        listening = active,
        transcribing = transcribing,
        rmsLevel = rmsLevel,
        start = ::launchSession,
        stop = {
            val stream = streamRef[0]
            if (stream != null) {
                stream.finish()
            } else {
                active = false
                rmsLevel = 0f
                runCatching { engineRef[0]?.stopListening() }
            }
        },
        cancel = ::shutdown,
    )
}

@Composable
internal fun Modifier.pressScale(
    enabled: Boolean = true,
    pressedScale: Float = 0.968f,
    interactionSource: MutableInteractionSource,
): Modifier {
    val pressed by interactionSource.collectIsPressedAsState()
    val scale by animateFloatAsState(
        targetValue = if (pressed && enabled) pressedScale else 1f,
        animationSpec = spring(
            dampingRatio = Spring.DampingRatioMediumBouncy,
            stiffness = Spring.StiffnessMedium,
        ),
        label = "press-scale",
    )
    return graphicsLayer {
        scaleX = scale
        scaleY = scale
    }
}

@Composable
internal fun Modifier.bouncyClickable(
    enabled: Boolean = true,
    pressedScale: Float = 0.97f,
    role: Role? = null,
    onClick: () -> Unit,
): Modifier {
    val source = remember { MutableInteractionSource() }
    return pressScale(
        enabled = enabled,
        pressedScale = pressedScale,
        interactionSource = source,
    ).clickable(
        interactionSource = source,
        indication = LocalIndication.current,
        enabled = enabled,
        role = role,
        onClick = onClick,
    )
}

@Composable
internal fun PulsingStatusDot(
    status: String,
    borderSurface: Color,
    size: Dp = 11.dp,
    showIdle: Boolean = false,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    if (status == "running") {
        // 静态双层翠绿呼吸环：杜绝后台常驻运行智能体触发主列表 120Hz 无限重绘与掉帧
        val haloSize = size * 1.65f
        Box(
            contentAlignment = Alignment.Center,
            modifier = modifier.size(size),
        ) {
            Box(
                modifier = Modifier
                    .requiredSize(haloSize)
                    .clip(CircleShape)
                    .background(colors.statusRunning.copy(alpha = 0.24f)),
            )
            Box(
                modifier = Modifier
                    .size(size)
                    .clip(CircleShape)
                    .background(colors.statusRunning)
                    .border(2.dp, borderSurface, CircleShape),
            )
        }
    } else if (status == "failed" || showIdle) {
        val dotColor = if (status == "failed") colors.destructive else colors.statusOnline
        Box(
            modifier = modifier
                .size(size)
                .clip(CircleShape)
                .background(dotColor)
                .border(2.dp, borderSurface, CircleShape),
        )
    }
}

@Composable
internal fun AnimatedFilterChip(
    label: String,
    count: Int? = null,
    selected: Boolean,
    highlightDot: Color? = null,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val containerColor by animateColorAsState(
        targetValue = if (selected) colors.brand else colors.card,
        animationSpec = tween(durationMillis = 170),
        label = "filter-chip-bg",
    )
    val borderColor by animateColorAsState(
        targetValue = if (selected) colors.brand else colors.border,
        animationSpec = tween(durationMillis = 170),
        label = "filter-chip-border",
    )
    val textColor by animateColorAsState(
        targetValue = if (selected) colors.onBrand else colors.mutedForeground,
        animationSpec = tween(durationMillis = 170),
        label = "filter-chip-text",
    )
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(5.dp),
        modifier = Modifier
            .height(30.dp)
            .clip(RoundedCornerShape(999.dp))
            .background(containerColor)
            .border(1.dp, borderColor, RoundedCornerShape(999.dp))
            .bouncyClickable(pressedScale = 0.94f) {
                haptics.tick()
                onClick()
            }
            .padding(horizontal = 12.dp),
    ) {
        if (highlightDot != null) {
            Box(
                modifier = Modifier
                    .size(6.dp)
                    .clip(CircleShape)
                    .background(if (selected) colors.onBrand else highlightDot),
            )
        }
        Text(
            text = label,
            color = textColor,
            fontSize = 12.5.sp,
            fontWeight = if (selected) FontWeight.Medium else FontWeight.Normal,
            maxLines = 1,
        )
        if (count != null) {
            Text(
                text = count.toString(),
                color = textColor.copy(alpha = if (selected) 0.78f else 0.7f),
                fontSize = 11.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
            )
        }
    }
}
