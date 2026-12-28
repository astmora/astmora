package ai.astmora.workbench

import androidx.annotation.DrawableRes
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlin.math.roundToInt

/**
 * Mobile Design System primitives shared across Workbench screens.
 *
 * Focuses on calm surface layering, inset hairline dividers, comfortable 40-48dp+
 * touch targets, and thumb-friendly swipe-to-dismiss bottom sheets.
 */

@Composable
internal fun WorkbenchGroupedSurface(
    modifier: Modifier = Modifier,
    containerColor: Color? = null,
    borderColor: Color? = null,
    cornerRadius: Dp = LocalWorkbenchRadius.current.lgDp,
    content: @Composable ColumnScope.() -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val shape = RoundedCornerShape(cornerRadius)
    Column(
        modifier = modifier
            .fillMaxWidth()
            .clip(shape)
            .background(containerColor ?: colors.card)
            .border(0.75.dp, borderColor ?: colors.border.copy(alpha = 0.65f), shape),
        content = content,
    )
}

@Composable
internal fun WorkbenchInsetDivider(
    startIndent: Dp = 16.dp,
    endIndent: Dp = 16.dp,
    alpha: Float = 0.55f,
) {
    val colors = LocalWorkbenchColors.current
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .padding(start = startIndent, end = endIndent)
            .height(0.6.dp)
            .background(colors.border.copy(alpha = alpha)),
    )
}

@Composable
internal fun WorkbenchSectionHeader(
    title: String,
    count: Int? = null,
    modifier: Modifier = Modifier,
    trailing: (@Composable () -> Unit)? = null,
) {
    val colors = LocalWorkbenchColors.current
    val typo = LocalWorkbenchTypography.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = 4.dp, vertical = 2.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Text(
                text = title,
                color = colors.mutedForeground,
                style = typo.sectionTitle,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (count != null && count > 0) {
                Text(
                    text = "$count",
                    color = colors.extraMuted,
                    fontSize = 11.5.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
        }
        trailing?.invoke()
    }
}

@Composable
internal fun WorkbenchBarIconButton(
    @DrawableRes iconRes: Int,
    contentDescription: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    active: Boolean = false,
    badgeCount: Int = 0,
    badgeDot: Boolean = false,
    badgeDotColor: Color? = null,
    size: Dp = 36.dp,
    iconSize: Dp = 17.dp,
    circle: Boolean = true,
) {
    val colors = LocalWorkbenchColors.current
    val shape = if (circle) CircleShape else RoundedCornerShape(11.dp)
    val bg = when {
        active -> colors.brand.copy(alpha = 0.16f)
        else -> colors.muted.copy(alpha = 0.62f)
    }
    val tint = when {
        !enabled -> colors.mutedForeground.copy(alpha = 0.42f)
        active -> colors.brandBright
        else -> colors.foreground
    }
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .size(size)
            .clip(shape)
            .background(bg)
            .bouncyClickable(enabled = enabled, pressedScale = 0.90f, onClick = onClick),
    ) {
        Icon(
            painter = painterResource(iconRes),
            contentDescription = contentDescription,
            tint = tint,
            modifier = Modifier.size(iconSize),
        )
        if (badgeCount > 0) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(top = 2.dp, end = 2.dp)
                    .clip(CircleShape)
                    .background(colors.brand)
                    .padding(horizontal = 4.dp, vertical = 0.5.dp),
            ) {
                Text(
                    text = if (badgeCount > 99) "99+" else "$badgeCount",
                    color = colors.onBrand,
                    fontSize = 8.5.sp,
                    lineHeight = 10.sp,
                    fontWeight = FontWeight.Bold,
                )
            }
        } else if (badgeDot) {
            Box(
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(top = 5.dp, end = 5.dp)
                    .size(7.dp)
                    .clip(CircleShape)
                    .background(badgeDotColor ?: colors.brandBright)
                    .border(1.2.dp, colors.card, CircleShape),
            )
        }
    }
}

/**
 * Native-feeling swipe-to-dismiss modal bottom sheet hosted inside a full-bleed Dialog
 * so it can cleanly overlay any screen or nested sheet without Material Scaffold conflicts.
 */
@Composable
internal fun WorkbenchBottomSheetDialog(
    onDismiss: () -> Unit,
    title: String = "",
    subtitle: String = "",
    headerExtra: (@Composable ColumnScope.() -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val radius = LocalWorkbenchRadius.current
    val typo = LocalWorkbenchTypography.current
    val haptics = rememberWorkbenchHaptics()
    var dragOffsetY by remember { mutableFloatStateOf(0f) }
    val animatedOffsetY by animateFloatAsState(
        targetValue = dragOffsetY,
        animationSpec = spring(stiffness = Spring.StiffnessMediumLow),
        label = "workbench-bottom-sheet-drag",
    )

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            decorFitsSystemWindows = false,
        ),
    ) {
        Box(
            contentAlignment = Alignment.BottomCenter,
            modifier = Modifier
                .fillMaxSize()
                .background(Color.Black.copy(alpha = 0.48f))
                .pointerInput(onDismiss) {
                    detectTapGestures { onDismiss() }
                },
        ) {
            Column(
                modifier = Modifier
                    .widthIn(max = 560.dp)
                    .fillMaxWidth()
                    .offset { IntOffset(0, animatedOffsetY.roundToInt().coerceAtLeast(0)) }
                    .clip(RoundedCornerShape(topStart = radius.sheetDp, topEnd = radius.sheetDp))
                    .background(colors.popover)
                    .border(
                        width = 0.75.dp,
                        color = colors.borderAccent.copy(alpha = 0.65f),
                        shape = RoundedCornerShape(topStart = radius.sheetDp, topEnd = radius.sheetDp),
                    )
                    .pointerInput(Unit) { detectTapGestures { } }
                    .navigationBarsPadding()
                    .padding(bottom = 14.dp),
            ) {
                // Drag handle & header area
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .pointerInput(onDismiss) {
                            detectVerticalDragGestures(
                                onDragEnd = {
                                    if (dragOffsetY > 120f) {
                                        haptics.tick()
                                        dragOffsetY = 0f
                                        onDismiss()
                                    } else {
                                        dragOffsetY = 0f
                                    }
                                },
                                onDragCancel = { dragOffsetY = 0f },
                                onVerticalDrag = { _, delta ->
                                    dragOffsetY = (dragOffsetY + delta).coerceAtLeast(0f)
                                },
                            )
                        }
                        .padding(top = 10.dp, bottom = if (title.isNotBlank() || headerExtra != null) 10.dp else 4.dp),
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(width = 36.dp, height = 4.dp)
                                .clip(CircleShape)
                                .background(colors.mutedForeground.copy(alpha = 0.36f)),
                        )
                    }
                    if (title.isNotBlank()) {
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(start = 20.dp, top = 12.dp, end = 20.dp),
                        ) {
                            Text(
                                text = title,
                                color = colors.foreground,
                                style = typo.barTitle,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            if (subtitle.isNotBlank()) {
                                Text(
                                    text = subtitle,
                                    color = colors.mutedForeground,
                                    style = typo.caption,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.padding(top = 2.dp),
                                )
                            }
                        }
                    }
                    headerExtra?.invoke(this)
                }

                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp),
                    content = content,
                )
            }
        }
    }
}

@Composable
internal fun WorkbenchActionSheetRow(
    @DrawableRes iconRes: Int,
    title: String,
    subtitle: String = "",
    destructive: Boolean = false,
    rotateIconDegrees: Float = 0f,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val accentColor = if (destructive) colors.destructive else colors.brandBright
    val titleColor = if (destructive) colors.destructive else colors.foreground
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 52.dp)
            .bouncyClickable(pressedScale = 0.985f) {
                haptics.tick()
                onClick()
            }
            .padding(horizontal = 14.dp, vertical = 10.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(34.dp)
                .clip(RoundedCornerShape(10.dp))
                .background(
                    if (destructive) colors.destructive.copy(alpha = 0.12f)
                    else colors.brand.copy(alpha = 0.12f),
                ),
        ) {
            Icon(
                painter = painterResource(iconRes),
                contentDescription = null,
                tint = accentColor,
                modifier = Modifier
                    .size(17.dp)
                    .then(
                        if (rotateIconDegrees != 0f) {
                            Modifier.graphicsLayer { rotationZ = rotateIconDegrees }
                        } else {
                            Modifier
                        },
                    ),
            )
        }
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(1.dp),
        ) {
            Text(
                text = title,
                color = titleColor,
                fontSize = 14.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (subtitle.isNotBlank()) {
                Text(
                    text = subtitle,
                    color = colors.mutedForeground,
                    fontSize = 12.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        Icon(
            painter = painterResource(R.drawable.ic_lucide_chevron_right),
            contentDescription = null,
            tint = colors.extraMuted.copy(alpha = 0.7f),
            modifier = Modifier.size(15.dp),
        )
    }
}
