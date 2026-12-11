package ai.astmora.workbench

import android.graphics.Bitmap
import android.graphics.SurfaceTexture
import android.view.Surface
import android.view.TextureView
import android.widget.ImageView
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.launch
import kotlin.math.roundToInt

/**
 * 应用内全局远程控制浮窗层（挂载在 WorkbenchRoot 顶层）：
 * - 当远程控制会话挂起到后台（非系统 PiP）时自动出现，不遮挡工作台聊天/文件/设置操作；
 * - 支持两种形态一键切换：
 *   1) `PREVIEW` 实时小窗：内置硬件解码 `TextureView`（或 JPEG `ImageView`），边聊 Agent 边看电脑画面，点画面秒回全屏；
 *   2) `PILL` 精简胶囊：仅占贴边一小块并自动降帧省电，不挡阅读与打字，点胶囊秒回全屏或展开小窗；
 * - 支持全屏任意拖拽 + 松手磁吸贴边 + 自动避让状态栏、导航栏与软键盘（IME）。
 */
@Composable
internal fun RemoteFloatingOverlay() {
    val session by RemoteControlSessionManager.session.collectAsStateWithLifecycle()
    val latestJpeg by RemoteControlSessionManager.latestJpeg.collectAsStateWithLifecycle()
    val active = session ?: return
    if (!active.shouldShowInAppOverlay) return

    val context = LocalContext.current
    val density = LocalDensity.current
    val scope = rememberCoroutineScope()

    val statusBarTopPx = WindowInsets.statusBars.getTop(density)
    val navBarBottomPx = WindowInsets.navigationBars.getBottom(density)
    val imeBottomPx = WindowInsets.ime.getBottom(density)
    val safeMarginPx = with(density) { 10.dp.toPx() }
    val safeTopPx = statusBarTopPx + with(density) { 56.dp.toPx() }
    // Parent WorkbenchRoot Box applies .imePadding(), so avoid double-counting IME height when keyboard is open.
    val safeBottomPx = (if (imeBottomPx > navBarBottomPx) 0 else navBarBottomPx) + with(density) { 16.dp.toPx() }

    BoxWithConstraints(modifier = Modifier.fillMaxSize()) {
        val containerW = with(density) { maxWidth.toPx() }
        val containerH = with(density) { maxHeight.toPx() }
        var widgetW by remember { mutableIntStateOf(0) }
        var widgetH by remember { mutableIntStateOf(0) }
        var positioned by remember { mutableStateOf(false) }

        val offsetX = remember { Animatable(0f) }
        val offsetY = remember { Animatable(safeTopPx) }

        fun clampX(raw: Float, w: Int = widgetW): Float {
            val maxX = (containerW - w - safeMarginPx).coerceAtLeast(safeMarginPx)
            return raw.coerceIn(safeMarginPx, maxX)
        }

        fun clampY(raw: Float, h: Int = widgetH): Float {
            val maxY = (containerH - h - safeBottomPx).coerceAtLeast(safeTopPx)
            return raw.coerceIn(safeTopPx, maxY)
        }

        fun snapToNearestEdge(curW: Int = widgetW, curH: Int = widgetH) {
            if (curW <= 0 || curH <= 0) return
            val centerX = offsetX.value + curW * 0.5f
            val targetX = if (centerX < containerW * 0.5f) {
                safeMarginPx
            } else {
                (containerW - curW - safeMarginPx).coerceAtLeast(safeMarginPx)
            }
            val targetY = clampY(offsetY.value, curH)
            scope.launch {
                offsetX.animateTo(
                    targetX,
                    spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = Spring.StiffnessMedium),
                )
            }
            scope.launch {
                offsetY.animateTo(
                    targetY,
                    spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = Spring.StiffnessMedium),
                )
            }
        }

        // Clamp position when widget mode/size or IME/screen insets change
        LaunchedEffect(widgetW, widgetH, containerW, containerH, safeTopPx, safeBottomPx) {
            if (widgetW <= 0 || widgetH <= 0 || containerW <= 0f || containerH <= 0f) return@LaunchedEffect
            if (!positioned) {
                positioned = true
                offsetX.snapTo(clampX(containerW - widgetW - safeMarginPx, widgetW))
                offsetY.snapTo(clampY(safeTopPx + with(density) { 12.dp.toPx() }, widgetH))
            } else {
                val snappedX = if (offsetX.value + widgetW * 0.5f >= containerW * 0.5f) {
                    (containerW - widgetW - safeMarginPx).coerceAtLeast(safeMarginPx)
                } else {
                    safeMarginPx
                }
                offsetX.snapTo(clampX(snappedX, widgetW))
                offsetY.snapTo(clampY(offsetY.value, widgetH))
            }
        }

        val statusDotColor = when (active.status) {
            RemoteStreamStatus.Live -> Color(0xFF10B981)
            RemoteStreamStatus.WaitingApproval, RemoteStreamStatus.Connecting -> Color(0xFFF59E0B)
            RemoteStreamStatus.Error -> Color(0xFFEF4444)
            RemoteStreamStatus.Closed -> Color(0xFF71717A)
        }

        Box(
            modifier = Modifier
                .offset { IntOffset(offsetX.value.roundToInt(), offsetY.value.roundToInt()) }
                .onSizeChanged { sz ->
                    widgetW = sz.width
                    widgetH = sz.height
                }
                .pointerInput(active.sessionId, active.miniMode, containerW, containerH) {
                    detectDragGestures(
                        onDragEnd = { snapToNearestEdge() },
                        onDragCancel = { snapToNearestEdge() },
                        onDrag = { change, dragAmount ->
                            change.consume()
                            scope.launch {
                                offsetX.snapTo(clampX(offsetX.value + dragAmount.x))
                                offsetY.snapTo(clampY(offsetY.value + dragAmount.y))
                            }
                        },
                    )
                },
        ) {
            when (active.miniMode) {
                RemoteMiniMode.PREVIEW -> {
                    RemoteMiniPreviewCard(
                        session = active,
                        latestJpeg = latestJpeg,
                        statusDotColor = statusDotColor,
                        onExpandFullscreen = { RemoteDesktopActivity.resumeActive(context) },
                        onCollapseToPill = {
                            RemoteControlSessionManager.setMiniMode(context, RemoteMiniMode.PILL)
                        },
                        onDisconnect = {
                            RemoteControlSessionManager.disconnect(context)
                        },
                    )
                }
                RemoteMiniMode.PILL -> {
                    RemoteBackgroundPill(
                        session = active,
                        statusDotColor = statusDotColor,
                        onExpandFullscreen = { RemoteDesktopActivity.resumeActive(context) },
                        onOpenPreview = {
                            RemoteControlSessionManager.setMiniMode(context, RemoteMiniMode.PREVIEW)
                        },
                        onDisconnect = {
                            RemoteControlSessionManager.disconnect(context)
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun RemoteMiniPreviewCard(
    session: RemoteSessionSnapshot,
    latestJpeg: Bitmap?,
    statusDotColor: Color,
    onExpandFullscreen: () -> Unit,
    onCollapseToPill: () -> Unit,
    onDisconnect: () -> Unit,
) {
    val rawRatio = session.screenW.coerceAtLeast(1).toFloat() / session.screenH.coerceAtLeast(1).toFloat()
    val isPortrait = rawRatio < 1f
    val cardWidth = if (isPortrait) 136.dp else 214.dp
    val clampedRatio = if (isPortrait) {
        rawRatio.coerceIn(0.48f, 0.85f)
    } else {
        rawRatio.coerceIn(1.25f, 2.0f)
    }

    Column(
        modifier = Modifier
            .width(cardWidth)
            .shadow(14.dp, RoundedCornerShape(15.dp))
            .clip(RoundedCornerShape(15.dp))
            .background(Color(0xF50F1624))
            .border(1.dp, Color(0xFF2B3A52), RoundedCornerShape(15.dp)),
    ) {
        // Sleek title bar
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp),
            modifier = Modifier
                .fillMaxWidth()
                .height(30.dp)
                .background(Color(0xFF131B2B))
                .padding(horizontal = 8.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(7.dp)
                    .clip(CircleShape)
                    .background(statusDotColor),
            )
            Text(
                text = session.spec.deviceName,
                color = Color(0xFFF1F5F9),
                fontSize = 11.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            MiniHeaderChip(
                label = "收起",
                fg = Color(0xFF93C5FD),
                bg = Color(0x243B82F6),
                onClick = onCollapseToPill,
            )
            MiniHeaderChip(
                label = "×",
                fg = Color(0xFFFCA5A5),
                bg = Color(0x28EF4444),
                onClick = onDisconnect,
            )
        }

        // Live preview surface (tap anywhere on video to instantly jump back to fullscreen)
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .aspectRatio(clampedRatio)
                .background(Color(0xFF05070B))
                .clickable(onClick = onExpandFullscreen),
        ) {
            if (session.usingH264) {
                MiniH264TextureView(sessionId = session.sessionId)
            } else {
                AndroidView(
                    factory = { ctx ->
                        ImageView(ctx).apply {
                            scaleType = ImageView.ScaleType.FIT_CENTER
                        }
                    },
                    update = { iv ->
                        if (latestJpeg != null) {
                            iv.setImageBitmap(latestJpeg)
                        }
                    },
                    modifier = Modifier.fillMaxSize(),
                )
            }

            if (!session.firstFrameRendered) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .fillMaxSize()
                        .background(Color(0xB305070B)),
                ) {
                    Text(
                        text = when (session.status) {
                            RemoteStreamStatus.WaitingApproval -> "等待确认授权…"
                            RemoteStreamStatus.Error -> "重连中…"
                            else -> "连接中…"
                        },
                        color = Color(0xFFCBD5E1),
                        fontSize = 11.sp,
                    )
                }
            }

            // Subtle tap-to-expand hint pill
            Box(
                modifier = Modifier
                    .align(Alignment.BottomEnd)
                    .padding(6.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .background(Color(0x9E090E17))
                    .padding(horizontal = 6.dp, vertical = 2.dp),
            ) {
                val badge = when {
                    session.status == RemoteStreamStatus.Live && session.usingH264 && session.decodedFps > 0 ->
                        "${session.decodedFps}fps · 全屏"
                    session.status == RemoteStreamStatus.Live -> "点击全屏"
                    session.status == RemoteStreamStatus.WaitingApproval -> "待对方确认"
                    session.status == RemoteStreamStatus.Error -> "重连中"
                    else -> "连接中"
                }
                Text(
                    text = badge,
                    color = Color(0xFFE2E8F0),
                    fontSize = 9.5.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
        }
    }
}

@Composable
private fun MiniH264TextureView(sessionId: Long) {
    val surfaceRef = remember(sessionId) { arrayOfNulls<Surface>(1) }

    DisposableEffect(sessionId) {
        onDispose {
            val s = surfaceRef[0]
            surfaceRef[0] = null
            if (s != null) {
                RemoteControlSessionManager.detachSurface(expectedSurface = s, releaseAfterDetach = true)
            }
        }
    }

    AndroidView(
        factory = { ctx ->
            TextureView(ctx).apply {
                surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                    override fun onSurfaceTextureAvailable(st: SurfaceTexture, width: Int, height: Int) {
                        val prev = surfaceRef[0]
                        if (prev != null) {
                            RemoteControlSessionManager.detachSurface(expectedSurface = prev, releaseAfterDetach = true)
                        }
                        val next = Surface(st)
                        surfaceRef[0] = next
                        RemoteControlSessionManager.attachSurface(next)
                    }

                    override fun onSurfaceTextureSizeChanged(st: SurfaceTexture, width: Int, height: Int) {}

                    override fun onSurfaceTextureDestroyed(st: SurfaceTexture): Boolean {
                        val prev = surfaceRef[0]
                        surfaceRef[0] = null
                        if (prev != null) {
                            RemoteControlSessionManager.detachSurface(expectedSurface = prev, releaseAfterDetach = true)
                        }
                        return true
                    }

                    override fun onSurfaceTextureUpdated(st: SurfaceTexture) {}
                }
            }
        },
        modifier = Modifier.fillMaxSize(),
    )
}

@Composable
private fun RemoteBackgroundPill(
    session: RemoteSessionSnapshot,
    statusDotColor: Color,
    onExpandFullscreen: () -> Unit,
    onOpenPreview: () -> Unit,
    onDisconnect: () -> Unit,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .shadow(12.dp, RoundedCornerShape(22.dp))
            .clip(RoundedCornerShape(22.dp))
            .background(Color(0xF2111827))
            .border(1.dp, Color(0x8838BDF8), RoundedCornerShape(22.dp))
            .clickable(onClick = onExpandFullscreen)
            .padding(start = 10.dp, end = 6.dp, top = 6.dp, bottom = 6.dp),
    ) {
        Box(
            modifier = Modifier
                .size(8.dp)
                .clip(CircleShape)
                .background(statusDotColor),
        )
        Column(
            modifier = Modifier.widthIn(max = 108.dp),
        ) {
            Text(
                text = session.spec.deviceName,
                color = Color(0xFFF8FAFC),
                fontSize = 11.5.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = when (session.status) {
                    RemoteStreamStatus.Live -> "远控后台 · 点击恢复"
                    RemoteStreamStatus.WaitingApproval -> "等待对方点击确认授权…"
                    RemoteStreamStatus.Error -> "连接波动 · 重连中"
                    else -> "正在连接…"
                },
                color = Color(0xFF94A3B8),
                fontSize = 9.5.sp,
                maxLines = 1,
            )
        }
        MiniHeaderChip(
            label = "小窗",
            fg = Color(0xFF7DD3FC),
            bg = Color(0x2B0EA5E9),
            onClick = onOpenPreview,
        )
        MiniHeaderChip(
            label = "×",
            fg = Color(0xFFFCA5A5),
            bg = Color(0x28EF4444),
            onClick = onDisconnect,
        )
    }
}

@Composable
private fun MiniHeaderChip(
    label: String,
    fg: Color,
    bg: Color,
    onClick: () -> Unit,
) {
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .clip(RoundedCornerShape(7.dp))
            .background(bg)
            .clickable(onClick = onClick)
            .padding(horizontal = 6.dp, vertical = 3.dp),
    ) {
        Text(
            text = label,
            color = fg,
            fontSize = 10.5.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
        )
    }
}
