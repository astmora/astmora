package ai.astmora.workbench

import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.keyframes
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sign
import kotlin.math.sin

internal enum class AvatarActivity {
    Idle,
    Thinking,
    Working,
    Composing,
}

/** Maps runtime state, tool name, or live action text to an avatar motion state. */
internal fun inferAvatarActivity(
    running: Boolean = true,
    composing: Boolean = false,
    latestToolName: String = "",
    actionText: String = "",
    thinking: Boolean = false,
): AvatarActivity {
    if (!running) return AvatarActivity.Idle
    if (composing) return AvatarActivity.Composing
    if (latestToolName.isNotBlank()) return AvatarActivity.Working
    val action = actionText.trim()
    if (action.isNotBlank()) {
        if (action.contains("回复")) return AvatarActivity.Composing
        if (action.contains("思考")) return AvatarActivity.Thinking
        return AvatarActivity.Working
    }
    if (thinking) return AvatarActivity.Thinking
    return AvatarActivity.Working
}

internal val AVATAR_HUB_COLOR = Color(0xFF00C972)
internal val AVATAR_DARK_EYE_INK = Color(0xFF121316)

/** Pure matte vector identity palette matching Web `clients/app/src/face.tsx`. */
internal val AVATAR_PALETTE: List<Color> = listOf(
    Color(0xFFA97EFE), // Executive Violet
    Color(0xFF2A92FE), // Cobalt Blue
    Color(0xFFFF781C), // Forge Orange
    Color(0xFF1CC3B0), // Cyber Cyan
    Color(0xFFFF5EB1), // Neon Pink
    Color(0xFFFFAF38), // Amber Gold
    Color(0xFF00C972), // Emerald
    Color(0xFFFF4D5E), // Coral Red
    Color(0xFF6366F1), // Indigo
    Color(0xFF38BDF8), // Sky
)

private val ORGANIC_SHAPE_INDICES = setOf(2, 3, 5, 6)
private val SHAPE_EYE_CY = floatArrayOf(-1.5f, -1.5f, -1f, -1.5f, -1.5f, -1.5f, -1.5f, 7f)

private const val EYE_WIDTH = 7.2f
private const val EYE_HEIGHT = 23.5f
private const val EYE_RADIUS = 3.6f
private const val LEFT_EYE_CX = -10.5f
private const val RIGHT_EYE_CX = 10.5f

/** FNV-1a 32-bit hash identical to Web JS `hashSeed`. */
internal fun hashAvatarSeed(input: String): UInt {
    var hash = 2166136261u
    for (ch in input) {
        hash = hash xor ch.code.toUInt()
        hash *= 16777619u
    }
    return hash
}

internal fun isHubAvatar(seed: String, name: String = ""): Boolean =
    seed == "intelligence-hub" || name.trim().contains("中枢")

internal fun resolveAvatarColor(seed: String, name: String = ""): Color {
    if (isHubAvatar(seed, name)) return AVATAR_HUB_COLOR
    val key = seed.ifEmpty { name }.ifEmpty { "agent" }
    val hash = hashAvatarSeed(key)
    return AVATAR_PALETTE[(hash % AVATAR_PALETTE.size.toUInt()).toInt()]
}

internal fun resolveAvatarShapeIndex(seed: String, name: String = ""): Int {
    if (isHubAvatar(seed, name)) return 1
    val key = seed.ifEmpty { name }.ifEmpty { "agent" }
    val hash = hashAvatarSeed(key)
    return ((hash shr 4) % 8u).toInt()
}

internal fun resolveAvatarEyeTilt(seed: String, name: String = ""): Int {
    if (isHubAvatar(seed, name)) return 0
    val shapeIdx = resolveAvatarShapeIndex(seed, name)
    if (shapeIdx !in ORGANIC_SHAPE_INDICES) return 0
    val key = seed.ifEmpty { name }.ifEmpty { "agent" }
    val hash = hashAvatarSeed(key)
    return ((hash shr 8) % 7u).toInt() - 3
}

private fun relativeLuminance(color: Color): Double {
    fun linear(c: Float): Double {
        val d = c.toDouble().coerceIn(0.0, 1.0)
        return if (d <= 0.03928) d / 12.92 else ((d + 0.055) / 1.055).pow(2.4)
    }
    return 0.2126 * linear(color.red) + 0.7152 * linear(color.green) + 0.0722 * linear(color.blue)
}

internal fun avatarContrastRatio(a: Color, b: Color): Double {
    val l1 = relativeLuminance(a)
    val l2 = relativeLuminance(b)
    return (max(l1, l2) + 0.05) / (min(l1, l2) + 0.05)
}

internal fun resolveAvatarEyeInk(bodyColor: Color, surfaceColor: Color): Color =
    if (avatarContrastRatio(bodyColor, Color.White) < 2.4) AVATAR_DARK_EYE_INK else surfaceColor

private data class Vec2(val x: Float, val y: Float)

private fun chaikinSmooth(points: List<Vec2>, passes: Int): List<Vec2> {
    var pts = points
    repeat(passes) {
        val next = ArrayList<Vec2>(pts.size * 2)
        for (i in pts.indices) {
            val a = pts[i]
            val b = pts[(i + 1) % pts.size]
            next.add(Vec2(a.x * 0.75f + b.x * 0.25f, a.y * 0.75f + b.y * 0.25f))
            next.add(Vec2(a.x * 0.25f + b.x * 0.75f, a.y * 0.25f + b.y * 0.75f))
        }
        pts = next
    }
    return pts
}

private fun closedSplinePath(rawPoints: List<Vec2>, chaikinPasses: Int = 0): Path {
    val pts = if (chaikinPasses > 0) chaikinSmooth(rawPoints, chaikinPasses) else rawPoints
    val path = Path()
    if (pts.isEmpty()) return path
    val n = pts.size
    path.moveTo(pts[0].x, pts[0].y)
    for (i in 0 until n) {
        val p0 = pts[(i - 1 + n) % n]
        val p1 = pts[i]
        val p2 = pts[(i + 1) % n]
        val p3 = pts[(i + 2) % n]
        val c1x = p1.x + (p2.x - p0.x) / 6f
        val c1y = p1.y + (p2.y - p0.y) / 6f
        val c2x = p2.x - (p3.x - p1.x) / 6f
        val c2y = p2.y - (p3.y - p1.y) / 6f
        path.cubicTo(c1x, c1y, c2x, c2y, p2.x, p2.y)
    }
    path.close()
    return path
}

private inline fun samplePolar(count: Int, radiusAt: (Double) -> Double): List<Vec2> =
    List(count) { i ->
        val a = (i.toDouble() / count) * PI * 2.0
        val r = radiusAt(a)
        Vec2((cos(a) * r).toFloat(), (sin(a) * r).toFloat())
    }

private fun buildSuperellipsePath(r: Double, exp: Double, count: Int = 48): Path {
    val power = 2.0 / exp
    val pts = List(count) { i ->
        val a = (i.toDouble() / count) * PI * 2.0
        val c = cos(a)
        val s = sin(a)
        Vec2(
            (sign(c) * abs(c).pow(power) * r).toFloat(),
            (sign(s) * abs(s).pow(power) * r).toFloat(),
        )
    }
    return closedSplinePath(pts)
}

private fun buildRoundedHexagonPath(r: Float, cornerRatio: Float = 0.22f): Path {
    val verts = List(6) { i ->
        val a = -PI / 2.0 + (i.toDouble() * PI) / 3.0
        Vec2((cos(a) * r).toFloat(), (sin(a) * r).toFloat())
    }
    val path = Path()
    for (i in 0 until 6) {
        val prev = verts[(i + 5) % 6]
        val curr = verts[i]
        val next = verts[(i + 1) % 6]
        val enterX = curr.x + (prev.x - curr.x) * cornerRatio
        val enterY = curr.y + (prev.y - curr.y) * cornerRatio
        val leaveX = curr.x + (next.x - curr.x) * cornerRatio
        val leaveY = curr.y + (next.y - curr.y) * cornerRatio
        if (i == 0) path.moveTo(enterX, enterY) else path.lineTo(enterX, enterY)
        path.quadraticTo(curr.x, curr.y, leaveX, leaveY)
    }
    path.close()
    return path
}

private fun buildTeardropPath(): Path = Path().apply {
    moveTo(0f, -51f)
    cubicTo(10f, -51f, 20f, -34f, 31f, -14f)
    cubicTo(39f, 0f, 40f, 16f, 36f, 29f)
    cubicTo(30f, 44f, 17f, 52f, 0f, 52f)
    cubicTo(-17f, 52f, -30f, 44f, -36f, 29f)
    cubicTo(-40f, 16f, -39f, 0f, -31f, -14f)
    cubicTo(-20f, -34f, -10f, -51f, 0f, -51f)
    close()
}

private val AVATAR_SILHOUETTE_PATHS: List<Path> by lazy {
    listOf(
        // 0: Pure Circle
        Path().apply { addOval(Rect(-52f, -52f, 52f, 52f)) },
        // 1: Superellipse Squircle (hub flagship)
        buildSuperellipsePath(51.0, 4.3, 48),
        // 2: 5-Lobe Organic Flower
        closedSplinePath(samplePolar(45) { a -> 47.5 + 5.2 * cos(5.0 * a - PI / 2.0) }),
        // 3: 6-Lobe Blossom
        closedSplinePath(samplePolar(48) { a -> 47.5 + 5.2 * cos(6.0 * a) }),
        // 4: Symmetric Rounded Hexagon
        buildRoundedHexagonPath(53f, 0.22f),
        // 5: 4-Lobe Cushion / Clover
        closedSplinePath(samplePolar(48) { a -> 46.0 - 6.8 * cos(4.0 * a) }),
        // 6: Smooth Asymmetric River Pebble
        closedSplinePath(
            samplePolar(36) { a -> 46.5 + 3.2 * cos(2.0 * a - 0.5) + 3.2 * sin(3.0 * a + 0.6) }
                .map { Vec2(it.x * 1.08f, it.y * 0.91f) },
            chaikinPasses = 1,
        ),
        // 7: Symmetric Teardrop
        buildTeardropPath(),
    )
}

@Composable
internal fun AstmoraVectorFace(
    name: String,
    seed: String,
    mine: Boolean = false,
    size: Dp,
    fontSize: TextUnit,
    surfaceColor: Color = LocalWorkbenchColors.current.background,
    haloColor: Color? = null,
    running: Boolean = false,
    activity: AvatarActivity = AvatarActivity.Idle,
) {
    val colors = LocalWorkbenchColors.current
    if (mine) {
        val shape = RoundedCornerShape(percent = 25)
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(size)
                .clip(shape)
                .background(colors.brand),
        ) {
            Text(
                text = "我",
                color = colors.onBrand,
                fontSize = fontSize,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
            )
        }
        return
    }

    val spec = remember(name, seed) {
        val color = resolveAvatarColor(seed, name)
        val shapeIndex = resolveAvatarShapeIndex(seed, name)
        val eyeTilt = resolveAvatarEyeTilt(seed, name)
        val key = seed.ifEmpty { name }.ifEmpty { "agent" }
        val thinkSide = if (((hashAvatarSeed(key) shr 12) and 1u) == 0u) 1f else -1f
        Triple(color, Pair(shapeIndex, eyeTilt), thinkSide)
    }
    val bodyColor = spec.first
    val shapeIndex = spec.second.first
    val eyeTilt = spec.second.second
    val thinkSide = spec.third
    val eyeCy = SHAPE_EYE_CY[shapeIndex]
    val eyeInk = resolveAvatarEyeInk(bodyColor, surfaceColor)

    val effectiveActivity = when {
        !running -> AvatarActivity.Idle
        activity == AvatarActivity.Idle -> AvatarActivity.Working
        else -> activity
    }

    var bodyScale = 1f
    var bodyTranslateY = 0f
    var bodyRotateDeg = 0f
    var gazeX = 0f
    var gazeY = 0f
    var eyeScaleY = 1f

    if (running && effectiveActivity != AvatarActivity.Idle) {
        val transition = rememberInfiniteTransition(label = "avatar-running-$effectiveActivity")
        val breathPhase by transition.animateFloat(
            initialValue = 0f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(
                animation = tween(
                    durationMillis = if (effectiveActivity == AvatarActivity.Composing) 620 else 1450,
                    easing = FastOutSlowInEasing,
                ),
                repeatMode = RepeatMode.Reverse,
            ),
            label = "avatar-breath",
        )
        val blinkScaleY by transition.animateFloat(
            initialValue = 1f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(
                animation = keyframes {
                    durationMillis = 4400
                    1f at 0
                    1f at 3920
                    0.08f at 4050
                    1f at 4200
                    1f at 4400
                },
                repeatMode = RepeatMode.Restart,
            ),
            label = "avatar-blink",
        )
        val gazeCycle by transition.animateFloat(
            initialValue = 0f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(
                animation = tween(
                    durationMillis = when (effectiveActivity) {
                        AvatarActivity.Thinking -> 3000
                        AvatarActivity.Working -> 4600
                        AvatarActivity.Composing -> 1800
                        AvatarActivity.Idle -> 3000
                    },
                    easing = LinearEasing,
                ),
                repeatMode = RepeatMode.Restart,
            ),
            label = "avatar-gaze",
        )
        val gazeWave = sin(gazeCycle * 2.0 * PI).toFloat()
        val gazeCos = cos(gazeCycle * 2.0 * PI).toFloat()

        when (effectiveActivity) {
            AvatarActivity.Thinking -> {
                bodyScale = 1f + 0.022f * breathPhase
                bodyTranslateY = -2.2f * breathPhase
                gazeX = thinkSide * 4.5f + gazeWave * 1.8f
                gazeY = -4.2f + gazeCos * 0.9f
                eyeScaleY = 0.86f * blinkScaleY
            }
            AvatarActivity.Working -> {
                bodyScale = 1f + 0.020f * breathPhase
                bodyTranslateY = -2.0f * breathPhase
                gazeX = when {
                    gazeCycle < 0.55f -> 0f
                    gazeCycle < 0.72f -> 3.8f
                    gazeCycle < 0.88f -> -3.2f
                    else -> 0f
                }
                gazeY = if (gazeCycle in 0.55f..0.88f) -1.5f else 0f
                eyeScaleY = blinkScaleY
            }
            AvatarActivity.Composing -> {
                bodyScale = 1f + 0.018f * breathPhase
                bodyTranslateY = -1.9f * breathPhase
                bodyRotateDeg = -1.3f + 2.6f * breathPhase
                gazeX = gazeWave * 1.8f
                gazeY = 2.6f + 0.5f * breathPhase
                eyeScaleY = 0.80f * blinkScaleY
            }
            AvatarActivity.Idle -> Unit
        }
    }

    Canvas(modifier = Modifier.size(size)) {
        val path = AVATAR_SILHOUETTE_PATHS[shapeIndex]
        val canvasWidth = this.size.width
        val canvasHeight = this.size.height
        val scale = min(canvasWidth, canvasHeight) / 120f
        withTransform({
            translate(canvasWidth / 2f, canvasHeight / 2f)
            scale(scale * bodyScale, scale * bodyScale, Offset.Zero)
            if (bodyTranslateY != 0f) {
                translate(0f, bodyTranslateY)
            }
            if (bodyRotateDeg != 0f) {
                rotate(degrees = bodyRotateDeg, pivot = Offset.Zero)
            }
        }) {
            if (haloColor != null) {
                drawPath(path = path, color = haloColor, style = Stroke(width = 11f))
            }
            drawPath(path = path, color = bodyColor)
            withTransform({
                if (eyeTilt != 0) {
                    rotate(degrees = eyeTilt.toFloat(), pivot = Offset(0f, eyeCy))
                }
                if (gazeX != 0f || gazeY != 0f) {
                    translate(gazeX, gazeY)
                }
            }) {
                val eyeHeight = (EYE_HEIGHT * eyeScaleY).coerceAtLeast(EYE_WIDTH * 0.35f)
                val eyeCorner = min(EYE_RADIUS, eyeHeight / 2f)
                drawRoundRect(
                    color = eyeInk,
                    topLeft = Offset(LEFT_EYE_CX - EYE_WIDTH / 2f, eyeCy - eyeHeight / 2f),
                    size = Size(EYE_WIDTH, eyeHeight),
                    cornerRadius = CornerRadius(eyeCorner, eyeCorner),
                )
                drawRoundRect(
                    color = eyeInk,
                    topLeft = Offset(RIGHT_EYE_CX - EYE_WIDTH / 2f, eyeCy - eyeHeight / 2f),
                    size = Size(EYE_WIDTH, eyeHeight),
                    cornerRadius = CornerRadius(eyeCorner, eyeCorner),
                )
            }
        }
    }
}

@Composable
internal fun GroupAvatar(
    members: List<Pair<String, String>> = emptyList(),
    fallbackName: String = "群聊",
    fallbackSeed: String = "group",
    size: Dp = 40.dp,
) {
    val colors = LocalWorkbenchColors.current
    if (members.isEmpty()) {
        val accent = resolveAvatarColor(fallbackSeed.ifBlank { fallbackName }, fallbackName)
        val shape = RoundedCornerShape(percent = 28)
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(size)
                .clip(shape)
                .background(colors.muted)
                .background(accent.copy(alpha = 0.14f))
                .border(1.dp, colors.border, shape),
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_lucide_users),
                contentDescription = null,
                tint = colors.foreground,
                modifier = Modifier.size((size.value * 0.46f).roundToInt().coerceAtLeast(12).dp),
            )
        }
        return
    }

    if (members.size == 1) {
        val (id, name) = members[0]
        AstmoraVectorFace(
            name = name,
            seed = id,
            size = size,
            fontSize = (size.value * 0.36f).roundToInt().coerceAtLeast(10).sp,
        )
        return
    }

    val scaleRatio = if (members.size == 2) 0.64f else 0.54f
    val miniSize = (size.value * scaleRatio).roundToInt().coerceAtLeast(12).dp
    val maxOffset = size - miniSize
    val centerX = maxOffset / 2f
    val miniFont = (miniSize.value * 0.35f).roundToInt().coerceAtLeast(8).sp

    Box(modifier = Modifier.size(size)) {
        if (members.size == 2) {
            val m0 = members[0]
            val m1 = members[1]
            Box(modifier = Modifier.offset(x = 0.dp, y = 0.dp)) {
                AstmoraVectorFace(
                    name = m0.second,
                    seed = m0.first,
                    size = miniSize,
                    fontSize = miniFont,
                    haloColor = colors.background,
                )
            }
            Box(modifier = Modifier.offset(x = maxOffset, y = maxOffset)) {
                AstmoraVectorFace(
                    name = m1.second,
                    seed = m1.first,
                    size = miniSize,
                    fontSize = miniFont,
                    haloColor = colors.background,
                )
            }
        } else {
            val m0 = members[0]
            val m1 = members[1]
            Box(modifier = Modifier.offset(x = centerX, y = 0.dp)) {
                AstmoraVectorFace(
                    name = m0.second,
                    seed = m0.first,
                    size = miniSize,
                    fontSize = miniFont,
                    haloColor = colors.background,
                )
            }
            Box(modifier = Modifier.offset(x = 0.dp, y = maxOffset)) {
                AstmoraVectorFace(
                    name = m1.second,
                    seed = m1.first,
                    size = miniSize,
                    fontSize = miniFont,
                    haloColor = colors.background,
                )
            }
            if (members.size == 3) {
                val m2 = members[2]
                Box(modifier = Modifier.offset(x = maxOffset, y = maxOffset)) {
                    AstmoraVectorFace(
                        name = m2.second,
                        seed = m2.first,
                        size = miniSize,
                        fontSize = miniFont,
                        haloColor = colors.background,
                    )
                }
            } else {
                val extra = members.size - 2
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .offset(x = maxOffset, y = maxOffset)
                        .size(miniSize)
                        .clip(CircleShape)
                        .background(colors.muted)
                        .border(1.5.dp, colors.background, CircleShape),
                ) {
                    Text(
                        text = "+$extra",
                        color = colors.foreground,
                        fontSize = 9.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                    )
                }
            }
        }
    }
}
