package ai.astmora.workbench

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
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
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.neverEqualPolicy
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import java.io.ByteArrayOutputStream
import java.util.Locale
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.exp
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

internal const val BROWSER_MAX_STREAM_EDGE_PX = 3840.0

internal enum class BrowserViewportPreset(
    val id: String,
    val label: String,
    val width: Int,
    val height: Int,
    val mobile: Boolean,
) {
    Auto("auto", "自适应", 0, 0, true),
    Mobile("mobile", "手机", 390, 844, true),
    Tablet("tablet", "平板", 768, 1024, false),
    Desktop("desktop", "桌面", 1280, 800, false),
}

internal data class BrowserViewportRequest(
    val width: Int,
    val height: Int,
    val dpr: Double,
    val mobile: Boolean,
)

internal fun computeBrowserViewportRequest(
    preset: BrowserViewportPreset,
    stageWidthPx: Int,
    stageHeightPx: Int,
    density: Float,
    serverMaxDpr: Double,
): BrowserViewportRequest? {
    val safeDensity = density.toDouble().coerceAtLeast(1.0)
    val maxDpr = serverMaxDpr.coerceIn(1.0, 4.0)

    fun fitDpr(width: Int, height: Int, desired: Double): Double {
        val edgeCap = min(
            BROWSER_MAX_STREAM_EDGE_PX / width.toDouble(),
            BROWSER_MAX_STREAM_EDGE_PX / height.toDouble(),
        )
        val clamped = min(desired, edgeCap).coerceIn(1.0, maxDpr)
        return (clamped * 100.0).roundToInt() / 100.0
    }

    if (preset == BrowserViewportPreset.Auto) {
        if (stageWidthPx < 120 || stageHeightPx < 120) return null
        val logicalW = (stageWidthPx / safeDensity).roundToInt().coerceIn(320, 1280)
        val logicalH = (stageHeightPx / safeDensity).roundToInt().coerceIn(240, 1600)
        val dpr = fitDpr(logicalW, logicalH, safeDensity)
        return BrowserViewportRequest(
            width = logicalW,
            height = logicalH,
            dpr = dpr,
            mobile = logicalW <= 600,
        )
    }

    val defaultDesired = if (preset == BrowserViewportPreset.Mobile) safeDensity else 2.0
    val fitScale = if (stageWidthPx >= 120 && stageHeightPx >= 120) {
        min(
            stageWidthPx / preset.width.toDouble(),
            stageHeightPx / preset.height.toDouble(),
        )
    } else {
        defaultDesired
    }
    val desired = max(2.0, min(safeDensity, fitScale))
    return BrowserViewportRequest(
        width = preset.width,
        height = preset.height,
        dpr = fitDpr(preset.width, preset.height, desired),
        mobile = preset.mobile,
    )
}

internal fun computeBrowserScrollStep(
    dragDxPx: Float,
    dragDyPx: Float,
    viewportHeight: Int,
    drawHeightPx: Float,
): Pair<Double, Double> {
    val scaleFactor = (viewportHeight.coerceAtLeast(1) / drawHeightPx.coerceAtLeast(1f)).toDouble()
    return (-dragDxPx * scaleFactor) to (-dragDyPx * scaleFactor)
}

internal fun decayBrowserFlingVelocity(
    vxPxPerSec: Float,
    vyPxPerSec: Float,
    dtSec: Float,
    tauSec: Float = 0.28f,
): Pair<Float, Float> {
    val factor = exp(-dtSec.coerceAtLeast(0f) / tauSec.coerceAtLeast(0.01f))
    return (vxPxPerSec * factor) to (vyPxPerSec * factor)
}

private enum class BrowserDevtoolsPane { None, Console, Network }

private fun browserActionLabel(action: String): String = when (action) {
    "browser_open" -> "打开页面"
    "browser_click" -> "点击元素"
    "browser_fill" -> "填写表单"
    "browser_type" -> "输入文本"
    "browser_key" -> "发送按键"
    "browser_hover" -> "悬停元素"
    "browser_select" -> "选择下拉项"
    "browser_scroll" -> "滚动页面"
    "browser_navigate" -> "页面导航"
    "browser_resize" -> "调整视口"
    "browser_evaluate" -> "执行脚本"
    else -> action
}

private fun browserPolicyLabel(mode: String): String = when (mode) {
    "local_only" -> "仅本地可写"
    "read_only" -> "全局只读"
    else -> "全部自动"
}

private fun tabShortLabel(tab: BrowserTabItem): String {
    val t = tab.title.trim()
    if (t.isNotEmpty() && t != "about:blank") return t.take(22)
    return tab.url
        .removePrefix("https://")
        .removePrefix("http://")
        .substringBefore('/')
        .ifBlank { "标签页" }
        .take(22)
}

@Composable
internal fun WorkbenchBrowserSheet(
    context: Context,
    initialUrl: String = "",
    onInsertToChat: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val scope = rememberCoroutineScope()
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()
    val density = LocalDensity.current

    var state by remember { mutableStateOf(BrowserStateSnapshot()) }
    var addressDraft by remember { mutableStateOf(initialUrl) }
    var pendingNewTab by remember { mutableStateOf(false) }
    var opening by remember { mutableStateOf(false) }
    var streamStatus by remember { mutableStateOf("idle") }
    var message by remember { mutableStateOf("") }
    var viewport by remember { mutableStateOf(BrowserViewportInfo()) }
    var viewportPreset by remember { mutableStateOf(BrowserViewportPreset.Auto) }
    var stageSizePx by remember { mutableStateOf(IntSize.Zero) }
    // Isolate per-frame ImageBitmap updates to Canvas DrawScope so the 1400-line sheet never recomposes at 60Hz.
    val currentImageState = remember { mutableStateOf<ImageBitmap?>(null, neverEqualPolicy()) }
    val latestBitmapRef = remember { AtomicReference<Bitmap?>(null) }
    var hasFrame by remember { mutableStateOf(false) }
    var frameSize by remember { mutableStateOf(IntSize.Zero) }
    var flingJob by remember { mutableStateOf<Job?>(null) }

    var pickMode by remember { mutableStateOf(false) }
    var pickedElement by remember { mutableStateOf<BrowserInspectedElement?>(null) }
    var inspecting by remember { mutableStateOf(false) }

    var devtoolsPane by remember { mutableStateOf(BrowserDevtoolsPane.None) }
    var logs by remember { mutableStateOf(BrowserLogsSnapshot()) }
    var logsLoading by remember { mutableStateOf(false) }

    var keyboardBarOpen by remember { mutableStateOf(false) }
    var typeDraft by remember { mutableStateOf("") }
    var copiedSelector by remember { mutableStateOf(false) }
    var capturingShot by remember { mutableStateOf(false) }
    var lastAutoResizeKey by remember { mutableStateOf("") }

    val activeStreamRef = remember { AtomicReference<BrowserStreamWatch?>(null) }

    suspend fun refreshState() {
        WorkbenchBrowserApi.getState().onSuccess { snap ->
            state = snap
            if (!pendingNewTab && snap.active?.url?.isNotBlank() == true) {
                addressDraft = snap.active.url
            }
        }
    }

    suspend fun refreshLogs(clear: Boolean = false) {
        logsLoading = true
        WorkbenchBrowserApi.getLogs(tabId = state.active?.id, clear = clear).onSuccess { snap ->
            logs = snap
            state = state.copy(telemetry = snap.summary)
        }
        logsLoading = false
    }

    val serverMaxDpr = maxOf(viewport.maxDpr, state.backend.maxDpr).coerceIn(1.0, 4.0)

    fun sendViewportResize(force: Boolean = false) {
        val activeTab = state.active ?: return
        val req = computeBrowserViewportRequest(
            preset = viewportPreset,
            stageWidthPx = stageSizePx.width,
            stageHeightPx = stageSizePx.height,
            density = density.density,
            serverMaxDpr = serverMaxDpr,
        ) ?: return
        val key = "${activeTab.id}:${viewportPreset.id}:${req.width}x${req.height}@${String.format(Locale.US, "%.2f", req.dpr)}:${req.mobile}"
        if (!force && key == lastAutoResizeKey) return
        lastAutoResizeKey = key
        val watch = activeStreamRef.get()
        val payload = buildJsonObject {
            put("type", "resize")
            put("width", req.width)
            put("height", req.height)
            put("dpr", req.dpr)
            put("mobile", req.mobile)
            // Motion-JPEG keeps Wi-Fi bandwidth low & Android libjpeg-turbo fast; server settles to lossless PNG at idle.
            put("format", "jpeg")
            put("quality", 82)
        }
        if (watch == null || !watch.sendInput(payload)) {
            scope.launch {
                WorkbenchBrowserApi.resize(req.width, req.height, req.dpr, req.mobile, activeTab.id)
            }
        }
    }

    LaunchedEffect(Unit) {
        refreshState()
        if (initialUrl.isNotBlank() && state.active?.url != initialUrl) {
            addressDraft = initialUrl
        }
    }

    LaunchedEffect(copiedSelector) {
        if (copiedSelector) {
            delay(1500)
            copiedSelector = false
        }
    }

    LaunchedEffect(message) {
        if (message.isNotBlank()) {
            delay(3000)
            message = ""
        }
    }

    LaunchedEffect(devtoolsPane, state.active?.id, state.telemetry.consoleTotal, state.telemetry.networkTotal) {
        if (devtoolsPane != BrowserDevtoolsPane.None) {
            refreshLogs(clear = false)
        }
    }

    val hasLivePage = state.active?.url?.isNotBlank() == true && state.active?.url != "about:blank"

    LaunchedEffect(hasLivePage, stageSizePx, viewportPreset, state.active?.id, streamStatus, serverMaxDpr) {
        if (hasLivePage && streamStatus == "live") {
            delay(90)
            sendViewportResize(force = false)
        }
    }

    DisposableEffect(hasLivePage) {
        if (!hasLivePage) {
            streamStatus = "idle"
            flingJob?.cancel()
            flingJob = null
            currentImageState.value = null
            latestBitmapRef.set(null)
            hasFrame = false
            frameSize = IntSize.Zero
            onDispose { }
        } else {
            val frameChannel = Channel<ByteArray>(capacity = Channel.CONFLATED)
            val bitmapPool = arrayOfNulls<Bitmap>(3)
            var poolIndex = 0
            val decodeJob = scope.launch(Dispatchers.Default) {
                for (nextBytes in frameChannel) {
                    val idx = poolIndex
                    poolIndex = (poolIndex + 1) % bitmapPool.size
                    val reusable = bitmapPool[idx]?.takeIf { !it.isRecycled && it.isMutable }
                    val opts = BitmapFactory.Options().apply {
                        inScaled = false
                        inPreferredConfig = Bitmap.Config.ARGB_8888
                        inMutable = true
                        inBitmap = reusable
                    }
                    val decoded = runCatching {
                        BitmapFactory.decodeByteArray(nextBytes, 0, nextBytes.size, opts)
                    }.getOrElse {
                        opts.inBitmap = null
                        runCatching {
                            BitmapFactory.decodeByteArray(nextBytes, 0, nextBytes.size, opts)
                        }.getOrNull()
                    }
                    if (decoded != null) {
                        if (decoded.isMutable) {
                            bitmapPool[idx] = decoded
                        }
                        decoded.prepareToDraw()
                        val img = decoded.asImageBitmap()
                        withContext(Dispatchers.Main.immediate) {
                            latestBitmapRef.set(decoded)
                            currentImageState.value = img
                            if (!hasFrame) hasFrame = true
                            val sz = IntSize(decoded.width, decoded.height)
                            if (frameSize != sz) frameSize = sz
                            if (streamStatus != "live") streamStatus = "live"
                        }
                    }
                }
            }

            val watch = WorkbenchBrowserApi.watchStream(
                context = context,
                onStatus = { st -> streamStatus = st },
                onFrame = { bytes -> frameChannel.trySend(bytes) },
                onViewport = { vp -> viewport = vp },
                onControl = { ctl -> state = state.copy(control = ctl) },
                onTelemetry = { tel -> state = state.copy(telemetry = tel) },
                onResync = { scope.launch { refreshState() } },
                onError = { err -> message = err },
            )
            activeStreamRef.set(watch)
            watch.start()
            onDispose {
                activeStreamRef.compareAndSet(watch, null)
                watch.cancel()
                flingJob?.cancel()
                flingJob = null
                frameChannel.close()
                decodeJob.cancel()
                currentImageState.value = null
                latestBitmapRef.set(null)
                hasFrame = false
                frameSize = IntSize.Zero
            }
        }
    }

    fun submitUrl() {
        val raw = addressDraft.trim()
        if (raw.isEmpty() || opening) return
        haptics.tick()
        opening = true
        message = ""
        pickedElement = null
        lastAutoResizeKey = ""
        val asNewTab = pendingNewTab
        scope.launch {
            WorkbenchBrowserApi.openUrl(raw, newTab = asNewTab).fold(
                onSuccess = { finalUrl ->
                    pendingNewTab = false
                    addressDraft = finalUrl
                    refreshState()
                    delay(120)
                    sendViewportResize(force = true)
                },
                onFailure = { err ->
                    message = err.message ?: "打开页面失败"
                },
            )
            opening = false
        }
    }

    fun dispatchKey(keyName: String) {
        haptics.tick()
        activeStreamRef.get()?.sendInput(
            buildJsonObject {
                put("type", "key")
                put("key", keyName)
            },
        )
    }

    fun dispatchTypeText() {
        val txt = typeDraft
        if (txt.isEmpty()) return
        haptics.tick()
        activeStreamRef.get()?.sendInput(
            buildJsonObject {
                put("type", "type")
                put("text", txt)
            },
        )
        typeDraft = ""
    }

    val totalLogIssues = state.telemetry.consoleErrors + state.telemetry.networkFailed

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            dismissOnBackPress = true,
            dismissOnClickOutside = false,
        ),
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .background(colors.background)
                .imePadding(),
        ) {
            // Top bar: close + nav + address + new tab
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.card)
                    .padding(horizontal = 10.dp, vertical = 8.dp),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(32.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted)
                        .bouncyClickable(pressedScale = 0.92f, onClick = onDismiss),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_chevron_left),
                        contentDescription = "关闭浏览器",
                        tint = colors.foreground,
                        modifier = Modifier.size(18.dp),
                    )
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(30.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted.copy(alpha = 0.7f))
                        .bouncyClickable(enabled = hasLivePage, pressedScale = 0.90f) {
                            haptics.tick()
                            scope.launch {
                                WorkbenchBrowserApi.navigate("back", state.active?.id)
                                delay(220)
                                refreshState()
                            }
                        },
                ) {
                    Text("←", color = if (hasLivePage) colors.foreground else colors.extraMuted, fontSize = 14.sp)
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(30.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted.copy(alpha = 0.7f))
                        .bouncyClickable(enabled = hasLivePage, pressedScale = 0.90f) {
                            haptics.tick()
                            scope.launch {
                                WorkbenchBrowserApi.navigate("forward", state.active?.id)
                                delay(220)
                                refreshState()
                            }
                        },
                ) {
                    Text("→", color = if (hasLivePage) colors.foreground else colors.extraMuted, fontSize = 14.sp)
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(30.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.muted.copy(alpha = 0.7f))
                        .clickable(enabled = hasLivePage) {
                            haptics.tick()
                            scope.launch {
                                WorkbenchBrowserApi.navigate("reload", state.active?.id)
                                delay(220)
                                refreshState()
                            }
                        },
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_refresh_cw),
                        contentDescription = "刷新页面",
                        tint = if (hasLivePage) colors.foreground else colors.extraMuted,
                        modifier = Modifier.size(14.dp),
                    )
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .weight(1f)
                        .height(34.dp)
                        .clip(RoundedCornerShape(9.dp))
                        .background(colors.background)
                        .border(1.dp, colors.borderAccent, RoundedCornerShape(9.dp))
                        .padding(horizontal = 10.dp),
                ) {
                    BasicTextField(
                        value = addressDraft,
                        onValueChange = { addressDraft = it },
                        singleLine = true,
                        textStyle = TextStyle(
                            color = colors.foreground,
                            fontSize = 12.5.sp,
                            fontFamily = FontFamily.Monospace,
                        ),
                        cursorBrush = SolidColor(colors.brandBright),
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Go),
                        keyboardActions = KeyboardActions(onGo = { submitUrl() }),
                        modifier = Modifier.weight(1f),
                        decorationBox = { inner ->
                            Box(contentAlignment = Alignment.CenterStart) {
                                if (addressDraft.isEmpty()) {
                                    Text(
                                        text = if (pendingNewTab) "新标签页地址或 :3000" else "输入网址、:端口 或 /本地路径",
                                        color = colors.mutedForeground,
                                        fontSize = 12.sp,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                                inner()
                            }
                        },
                    )
                    Text(
                        text = if (opening) "…" else "前往",
                        color = colors.brandBright,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clickable(enabled = !opening && addressDraft.isNotBlank()) { submitUrl() }
                            .padding(start = 6.dp),
                    )
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(30.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(if (pendingNewTab) colors.brand.copy(alpha = 0.2f) else colors.muted)
                        .clickable {
                            haptics.tick()
                            pendingNewTab = !pendingNewTab
                            if (pendingNewTab) addressDraft = ""
                        },
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_plus),
                        contentDescription = "新标签页",
                        tint = if (pendingNewTab) colors.brandBright else colors.foreground,
                        modifier = Modifier.size(15.dp),
                    )
                }
            }

            // Tab strip
            if (state.tabs.isNotEmpty()) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(colors.card)
                        .horizontalScroll(rememberScrollState())
                        .padding(start = 10.dp, end = 10.dp, bottom = 6.dp),
                ) {
                    state.tabs.forEach { tab ->
                        val isCurrent = tab.id == state.active?.id
                        val hasErr = tab.consoleErrors > 0 || tab.networkFailed > 0
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(5.dp),
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .background(if (isCurrent) colors.brand.copy(alpha = 0.16f) else colors.muted.copy(alpha = 0.65f))
                                .border(
                                    1.dp,
                                    if (isCurrent) colors.brandBright.copy(alpha = 0.45f) else colors.border,
                                    RoundedCornerShape(8.dp),
                                )
                                .clickable {
                                    haptics.tick()
                                    pendingNewTab = false
                                    pickedElement = null
                                    lastAutoResizeKey = ""
                                    scope.launch {
                                        WorkbenchBrowserApi.activateTab(tab.id)
                                        refreshState()
                                    }
                                }
                                .padding(horizontal = 8.dp, vertical = 4.dp),
                        ) {
                            if (hasErr) {
                                Box(
                                    modifier = Modifier
                                        .size(6.dp)
                                        .clip(CircleShape)
                                        .background(colors.destructive),
                                )
                            }
                            Text(
                                text = tabShortLabel(tab),
                                color = if (isCurrent) colors.foreground else colors.mutedForeground,
                                fontSize = 11.5.sp,
                                fontWeight = if (isCurrent) FontWeight.Medium else FontWeight.Normal,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = "×",
                                color = colors.mutedForeground,
                                fontSize = 13.sp,
                                modifier = Modifier
                                    .clickable {
                                        haptics.tick()
                                        scope.launch {
                                            WorkbenchBrowserApi.closeTab(tab.id)
                                            refreshState()
                                        }
                                    }
                                    .padding(start = 2.dp),
                            )
                        }
                    }
                }
            }

            // Control & Tool strip
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.card)
                    .horizontalScroll(rememberScrollState())
                    .padding(start = 10.dp, end = 10.dp, bottom = 8.dp),
            ) {
                val isHuman = state.control.mode == "human"
                val isHumanReq = state.control.mode == "human_requested"
                val ctlColor = when {
                    isHumanReq -> colors.destructive
                    isHuman -> colors.statusOnline
                    else -> colors.brandBright
                }
                val ctlLabel = when {
                    isHumanReq -> "请求人工接管"
                    isHuman -> "人工接管中"
                    state.control.activeAction.isNotBlank() -> "Agent · ${browserActionLabel(state.control.activeAction)}"
                    else -> "Agent 协同"
                }
                BrowserToolPill(
                    label = if (isHuman) "$ctlLabel · 交还" else "$ctlLabel · 接管",
                    accent = ctlColor,
                    active = isHuman || isHumanReq || state.control.activeAction.isNotBlank(),
                    onClick = {
                        haptics.tick()
                        val nextMode = if (isHuman) "agent" else "human"
                        scope.launch {
                            WorkbenchBrowserApi.setControlMode(nextMode).onSuccess { updated ->
                                state = state.copy(control = updated)
                                message = if (nextMode == "human") "已接管浏览器，Agent 操作已暂停" else "已交还控制权给 Agent"
                            }
                        }
                    },
                )
                BrowserToolPill(
                    label = if (inspecting) "拾取中…" else if (pickMode) "取消拾取" else "拾取元素",
                    accent = colors.brandBright,
                    active = pickMode,
                    iconRes = R.drawable.ic_lucide_crosshair,
                    onClick = {
                        haptics.tick()
                        pickMode = !pickMode
                        if (!pickMode) pickedElement = null
                    },
                )
                BrowserToolPill(
                    label = if (totalLogIssues > 0) "日志 $totalLogIssues" else "日志",
                    accent = if (totalLogIssues > 0) colors.destructive else colors.foreground,
                    active = devtoolsPane != BrowserDevtoolsPane.None || totalLogIssues > 0,
                    iconRes = R.drawable.ic_lucide_terminal,
                    onClick = {
                        haptics.tick()
                        devtoolsPane = if (devtoolsPane == BrowserDevtoolsPane.None) {
                            BrowserDevtoolsPane.Console
                        } else {
                            BrowserDevtoolsPane.None
                        }
                    },
                )
                BrowserToolPill(
                    label = "键盘",
                    accent = colors.brandBright,
                    active = keyboardBarOpen,
                    onClick = {
                        haptics.tick()
                        keyboardBarOpen = !keyboardBarOpen
                    },
                )
                BrowserToolPill(
                    label = "视口:${viewportPreset.label}",
                    accent = colors.mutedForeground,
                    active = viewportPreset != BrowserViewportPreset.Auto,
                    onClick = {
                        haptics.tick()
                        val presets = BrowserViewportPreset.entries
                        viewportPreset = presets[(presets.indexOf(viewportPreset) + 1) % presets.size]
                        lastAutoResizeKey = ""
                        sendViewportResize(force = true)
                    },
                )
                BrowserToolPill(
                    label = if (capturingShot) "上传中…" else "发截图",
                    accent = colors.brandBright,
                    active = capturingShot,
                    iconRes = R.drawable.ic_lucide_camera,
                    enabled = hasLivePage && hasFrame && !capturingShot,
                    onClick = {
                        val rawBitmap = latestBitmapRef.get() ?: return@BrowserToolPill
                        val snapBitmap = runCatching {
                            rawBitmap.copy(Bitmap.Config.ARGB_8888, false)
                        }.getOrNull() ?: return@BrowserToolPill
                        haptics.tick()
                        capturingShot = true
                        scope.launch {
                            val encoded = withContext(Dispatchers.Default) {
                                runCatching {
                                    try {
                                        ByteArrayOutputStream().use { out ->
                                            snapBitmap.compress(Bitmap.CompressFormat.JPEG, 92, out)
                                            out.toByteArray()
                                        }
                                    } finally {
                                        snapBitmap.recycle()
                                    }
                                }
                            }
                            encoded.fold(
                                onSuccess = { jpegBytes ->
                                    runCatching {
                                        WorkbenchApi.uploadChatFile(
                                            "browser-${System.currentTimeMillis()}.jpg",
                                            "image/jpeg",
                                            jpegBytes,
                                        )
                                    }.fold(
                                        onSuccess = { uploaded ->
                                            haptics.confirm()
                                            val caption = "当前浏览器页面截图（${state.active?.url.orEmpty()}）："
                                            onInsertToChat(WorkbenchApi.composeAttachmentMessage(caption, listOf(uploaded)))
                                            capturingShot = false
                                            onDismiss()
                                        },
                                        onFailure = { err ->
                                            capturingShot = false
                                            message = err.message ?: "截图上传失败"
                                        },
                                    )
                                },
                                onFailure = { err ->
                                    capturingShot = false
                                    message = err.message ?: "截图编码失败"
                                },
                            )
                        }
                    },
                )
                BrowserToolPill(
                    label = browserPolicyLabel(state.policyMode),
                    accent = colors.mutedForeground,
                    active = state.policyMode != "auto",
                    onClick = {
                        haptics.tick()
                        val next = when (state.policyMode) {
                            "auto" -> "local_only"
                            "local_only" -> "read_only"
                            else -> "auto"
                        }
                        scope.launch {
                            WorkbenchBrowserApi.setPolicyMode(next).onSuccess { saved ->
                                state = state.copy(policyMode = saved)
                                message = "浏览器权限已切换为：${browserPolicyLabel(saved)}"
                            }
                        }
                    },
                )
            }

            if (state.control.mode == "human_requested" && state.control.reason.isNotBlank()) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(colors.destructive.copy(alpha = 0.14f))
                        .padding(horizontal = 12.dp, vertical = 6.dp),
                ) {
                    Text(
                        text = "Agent 请求人工协助：${state.control.reason}",
                        color = colors.destructive,
                        fontSize = 12.sp,
                        modifier = Modifier.weight(1f),
                    )
                    Text(
                        text = "立即接管",
                        color = colors.onBrand,
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .background(colors.destructive)
                            .clickable {
                                scope.launch {
                                    WorkbenchBrowserApi.setControlMode("human").onSuccess {
                                        state = state.copy(control = it)
                                    }
                                }
                            }
                            .padding(horizontal = 8.dp, vertical = 3.dp),
                    )
                }
            }

            if (message.isNotBlank()) {
                Text(
                    text = message,
                    color = colors.brandBright,
                    fontSize = 11.5.sp,
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(colors.brand.copy(alpha = 0.10f))
                        .padding(horizontal = 12.dp, vertical = 5.dp),
                )
            }

            // Main streamed viewport stage
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f)
                    .background(colors.codeBg)
                    .onSizeChanged { stageSizePx = it },
            ) {
                if (!hasLivePage) {
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                        modifier = Modifier.padding(24.dp),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_globe),
                            contentDescription = null,
                            tint = colors.brandBright,
                            modifier = Modifier.size(34.dp),
                        )
                        Text(
                            text = "共享工作台浏览器 (Chromium CDP)",
                            color = colors.foreground,
                            fontSize = 15.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Text(
                            text = "实时高清画面流，支持触控惯性滚动、元素拾取回传对话与 Console / Network 日志排查。",
                            color = colors.mutedForeground,
                            fontSize = 12.5.sp,
                            lineHeight = 18.sp,
                        )
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            BrowserToolPill(
                                label = "打开工作台 :3000",
                                accent = colors.brandBright,
                                active = true,
                                onClick = {
                                    addressDraft = "http://127.0.0.1:3000"
                                    submitUrl()
                                },
                            )
                            BrowserToolPill(
                                label = "查看健康接口",
                                accent = colors.foreground,
                                active = false,
                                onClick = {
                                    addressDraft = "http://127.0.0.1:8000/health"
                                    submitUrl()
                                },
                            )
                        }
                    }
                } else if (!hasFrame) {
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        CircularProgressIndicator(
                            color = colors.brandBright,
                            strokeWidth = 2.dp,
                            modifier = Modifier.size(22.dp),
                        )
                        Text(
                            text = if (streamStatus == "error") "流连接中断，正在重连…" else "正在连接实时画面流…",
                            color = colors.mutedForeground,
                            fontSize = 13.sp,
                        )
                        Text(
                            text = state.active?.url.orEmpty(),
                            color = colors.extraMuted,
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.padding(horizontal = 24.dp),
                        )
                    }
                } else {
                    val bmpW = frameSize.width.toFloat().coerceAtLeast(1f)
                    val bmpH = frameSize.height.toFloat().coerceAtLeast(1f)
                    val boxW = stageSizePx.width.toFloat().coerceAtLeast(1f)
                    val boxH = stageSizePx.height.toFloat().coerceAtLeast(1f)
                    val scale = min(boxW / bmpW, boxH / bmpH)
                    val drawW = bmpW * scale
                    val drawH = bmpH * scale
                    val offsetX = (boxW - drawW) / 2f
                    val offsetY = (boxH - drawH) / 2f

                    fun mapTouchToViewport(pos: Offset): Pair<Double, Double>? {
                        val relX = (pos.x - offsetX) / drawW
                        val relY = (pos.y - offsetY) / drawH
                        if (relX < 0f || relX > 1f || relY < 0f || relY > 1f) return null
                        val vpW = viewport.width.coerceAtLeast(1).toDouble()
                        val vpH = viewport.height.coerceAtLeast(1).toDouble()
                        return (relX * vpW) to (relY * vpH)
                    }

                    Box(
                        modifier = Modifier
                            .fillMaxSize()
                            .pointerInput(pickMode, viewport, stageSizePx, frameSize, state.active?.id) {
                                detectTapGestures(
                                    onPress = {
                                        flingJob?.cancel()
                                        flingJob = null
                                        tryAwaitRelease()
                                    },
                                    onTap = { pos ->
                                        val mapped = mapTouchToViewport(pos) ?: return@detectTapGestures
                                        val (vx, vy) = mapped
                                        haptics.tick()
                                        if (pickMode) {
                                            inspecting = true
                                            scope.launch {
                                                WorkbenchBrowserApi.inspectElement(vx, vy, state.active?.id).fold(
                                                    onSuccess = { el ->
                                                        pickedElement = el
                                                        pickMode = false
                                                    },
                                                    onFailure = { err ->
                                                        message = err.message ?: "拾取元素失败"
                                                    },
                                                )
                                                inspecting = false
                                            }
                                        } else {
                                            val ws = activeStreamRef.get() ?: return@detectTapGestures
                                            ws.sendInput(
                                                buildJsonObject {
                                                    put("type", "pointerdown")
                                                    put("x", vx)
                                                    put("y", vy)
                                                    put("button", "left")
                                                    put("buttons", 1)
                                                    put("click_count", 1)
                                                },
                                            )
                                            ws.sendInput(
                                                buildJsonObject {
                                                    put("type", "pointerup")
                                                    put("x", vx)
                                                    put("y", vy)
                                                    put("button", "left")
                                                    put("buttons", 0)
                                                    put("click_count", 1)
                                                },
                                            )
                                        }
                                    },
                                )
                            }
                            .pointerInput(pickMode, viewport, stageSizePx, frameSize) {
                                if (pickMode) return@pointerInput
                                val tracker = VelocityTracker()
                                var pendingDx = 0f
                                var pendingDy = 0f
                                var lastAnchor = Offset.Zero
                                var lastFlushMs = 0L

                                fun flushScroll(pos: Offset) {
                                    if (pendingDx == 0f && pendingDy == 0f) return
                                    val mapped = mapTouchToViewport(pos) ?: return
                                    val ws = activeStreamRef.get() ?: return
                                    val (deltaX, deltaY) = computeBrowserScrollStep(
                                        dragDxPx = pendingDx,
                                        dragDyPx = pendingDy,
                                        viewportHeight = viewport.height,
                                        drawHeightPx = drawH,
                                    )
                                    pendingDx = 0f
                                    pendingDy = 0f
                                    ws.sendInput(
                                        buildJsonObject {
                                            put("type", "scroll")
                                            put("x", mapped.first)
                                            put("y", mapped.second)
                                            put("deltaX", deltaX)
                                            put("deltaY", deltaY)
                                        },
                                    )
                                }

                                detectDragGestures(
                                    onDragStart = { startOffset ->
                                        flingJob?.cancel()
                                        flingJob = null
                                        tracker.resetTracking()
                                        pendingDx = 0f
                                        pendingDy = 0f
                                        lastAnchor = startOffset
                                        lastFlushMs = 0L
                                    },
                                    onDragCancel = {
                                        pendingDx = 0f
                                        pendingDy = 0f
                                        tracker.resetTracking()
                                    },
                                    onDragEnd = {
                                        flushScroll(lastAnchor)
                                        val velocity = tracker.calculateVelocity()
                                        tracker.resetTracking()
                                        var vx = velocity.x
                                        var vy = velocity.y
                                        if (hypot(vx, vy) > 180f) {
                                            val anchorMapped = mapTouchToViewport(lastAnchor)
                                            if (anchorMapped != null) {
                                                val (ax, ay) = anchorMapped
                                                flingJob = scope.launch {
                                                    var step = 0
                                                    val dtSec = 0.016f
                                                    while (step < 55 && hypot(vx, vy) >= 60f) {
                                                        delay(16L)
                                                        val ws = activeStreamRef.get() ?: break
                                                        val (deltaX, deltaY) = computeBrowserScrollStep(
                                                            dragDxPx = vx * dtSec,
                                                            dragDyPx = vy * dtSec,
                                                            viewportHeight = viewport.height,
                                                            drawHeightPx = drawH,
                                                        )
                                                        ws.sendInput(
                                                            buildJsonObject {
                                                                put("type", "scroll")
                                                                put("x", ax)
                                                                put("y", ay)
                                                                put("deltaX", deltaX)
                                                                put("deltaY", deltaY)
                                                            },
                                                        )
                                                        val decayed = decayBrowserFlingVelocity(vx, vy, dtSec)
                                                        vx = decayed.first
                                                        vy = decayed.second
                                                        step++
                                                    }
                                                }
                                            }
                                        }
                                    },
                                    onDrag = { change, dragAmount ->
                                        change.consume()
                                        tracker.addPosition(change.uptimeMillis, change.position)
                                        pendingDx += dragAmount.x
                                        pendingDy += dragAmount.y
                                        lastAnchor = change.position
                                        val nowMs = change.uptimeMillis
                                        if (lastFlushMs == 0L || nowMs - lastFlushMs >= 16L) {
                                            flushScroll(change.position)
                                            lastFlushMs = nowMs
                                        }
                                    },
                                )
                            },
                    ) {
                        BrowserLiveFrameCanvas(
                            imageState = currentImageState,
                            modifier = Modifier.fillMaxSize(),
                        )
                        // Highlight picked element bounding box on canvas
                        pickedElement?.let { el ->
                            if (el.rect.width > 0.0 && el.rect.height > 0.0 && viewport.width > 0 && viewport.height > 0) {
                                Canvas(modifier = Modifier.fillMaxSize()) {
                                    val rx = offsetX + (el.rect.x / viewport.width.toDouble()).toFloat() * drawW
                                    val ry = offsetY + (el.rect.y / viewport.height.toDouble()).toFloat() * drawH
                                    val rw = (el.rect.width / viewport.width.toDouble()).toFloat() * drawW
                                    val rh = (el.rect.height / viewport.height.toDouble()).toFloat() * drawH
                                    drawRect(
                                        color = colors.brandBright.copy(alpha = 0.22f),
                                        topLeft = Offset(rx, ry),
                                        size = Size(rw, rh),
                                    )
                                    drawRect(
                                        color = colors.brandBright,
                                        topLeft = Offset(rx, ry),
                                        size = Size(rw, rh),
                                        style = Stroke(width = 3f),
                                    )
                                }
                            }
                        }
                        if (pickMode) {
                            Text(
                                text = "点击画面中任意元素进行拾取",
                                color = colors.onBrand,
                                fontSize = 11.5.sp,
                                fontWeight = FontWeight.Medium,
                                modifier = Modifier
                                    .align(Alignment.TopCenter)
                                    .padding(top = 10.dp)
                                    .clip(RoundedCornerShape(999.dp))
                                    .background(colors.brand.copy(alpha = 0.92f))
                                    .padding(horizontal = 12.dp, vertical = 5.dp),
                            )
                        }
                    }
                }
            }

            // Picked Element inspector card
            AnimatedVisibility(
                visible = pickedElement != null,
                enter = expandVertically(tween(170)) + fadeIn(tween(150)),
                exit = shrinkVertically(tween(130)) + fadeOut(tween(100)),
            ) {
                pickedElement?.let { el ->
                    Column(
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .background(colors.card)
                            .border(1.dp, colors.brandBright.copy(alpha = 0.4f))
                            .padding(10.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text(
                                text = "<${el.tag}> ${el.selector}",
                                color = colors.foreground,
                                fontFamily = FontFamily.Monospace,
                                fontSize = 11.5.sp,
                                fontWeight = FontWeight.Medium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f),
                            )
                            Text(
                                text = "×",
                                color = colors.mutedForeground,
                                fontSize = 16.sp,
                                modifier = Modifier
                                    .clickable { pickedElement = null }
                                    .padding(horizontal = 4.dp),
                            )
                        }
                        if (el.text.isNotBlank()) {
                            Text(
                                text = el.text.take(120),
                                color = colors.mutedForeground,
                                fontSize = 11.5.sp,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                text = "${el.rect.width.toInt()}×${el.rect.height.toInt()}",
                                color = colors.extraMuted,
                                fontFamily = FontFamily.Monospace,
                                fontSize = 11.sp,
                            )
                            Spacer(Modifier.weight(1f))
                            BrowserToolPill(
                                label = if (copiedSelector) "已复制" else "复制 Selector",
                                accent = colors.foreground,
                                active = false,
                                onClick = {
                                    copyText(el.selector)
                                    copiedSelector = true
                                },
                            )
                            BrowserToolPill(
                                label = "插入对话",
                                accent = colors.brandBright,
                                active = true,
                                onClick = {
                                    haptics.confirm()
                                    onInsertToChat(formatInspectedElementContext(el))
                                    onDismiss()
                                },
                            )
                        }
                    }
                }
            }

            // Keyboard input bar
            AnimatedVisibility(
                visible = keyboardBarOpen && hasLivePage,
                enter = expandVertically(tween(170)) + fadeIn(tween(150)),
                exit = shrinkVertically(tween(130)) + fadeOut(tween(100)),
            ) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(colors.card)
                        .border(1.dp, colors.border)
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        BasicTextField(
                            value = typeDraft,
                            onValueChange = { typeDraft = it },
                            singleLine = true,
                            textStyle = TextStyle(color = colors.foreground, fontSize = 13.sp),
                            cursorBrush = SolidColor(colors.brandBright),
                            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
                            keyboardActions = KeyboardActions(onSend = { dispatchTypeText() }),
                            modifier = Modifier
                                .weight(1f)
                                .height(34.dp)
                                .clip(RoundedCornerShape(8.dp))
                                .background(colors.background)
                                .border(1.dp, colors.borderAccent, RoundedCornerShape(8.dp))
                                .padding(horizontal = 10.dp, vertical = 7.dp),
                            decorationBox = { inner ->
                                Box(contentAlignment = Alignment.CenterStart) {
                                    if (typeDraft.isEmpty()) {
                                        Text("输入文本发送到当前页面输入框", color = colors.mutedForeground, fontSize = 12.sp)
                                    }
                                    inner()
                                }
                            },
                        )
                        SmallButton(label = "输入", enabled = typeDraft.isNotEmpty()) {
                            dispatchTypeText()
                        }
                    }
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.horizontalScroll(rememberScrollState()),
                    ) {
                        listOf(
                            "Enter" to "enter",
                            "Backspace" to "backspace",
                            "Tab" to "tab",
                            "Esc" to "escape",
                            "↑" to "up",
                            "↓" to "down",
                        ).forEach { (label, keyName) ->
                            BrowserToolPill(
                                label = label,
                                accent = colors.foreground,
                                active = false,
                                onClick = { dispatchKey(keyName) },
                            )
                        }
                    }
                }
            }

            // DevTools Console / Network drawer
            AnimatedVisibility(
                visible = devtoolsPane != BrowserDevtoolsPane.None,
                enter = expandVertically(tween(180)) + fadeIn(tween(150)),
                exit = shrinkVertically(tween(140)) + fadeOut(tween(100)),
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 170.dp, max = 260.dp)
                        .background(colors.card)
                        .border(1.dp, colors.border),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 10.dp, vertical = 6.dp),
                    ) {
                        BrowserToolPill(
                            label = "Console (${logs.console.size})",
                            accent = if (logs.summary.consoleErrors > 0) colors.destructive else colors.brandBright,
                            active = devtoolsPane == BrowserDevtoolsPane.Console,
                            onClick = { devtoolsPane = BrowserDevtoolsPane.Console },
                        )
                        BrowserToolPill(
                            label = "Network (${logs.network.size})",
                            accent = if (logs.summary.networkFailed > 0) colors.destructive else colors.brandBright,
                            active = devtoolsPane == BrowserDevtoolsPane.Network,
                            onClick = { devtoolsPane = BrowserDevtoolsPane.Network },
                        )
                        Spacer(Modifier.weight(1f))
                        BrowserToolPill(
                            label = "清空",
                            accent = colors.mutedForeground,
                            active = false,
                            onClick = { scope.launch { refreshLogs(clear = true) } },
                        )
                        BrowserToolPill(
                            label = "发给助手排查",
                            accent = colors.brandBright,
                            active = true,
                            onClick = {
                                haptics.confirm()
                                onInsertToChat(formatBrowserLogsForAgent(logs, state.active?.url.orEmpty()))
                                onDismiss()
                            },
                        )
                    }
                    if (logsLoading && logs.console.isEmpty() && logs.network.isEmpty()) {
                        Text(
                            text = "读取日志中…",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                            modifier = Modifier.padding(12.dp),
                        )
                    } else if (devtoolsPane == BrowserDevtoolsPane.Console) {
                        LazyColumn(
                            modifier = Modifier
                                .fillMaxWidth()
                                .weight(1f)
                                .padding(horizontal = 10.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            if (logs.console.isEmpty()) {
                                item {
                                    Text("暂无 Console 日志", color = colors.mutedForeground, fontSize = 12.sp, modifier = Modifier.padding(vertical = 10.dp))
                                }
                            } else {
                                items(logs.console.asReversed()) { row ->
                                    val lvlColor = when (row.level.lowercase(Locale.ROOT)) {
                                        "error", "exception" -> colors.destructive
                                        "warning", "warn" -> colors.statusRunning
                                        else -> colors.mutedForeground
                                    }
                                    Row(
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(6.dp))
                                            .background(colors.background)
                                            .padding(horizontal = 8.dp, vertical = 5.dp),
                                    ) {
                                        Text(
                                            text = row.level.uppercase(Locale.ROOT).take(4),
                                            color = lvlColor,
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 10.sp,
                                            fontWeight = FontWeight.SemiBold,
                                        )
                                        Text(
                                            text = row.text,
                                            color = colors.foreground,
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 11.sp,
                                            maxLines = 3,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.weight(1f),
                                        )
                                    }
                                }
                            }
                        }
                    } else {
                        LazyColumn(
                            modifier = Modifier
                                .fillMaxWidth()
                                .weight(1f)
                                .padding(horizontal = 10.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            if (logs.network.isEmpty()) {
                                item {
                                    Text("暂无 Network 请求", color = colors.mutedForeground, fontSize = 12.sp, modifier = Modifier.padding(vertical = 10.dp))
                                }
                            } else {
                                items(logs.network.asReversed()) { row ->
                                    val bad = row.failed || (row.status != null && row.status >= 400)
                                    val statusColor = if (bad) colors.destructive else colors.statusOnline
                                    Row(
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(6.dp))
                                            .background(colors.background)
                                            .padding(horizontal = 8.dp, vertical = 5.dp),
                                    ) {
                                        Text(
                                            text = row.status?.toString() ?: if (row.failed) "ERR" else "…",
                                            color = statusColor,
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 10.5.sp,
                                            fontWeight = FontWeight.SemiBold,
                                        )
                                        Text(
                                            text = row.method,
                                            color = colors.mutedForeground,
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 10.sp,
                                        )
                                        Text(
                                            text = row.url,
                                            color = colors.foreground,
                                            fontFamily = FontFamily.Monospace,
                                            fontSize = 11.sp,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.weight(1f),
                                        )
                                        row.durationMs?.let { dur ->
                                            Text(
                                                text = "${dur.roundToInt()}ms",
                                                color = colors.extraMuted,
                                                fontFamily = FontFamily.Monospace,
                                                fontSize = 10.sp,
                                            )
                                        }
                                    }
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
private fun BrowserLiveFrameCanvas(
    imageState: State<ImageBitmap?>,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        val img = imageState.value ?: return@Canvas
        val bmpW = img.width.toFloat().coerceAtLeast(1f)
        val bmpH = img.height.toFloat().coerceAtLeast(1f)
        val boxW = size.width.coerceAtLeast(1f)
        val boxH = size.height.coerceAtLeast(1f)
        val scale = min(boxW / bmpW, boxH / bmpH)
        val drawW = (bmpW * scale).roundToInt().coerceAtLeast(1)
        val drawH = (bmpH * scale).roundToInt().coerceAtLeast(1)
        val offX = ((boxW - drawW) / 2f).roundToInt()
        val offY = ((boxH - drawH) / 2f).roundToInt()
        drawImage(
            image = img,
            dstOffset = IntOffset(offX, offY),
            dstSize = IntSize(drawW, drawH),
            filterQuality = FilterQuality.High,
        )
    }
}

@Composable
private fun BrowserToolPill(
    label: String,
    accent: Color,
    active: Boolean,
    iconRes: Int? = null,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        modifier = Modifier
            .clip(RoundedCornerShape(8.dp))
            .background(if (active) accent.copy(alpha = 0.16f) else colors.muted.copy(alpha = 0.72f))
            .border(
                1.dp,
                if (active) accent.copy(alpha = 0.45f) else colors.border,
                RoundedCornerShape(8.dp),
            )
            .bouncyClickable(enabled = enabled, pressedScale = 0.94f, onClick = onClick)
            .padding(horizontal = 8.dp, vertical = 4.dp),
    ) {
        if (iconRes != null) {
            Icon(
                painter = painterResource(iconRes),
                contentDescription = null,
                tint = when {
                    !enabled -> colors.extraMuted
                    active -> accent
                    else -> colors.foreground
                },
                modifier = Modifier.size(12.5.dp),
            )
        }
        Text(
            text = label,
            color = when {
                !enabled -> colors.extraMuted
                active -> accent
                else -> colors.foreground
            },
            fontSize = 11.5.sp,
            fontWeight = if (active) FontWeight.Medium else FontWeight.Normal,
            maxLines = 1,
        )
    }
}
