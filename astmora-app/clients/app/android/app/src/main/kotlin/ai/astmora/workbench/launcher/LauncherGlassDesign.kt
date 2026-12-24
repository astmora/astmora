package ai.astmora.workbench.launcher

import android.content.Context
import android.graphics.Rect
import android.view.View
import androidx.annotation.DrawableRes
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Shadow
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.cos
import kotlin.math.roundToInt
import kotlin.math.sin

@Immutable
internal data class LauncherGlassPalette(
    val accent: Color,
    val backdropColors: List<Color>,
    val cardBrush: Brush,
    val dockBrush: Brush,
    val aiPillBrush: Brush,
    val sheetSurface: Color,
    val drawerBackdrop: Color,
    val rimBrush: Brush,
    val hairlineBorder: Color,
    val subtleFill: Color,
    val textShadow: Shadow,
)

/**
 * Modern iOS 18 / OriginOS 5 / ColorOS 15 Liquid Frost Palette:
 * - Zero glossy 2012 top-white-to-bottom-black plastic gradients.
 * - Clean, uniform, whisper-translucent frosted surfaces with delicate 0.5dp specular hairlines.
 * - Preserves live wallpapers vividly through the viewport center.
 */
internal fun buildLauncherGlassPalette(
    backdropStyle: LauncherBackdropStyle,
    moodAccent: Color,
    wallpaperAccentArgb: Int?,
    previewMode: Boolean,
): LauncherGlassPalette {
    val wallTint = wallpaperAccentArgb?.let { raw ->
        lerp(Color(raw).copy(alpha = 1f), Color(0xFF141923), 0.78f)
    } ?: Color(0xFF141923)

    val backdropColors = when {
        previewMode -> listOf(
            lerp(wallTint, Color(0xFF0A0D14), 0.55f).copy(alpha = 0.94f),
            Color(0xEA0C1018),
            Color(0xF6080B12),
        )
        backdropStyle == LauncherBackdropStyle.Translucent -> listOf(
            Color(0x1E000000),
            Color(0x00000000),
            Color(0x00000000),
            Color(0x26000000),
        )
        backdropStyle == LauncherBackdropStyle.Immersive -> listOf(
            Color(0x5A060910),
            Color(0x2C060910),
            Color(0x36060910),
            Color(0x7805080E),
        )
        else -> listOf(
            Color(0x2E060910),
            Color(0x04000000),
            Color(0x06000000),
            Color(0x3A05080E),
        )
    }

    val frostAlpha = when (backdropStyle) {
        LauncherBackdropStyle.Translucent -> 0.24f
        LauncherBackdropStyle.Balanced -> 0.34f
        LauncherBackdropStyle.Immersive -> 0.50f
    }

    val uniformFrost = lerp(wallTint, Color(0xFF1C2230), 0.45f)
    val softTopFrost = lerp(uniformFrost, Color.White, 0.08f)

    return LauncherGlassPalette(
        accent = moodAccent,
        backdropColors = backdropColors,
        cardBrush = Brush.verticalGradient(
            listOf(
                softTopFrost.copy(alpha = frostAlpha),
                uniformFrost.copy(alpha = (frostAlpha + 0.04f).coerceAtMost(0.58f)),
            ),
        ),
        dockBrush = Brush.verticalGradient(
            listOf(
                lerp(Color.White, wallTint, 0.72f).copy(alpha = (frostAlpha + 0.02f).coerceAtMost(0.46f)),
                uniformFrost.copy(alpha = (frostAlpha + 0.06f).coerceAtMost(0.52f)),
            ),
        ),
        aiPillBrush = Brush.verticalGradient(
            listOf(
                lerp(Color.White, wallTint, 0.65f).copy(alpha = (frostAlpha + 0.04f).coerceAtMost(0.44f)),
                uniformFrost.copy(alpha = (frostAlpha + 0.08f).coerceAtMost(0.52f)),
            ),
        ),
        sheetSurface = lerp(wallTint, Color(0xFF10141D), 0.80f).copy(alpha = 0.96f),
        drawerBackdrop = lerp(wallTint, Color(0xFF0A0D14), 0.78f).copy(alpha = 0.88f),
        rimBrush = Brush.verticalGradient(
            0f to Color(0x3DFFFFFF),
            0.35f to Color(0x16FFFFFF),
            1f to Color(0x10FFFFFF),
        ),
        hairlineBorder = Color(0x26FFFFFF),
        subtleFill = Color(0x16FFFFFF),
        textShadow = Shadow(
            color = Color(0x78000000),
            offset = Offset(0f, 2f),
            blurRadius = 10f,
        ),
    )
}

internal fun Modifier.liquidGlassSurface(
    shape: Shape,
    brush: Brush,
    rimBrush: Brush,
    borderWidth: Dp = 0.55.dp,
): Modifier = this
    .clip(shape)
    .background(brush)
    .border(width = borderWidth, brush = rimBrush, shape = shape)

/**
 * Tactile spring-scale wrapper for pills, cards, and interactive controls.
 */
@Composable
internal fun SpringPressableBox(
    pressedScale: Float = 0.94f,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    val interactionSource = remember { MutableInteractionSource() }
    val pressed by interactionSource.collectIsPressedAsState()
    val scale by animateFloatAsState(
        targetValue = if (pressed) pressedScale else 1f,
        animationSpec = spring(dampingRatio = 0.62f, stiffness = 520f),
        label = "springPressScale",
    )
    Box(
        modifier = modifier
            .graphicsLayer {
                scaleX = scale
                scaleY = scale
            }
            .clickable(
                interactionSource = interactionSource,
                indication = null,
                onClick = onClick,
            ),
    ) {
        content()
    }
}

/**
 * Refined ambient aurora gradient used for soft luminous glow on the AI pill & AI sheet header
 * (never a harsh gaming wireframe outline!).
 *
 * Battery optimization: when `active == false` (idle home screen / idle sheet), return a static
 * gradient without `rememberInfiniteTransition` so the launcher drops to 0 FPS when nothing moves
 * instead of forcing 90-120Hz continuous recomposition and SurfaceFlinger/H.264 re-encoding.
 */
@Composable
internal fun rememberSubtleAuroraBrush(
    accent: Color,
    active: Boolean,
): Brush {
    if (!active) {
        return remember(accent) {
            val peak = 0.34f
            Brush.linearGradient(
                colors = listOf(
                    Color(0xFF60A5FA).copy(alpha = peak),
                    Color(0xFFC084FC).copy(alpha = peak * 0.85f),
                    Color.White.copy(alpha = 0.32f),
                    accent.copy(alpha = peak * 0.9f),
                ),
                start = Offset(0f, 40f),
                end = Offset(520f, 40f),
            )
        }
    }
    val transition = rememberInfiniteTransition(label = "subtleAurora")
    val phase by transition.animateFloat(
        initialValue = 0f,
        targetValue = (Math.PI * 2.0).toFloat(),
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 2600, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "auroraAngle",
    )
    val sx = (cos(phase) * 260f) + 260f
    val sy = (sin(phase) * 60f) + 40f
    val ex = (cos(phase + Math.PI.toFloat()) * 260f) + 260f
    val ey = (sin(phase + Math.PI.toFloat()) * 60f) + 40f
    val peak = 0.78f
    return Brush.linearGradient(
        colors = listOf(
            Color(0xFF60A5FA).copy(alpha = peak),
            Color(0xFFC084FC).copy(alpha = peak * 0.85f),
            Color.White.copy(alpha = 0.65f),
            accent.copy(alpha = peak * 0.9f),
        ),
        start = Offset(sx, sy),
        end = Offset(ex, ey),
    )
}

@Composable
internal fun GlassIconButton(
    @DrawableRes iconRes: Int,
    contentDescription: String,
    modifier: Modifier = Modifier,
    size: Dp = 36.dp,
    iconSize: Dp = 17.dp,
    tint: Color = Color(0xEBFFFFFF),
    accent: Color? = null,
    onClick: () -> Unit,
) {
    val bg = accent?.copy(alpha = 0.22f) ?: Color(0x18FFFFFF)
    val border = accent?.copy(alpha = 0.55f) ?: Color(0x24FFFFFF)
    SpringPressableBox(
        pressedScale = 0.88f,
        onClick = onClick,
        modifier = modifier,
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(size)
                .clip(CircleShape)
                .background(bg)
                .border(0.55.dp, border, CircleShape),
        ) {
            Icon(
                painter = painterResource(iconRes),
                contentDescription = contentDescription,
                tint = tint,
                modifier = Modifier.size(iconSize),
            )
        }
    }
}

@Composable
internal fun GlassActionPill(
    label: String,
    accent: Color? = null,
    @DrawableRes iconRes: Int? = null,
    onClick: () -> Unit,
) {
    val bg = accent?.copy(alpha = 0.24f) ?: Color(0x1AFFFFFF)
    val border = accent?.copy(alpha = 0.50f) ?: Color(0x28FFFFFF)
    SpringPressableBox(pressedScale = 0.93f, onClick = onClick) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp),
            modifier = Modifier
                .heightIn(min = 30.dp)
                .clip(CircleShape)
                .background(bg)
                .border(0.55.dp, border, CircleShape)
                .padding(horizontal = 12.dp, vertical = 5.dp),
        ) {
            if (iconRes != null) {
                Icon(
                    painter = painterResource(iconRes),
                    contentDescription = null,
                    tint = Color(0xF0FFFFFF),
                    modifier = Modifier.size(13.dp),
                )
            }
            Text(
                text = label,
                color = Color(0xF5FFFFFF),
                fontSize = 11.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
            )
        }
    }
}

@Composable
internal fun HomeAppIconTile(
    context: Context,
    entry: LauncherAppEntry,
    showLabel: Boolean,
    iconSize: Dp = 54.dp,
    floatingOnWallpaper: Boolean = false,
    badgeCount: Int = 0,
    onIconBoundsChanged: ((Rect) -> Unit)? = null,
    modifier: Modifier = Modifier,
) {
    var icon by remember(entry.packageName) { mutableStateOf<ImageBitmap?>(null) }
    LaunchedEffect(entry.packageName) {
        icon = LauncherAppRepository.loadAppIcon(context, entry.packageName)
    }

    val shape = RoundedCornerShape(percent = 24)
    val labelShadow = if (floatingOnWallpaper) {
        Shadow(color = Color(0x96000000), offset = Offset(0f, 1.5f), blurRadius = 8f)
    } else {
        null
    }

    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = modifier,
    ) {
        Box(
            modifier = Modifier
                .size(iconSize)
                .onGloballyPositioned { coords ->
                    if (onIconBoundsChanged != null) {
                        val b = coords.boundsInRoot()
                        if (b.width > 0f && b.height > 0f) {
                            onIconBoundsChanged(
                                Rect(
                                    b.left.roundToInt(),
                                    b.top.roundToInt(),
                                    b.right.roundToInt(),
                                    b.bottom.roundToInt(),
                                ),
                            )
                        }
                    }
                },
        ) {
            val bmp = icon
            if (bmp != null) {
                Image(
                    bitmap = bmp,
                    contentDescription = entry.label,
                    contentScale = ContentScale.Crop,
                    modifier = Modifier
                        .size(iconSize)
                        .shadow(
                            elevation = if (floatingOnWallpaper) 6.dp else 2.dp,
                            shape = shape,
                            ambientColor = Color(0x55000000),
                            spotColor = Color(0x70000000),
                            clip = false,
                        )
                        .clip(shape),
                )
            } else {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(iconSize)
                        .clip(shape)
                        .background(Color(0x24FFFFFF)),
                ) {
                    Text(
                        text = entry.label.take(1),
                        color = Color.White,
                        fontSize = 19.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
            if (badgeCount > 0) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .offset(x = 4.dp, y = (-4).dp)
                        .height(17.dp)
                        .widthIn(min = 17.dp)
                        .clip(CircleShape)
                        .background(Color(0xFFEF4444))
                        .border(1.2.dp, Color(0xCC0A0F18), CircleShape)
                        .padding(horizontal = 4.dp),
                ) {
                    Text(
                        text = if (badgeCount > 99) "99+" else badgeCount.toString(),
                        color = Color.White,
                        fontSize = 9.5.sp,
                        fontWeight = FontWeight.Bold,
                        lineHeight = 10.sp,
                    )
                }
            }
        }
        if (showLabel) {
            Text(
                text = entry.label,
                color = Color(0xF5FFFFFF),
                fontSize = 11.5.sp,
                fontWeight = FontWeight.Medium,
                letterSpacing = (-0.15).sp,
                style = TextStyle(shadow = labelShadow),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                textAlign = TextAlign.Center,
            )
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun InteractiveAppIconTile(
    context: Context,
    entry: LauncherAppEntry,
    showLabel: Boolean,
    iconSize: Dp = 54.dp,
    floatingOnWallpaper: Boolean = false,
    badgeCount: Int = 0,
    modifier: Modifier = Modifier,
    onLaunch: (LauncherAppEntry, View, Rect?) -> Unit,
    onLongPress: (LauncherAppEntry) -> Unit,
) {
    val rootView = LocalView.current
    val haptics = LocalHapticFeedback.current
    val interactionSource = remember { MutableInteractionSource() }
    val pressed by interactionSource.collectIsPressedAsState()

    val scale by animateFloatAsState(
        targetValue = if (pressed) 0.86f else 1f,
        animationSpec = spring(
            dampingRatio = 0.58f,
            stiffness = 500f,
        ),
        label = "iconPressScale",
    )
    val pressAlpha by animateFloatAsState(
        targetValue = if (pressed) 0.86f else 1f,
        animationSpec = spring(stiffness = Spring.StiffnessMedium),
        label = "iconPressAlpha",
    )
    var exactIconBounds by remember(entry.packageName) { mutableStateOf<Rect?>(null) }

    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .graphicsLayer {
                scaleX = scale
                scaleY = scale
                alpha = pressAlpha
            }
            .combinedClickable(
                interactionSource = interactionSource,
                indication = null,
                onClick = {
                    haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                    onLaunch(entry, rootView, exactIconBounds)
                },
                onLongClick = {
                    haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                    onLongPress(entry)
                },
            ),
    ) {
        HomeAppIconTile(
            context = context,
            entry = entry,
            showLabel = showLabel,
            iconSize = iconSize,
            floatingOnWallpaper = floatingOnWallpaper,
            badgeCount = badgeCount,
            onIconBoundsChanged = { exactIconBounds = it },
        )
    }
}
