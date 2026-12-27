package ai.astmora.workbench.launcher

import android.content.Context
import android.graphics.Rect
import android.view.View
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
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
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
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
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Shadow
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import ai.astmora.workbench.R

/**
 * Flagship iOS 18 / OriginOS 5 style Frosted Glass 2×2 Mini-Grid Folder Tile
 * with aggregated unread badge count, spring press feel, and free long-press drag-to-reorder/dissolve.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun HomeFolderIconTile(
    context: Context,
    folder: LauncherFolderEntry,
    appsByPackage: Map<String, LauncherAppEntry>,
    badgeCounts: Map<String, Int>,
    badgeStyle: LauncherBadgeStyle = LauncherBadgeStyle.Count,
    showLabel: Boolean = true,
    iconSize: Dp = 55.dp,
    isBeingDragged: Boolean = false,
    isDropTargetHighlighted: Boolean = false,
    dragEnabled: Boolean = false,
    modifier: Modifier = Modifier,
    onOpen: (LauncherFolderEntry) -> Unit,
    onLongPress: (LauncherFolderEntry) -> Unit,
    onDragStart: ((LauncherFolderEntry) -> Unit)? = null,
    onDragMove: (() -> Unit)? = null,
    onDragEnd: (() -> Unit)? = null,
    onDragCancel: (() -> Unit)? = null,
) {
    val haptics = LocalHapticFeedback.current
    val dragStartSlopPx = with(LocalDensity.current) { 10.dp.toPx() }
    val previewApps = remember(folder.packages, appsByPackage) {
        folder.packages.mapNotNull { appsByPackage[it] }.take(4)
    }
    val totalBadges = remember(folder.packages, badgeCounts) {
        folder.packages.sumOf { badgeCounts[it] ?: 0 }
    }
    val tileShape = remember { RoundedCornerShape(percent = 24) }
    val labelShadow = remember { Shadow(color = Color(0x96000000), offset = Offset(0f, 1.5f), blurRadius = 8f) }

    var pressed by remember { mutableStateOf(false) }
    var longPressArmed by remember { mutableStateOf(false) }
    val currentFolder by rememberUpdatedState(folder)
    val currentOnOpen by rememberUpdatedState(onOpen)
    val currentOnLongPress by rememberUpdatedState(onLongPress)
    val currentOnDragStart by rememberUpdatedState(onDragStart)
    val currentOnDragMove by rememberUpdatedState(onDragMove)
    val currentOnDragEnd by rememberUpdatedState(onDragEnd)
    val currentOnDragCancel by rememberUpdatedState(onDragCancel)

    val scaleState = animateFloatAsState(
        targetValue = when {
            isBeingDragged -> 0.90f
            isDropTargetHighlighted -> 1.09f
            longPressArmed -> 1.07f
            pressed -> 0.88f
            else -> 1f
        },
        animationSpec = spring(dampingRatio = 0.62f, stiffness = 500f),
        label = "folderScale",
    )
    val alphaState = animateFloatAsState(
        targetValue = if (isBeingDragged) 0.24f else 1f,
        animationSpec = spring(stiffness = 460f),
        label = "folderAlpha",
    )

    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = modifier
            .graphicsLayer {
                val s = scaleState.value
                scaleX = s
                scaleY = s
                alpha = alphaState.value
            }
            .pointerInput(folder.id, dragEnabled) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    val pointerId = down.id
                    val downPos = down.position
                    val touchSlop = viewConfiguration.touchSlop
                    pressed = true
                    longPressArmed = false
                    var dragStarted = false
                    try {
                        var phase1Ended = false
                        var tapCompleted = false
                        val longPressReached = withTimeoutOrNull(300L) {
                            while (true) {
                                val ev = awaitPointerEvent(PointerEventPass.Main)
                                val ch = ev.changes.firstOrNull { it.id == pointerId } ?: break
                                if (ch.isConsumed) {
                                    phase1Ended = true
                                    break
                                }
                                if (!ch.pressed) {
                                    ch.consume()
                                    tapCompleted = true
                                    phase1Ended = true
                                    break
                                }
                                if ((ch.position - downPos).getDistance() > touchSlop) {
                                    phase1Ended = true
                                    break
                                }
                            }
                            Unit
                        } == null

                        if (tapCompleted) {
                            pressed = false
                            haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            currentOnOpen(currentFolder)
                            return@awaitEachGesture
                        }
                        if (phase1Ended || !longPressReached) {
                            pressed = false
                            return@awaitEachGesture
                        }

                        haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                        if (!dragEnabled || currentOnDragStart == null) {
                            pressed = false
                            currentOnLongPress(currentFolder)
                            while (true) {
                                val ev = awaitPointerEvent(PointerEventPass.Main)
                                val ch = ev.changes.firstOrNull { it.id == pointerId } ?: break
                                ch.consume()
                                if (!ch.pressed) break
                            }
                            return@awaitEachGesture
                        }

                        longPressArmed = true
                        var anchorAfterHold: Offset? = null
                        while (true) {
                            val ev = awaitPointerEvent(PointerEventPass.Main)
                            val ch = ev.changes.firstOrNull { it.id == pointerId } ?: break
                            ch.consume()
                            if (!ch.pressed) {
                                pressed = false
                                longPressArmed = false
                                currentOnLongPress(currentFolder)
                                return@awaitEachGesture
                            }
                            val anchor = anchorAfterHold ?: ch.position.also { anchorAfterHold = it }
                            if ((ch.position - anchor).getDistance() >= dragStartSlopPx ||
                                (ch.position - downPos).getDistance() >= dragStartSlopPx
                            ) {
                                pressed = false
                                longPressArmed = false
                                dragStarted = true
                                currentOnDragStart?.invoke(currentFolder)
                                break
                            }
                        }

                        if (!dragStarted) return@awaitEachGesture

                        while (true) {
                            val ev = awaitPointerEvent(PointerEventPass.Main)
                            val ch = ev.changes.firstOrNull { it.id == pointerId } ?: break
                            ch.consume()
                            if (!ch.pressed) {
                                dragStarted = false
                                currentOnDragEnd?.invoke()
                                break
                            }
                            currentOnDragMove?.invoke()
                        }
                        if (dragStarted) {
                            dragStarted = false
                            currentOnDragCancel?.invoke()
                        }
                    } finally {
                        pressed = false
                        longPressArmed = false
                        if (dragStarted) {
                            currentOnDragCancel?.invoke()
                        }
                    }
                }
            },
    ) {
        val miniSize = if (iconSize <= 50.dp) 16.dp else 19.dp
        Box(modifier = Modifier.size(iconSize)) {
            Column(
                verticalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterVertically),
                horizontalAlignment = Alignment.CenterHorizontally,
                modifier = Modifier
                    .fillMaxSize()
                    .clip(tileShape)
                    .background(if (isDropTargetHighlighted) Color(0x68173652) else Color(0x52121826))
                    .border(
                        if (isDropTargetHighlighted) 1.5.dp else 0.7.dp,
                        if (isDropTargetHighlighted) {
                            Brush.verticalGradient(listOf(Color(0xFF7DD3FC), Color(0xCC38BDF8)))
                        } else {
                            Brush.verticalGradient(listOf(Color(0x4AFFFFFF), Color(0x18FFFFFF)))
                        },
                        tileShape,
                    )
                    .padding(6.dp),
            ) {
                for (row in 0..1) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterHorizontally),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        for (col in 0..1) {
                            val idx = row * 2 + col
                            val app = previewApps.getOrNull(idx)
                            if (app != null) {
                                FolderMiniIcon(context = context, entry = app, size = miniSize)
                            } else {
                                Spacer(modifier = Modifier.size(miniSize))
                            }
                        }
                    }
                }
            }

            if (totalBadges > 0 && badgeStyle != LauncherBadgeStyle.Hidden) {
                if (badgeStyle == LauncherBadgeStyle.Dot) {
                    Box(
                        modifier = Modifier
                            .align(Alignment.TopEnd)
                            .offset(x = 2.dp, y = (-2).dp)
                            .size(10.dp)
                            .clip(CircleShape)
                            .background(Color(0xFFEF4444))
                            .border(1.2.dp, Color(0xCC0A0F18), CircleShape),
                    )
                } else {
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
                            text = if (totalBadges > 99) "99+" else totalBadges.toString(),
                            color = Color.White,
                            fontSize = 9.5.sp,
                            fontWeight = FontWeight.Bold,
                            lineHeight = 10.sp,
                        )
                    }
                }
            }
        }

        if (showLabel) {
            Text(
                text = folder.name,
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

@Composable
private fun FolderMiniIcon(
    context: Context,
    entry: LauncherAppEntry,
    size: Dp,
) {
    var icon by remember(entry.packageName) {
        mutableStateOf(LauncherAppRepository.getCachedAppIcon(entry.packageName))
    }
    LaunchedEffect(entry.packageName) {
        if (icon == null) {
            icon = LauncherAppRepository.loadAppIcon(context, entry.packageName)
        }
    }
    val shape = RoundedCornerShape(percent = 24)
    val bmp = icon
    if (bmp != null) {
        Image(
            bitmap = bmp,
            contentDescription = entry.label,
            contentScale = ContentScale.Crop,
            modifier = Modifier
                .size(size)
                .clip(shape),
        )
    } else {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(size)
                .clip(shape)
                .background(Color(0x28FFFFFF)),
        ) {
            Text(entry.label.take(1), color = Color.White, fontSize = 9.sp)
        }
    }
}

/**
 * Centered Frosted Liquid Glass Expanded Folder Overlay:
 * Inline rename, 3-column retina app launch, add apps picker, remove/dissolve.
 */
@Composable
internal fun LauncherFolderExpandedOverlay(
    context: Context,
    folder: LauncherFolderEntry,
    allApps: List<LauncherAppEntry>,
    badgeCounts: Map<String, Int>,
    glass: LauncherGlassPalette,
    onDismiss: () -> Unit,
    onRename: (String) -> Unit,
    onLaunchApp: (LauncherAppEntry, View, Rect?) -> Unit,
    onAddApp: (String) -> Unit,
    onRemoveApp: (String) -> Unit,
    onDissolveFolder: () -> Unit,
) {
    val byPkg = remember(allApps) { allApps.associateBy { it.packageName } }
    val folderApps = remember(folder.packages, byPkg) {
        folder.packages.mapNotNull { byPkg[it] }
    }
    var editingName by remember(folder.id) { mutableStateOf(false) }
    var draftName by remember(folder.id, folder.name) { mutableStateOf(folder.name) }
    var pickingApps by remember(folder.id) { mutableStateOf(false) }
    var pickerQuery by remember(folder.id) { mutableStateOf("") }

    val cardShape = RoundedCornerShape(30.dp)
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0x8A050811))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onDismiss,
            )
            .padding(horizontal = 22.dp, vertical = 48.dp),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(16.dp),
            modifier = Modifier
                .fillMaxWidth()
                .clip(cardShape)
                .background(Color(0xEB0E1526))
                .border(
                    0.8.dp,
                    Brush.verticalGradient(listOf(Color(0x4AFFFFFF), Color(0x16FFFFFF))),
                    cardShape,
                )
                .clickable(enabled = false) {}
                .padding(horizontal = 20.dp, vertical = 20.dp),
        ) {
            // Header: Inline Renameable Title + Add / Dissolve Controls
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                if (editingName) {
                    val inputShape = RoundedCornerShape(12.dp)
                    Box(
                        contentAlignment = Alignment.CenterStart,
                        modifier = Modifier
                            .weight(1f)
                            .height(36.dp)
                            .clip(inputShape)
                            .background(Color(0x1EFFFFFF))
                            .border(0.7.dp, glass.accent.copy(alpha = 0.7f), inputShape)
                            .padding(horizontal = 10.dp),
                    ) {
                        BasicTextField(
                            value = draftName,
                            onValueChange = { draftName = it.take(12) },
                            singleLine = true,
                            textStyle = TextStyle(color = Color.White, fontSize = 15.sp, fontWeight = FontWeight.SemiBold),
                            cursorBrush = SolidColor(Color(0xFF7DD3FC)),
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }
                    GlassActionPill(label = "保存", accent = glass.accent) {
                        if (draftName.isNotBlank()) onRename(draftName.trim())
                        editingName = false
                    }
                } else {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .weight(1f)
                            .clickable { editingName = true },
                    ) {
                        Text(
                            text = folder.name,
                            color = Color.White,
                            fontSize = 19.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_pencil),
                            contentDescription = "重命名",
                            tint = Color(0x80FFFFFF),
                            modifier = Modifier.size(14.dp),
                        )
                    }
                    GlassActionPill(
                        label = if (pickingApps) "完成" else "+ 添加",
                        accent = if (pickingApps) glass.accent else null,
                    ) {
                        pickingApps = !pickingApps
                        pickerQuery = ""
                    }
                }
            }

            if (pickingApps) {
                // Inline App Picker for Folder
                val candidates = remember(allApps, pickerQuery) {
                    LauncherAppRepository.filterApps(allApps, pickerQuery)
                }
                val searchShape = CircleShape
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(38.dp)
                        .clip(searchShape)
                        .background(Color(0x18FFFFFF))
                        .border(0.55.dp, Color(0x28FFFFFF), searchShape)
                        .padding(horizontal = 12.dp),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_search),
                        contentDescription = null,
                        tint = Color(0x88FFFFFF),
                        modifier = Modifier.size(14.dp),
                    )
                    Box(modifier = Modifier.weight(1f)) {
                        if (pickerQuery.isEmpty()) {
                            Text("搜索并勾选要放进文件夹的应用", color = Color(0x70FFFFFF), fontSize = 12.sp)
                        }
                        BasicTextField(
                            value = pickerQuery,
                            onValueChange = { pickerQuery = it },
                            singleLine = true,
                            textStyle = TextStyle(color = Color.White, fontSize = 13.sp),
                            cursorBrush = SolidColor(Color.White),
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }
                }

                LazyVerticalGrid(
                    columns = GridCells.Fixed(3),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(max = 320.dp),
                ) {
                    items(candidates, key = { it.packageName }) { app ->
                        val inFolder = folder.packages.contains(app.packageName)
                        Column(
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(5.dp),
                            modifier = Modifier
                                .clip(RoundedCornerShape(16.dp))
                                .background(if (inFolder) Color(0x2838BDF8) else Color(0x10FFFFFF))
                                .border(
                                    0.7.dp,
                                    if (inFolder) Color(0x8838BDF8) else Color(0x18FFFFFF),
                                    RoundedCornerShape(16.dp),
                                )
                                .clickable {
                                    if (inFolder) onRemoveApp(app.packageName) else onAddApp(app.packageName)
                                }
                                .padding(vertical = 8.dp, horizontal = 4.dp),
                        ) {
                            HomeAppIconTile(
                                context = context,
                                entry = app,
                                showLabel = true,
                                iconSize = 44.dp,
                            )
                            Text(
                                text = if (inFolder) "✓ 已加入" else "+ 加入",
                                color = if (inFolder) Color(0xFF7DD3FC) else Color(0x80FFFFFF),
                                fontSize = 10.sp,
                                fontWeight = FontWeight.Medium,
                            )
                        }
                    }
                }
            } else {
                // Standard 3-Column App Grid inside Expanded Folder
                LazyVerticalGrid(
                    columns = GridCells.Fixed(3),
                    verticalArrangement = Arrangement.spacedBy(18.dp),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(max = 340.dp),
                ) {
                    items(folderApps, key = { it.packageName }) { app ->
                        InteractiveAppIconTile(
                            context = context,
                            entry = app,
                            showLabel = true,
                            iconSize = 54.dp,
                            floatingOnWallpaper = false,
                            badgeCount = badgeCounts[app.packageName] ?: 0,
                            onLaunch = { entry, anchor, bounds ->
                                onDismiss()
                                onLaunchApp(entry, anchor, bounds)
                            },
                            onLongPress = { entry ->
                                onRemoveApp(entry.packageName)
                            },
                        )
                    }
                }

                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = "长按图标可移出文件夹",
                        color = Color(0x6EFFFFFF),
                        fontSize = 11.sp,
                    )
                    Text(
                        text = "解散文件夹",
                        color = Color(0xFFFCA5A5),
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clickable {
                                onDissolveFolder()
                                onDismiss()
                            }
                            .padding(horizontal = 6.dp, vertical = 4.dp),
                    )
                }
            }
        }
    }
}

/**
 * Sheet to add an app into an existing folder or create a new folder with 1-tap category presets.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun LauncherAddToFolderSheet(
    app: LauncherAppEntry?,
    folders: List<LauncherFolderEntry>,
    allApps: List<LauncherAppEntry>,
    glass: LauncherGlassPalette,
    onDismiss: () -> Unit,
    onAddToExisting: (folderId: String, pkg: String) -> Unit,
    onCreateNew: (name: String, packages: List<String>) -> Unit,
) {
    var newName by remember { mutableStateOf("") }
    val presets = remember { listOf("效率工具", "社交沟通", "影音娱乐", "出行生活", "系统设置") }
    val sheetShape = RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp)

    Box(
        contentAlignment = Alignment.BottomCenter,
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0x70000000))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onDismiss,
            ),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .clip(sheetShape)
                .background(glass.sheetSurface)
                .border(0.85.dp, glass.rimBrush, sheetShape)
                .clickable(enabled = false) {}
                .navigationBarsPadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 18.dp, vertical = 16.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = if (app != null) "将「${app.label}」放入文件夹" else "新建桌面文件夹",
                        color = Color.White,
                        fontSize = 16.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "整理高频应用，支持角标汇总与随时重命名",
                        color = Color(0x99CBD5E1),
                        fontSize = 11.5.sp,
                    )
                }
                GlassActionPill(label = "关闭") { onDismiss() }
            }

            if (app != null && folders.isNotEmpty()) {
                Text("放入已有文件夹", color = Color(0xCCFFFFFF), fontSize = 12.sp, fontWeight = FontWeight.Medium)
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    folders.forEach { f ->
                        val alreadyIn = f.packages.contains(app.packageName)
                        Box(
                            modifier = Modifier
                                .clip(CircleShape)
                                .background(if (alreadyIn) Color(0x3038BDF8) else Color(0x1CFFFFFF))
                                .border(
                                    0.65.dp,
                                    if (alreadyIn) Color(0x8838BDF8) else Color(0x2EFFFFFF),
                                    CircleShape,
                                )
                                .clickable {
                                    onAddToExisting(f.id, app.packageName)
                                    onDismiss()
                                }
                                .padding(horizontal = 14.dp, vertical = 8.dp),
                        ) {
                            Text(
                                text = "${f.name} (${f.packages.size})",
                                color = Color.White,
                                fontSize = 12.5.sp,
                                fontWeight = FontWeight.Medium,
                            )
                        }
                    }
                }
            }

            Text("新建文件夹", color = Color(0xCCFFFFFF), fontSize = 12.sp, fontWeight = FontWeight.Medium)
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                presets.forEach { preset ->
                    Box(
                        modifier = Modifier
                            .clip(CircleShape)
                            .background(Color(0x18FFFFFF))
                            .border(0.55.dp, Color(0x28FFFFFF), CircleShape)
                            .clickable { newName = preset }
                            .padding(horizontal = 12.dp, vertical = 6.dp),
                    ) {
                        Text(preset, color = Color(0xE8FFFFFF), fontSize = 12.sp)
                    }
                }
            }

            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                val inputShape = RoundedCornerShape(14.dp)
                Box(
                    contentAlignment = Alignment.CenterStart,
                    modifier = Modifier
                        .weight(1f)
                        .height(42.dp)
                        .clip(inputShape)
                        .background(Color(0x18FFFFFF))
                        .border(0.6.dp, Color(0x2EFFFFFF), inputShape)
                        .padding(horizontal = 12.dp),
                ) {
                    if (newName.isEmpty()) {
                        Text("输入文件夹名称（如：效率）", color = Color(0x6EFFFFFF), fontSize = 12.5.sp)
                    }
                    BasicTextField(
                        value = newName,
                        onValueChange = { newName = it.take(12) },
                        singleLine = true,
                        textStyle = TextStyle(color = Color.White, fontSize = 13.5.sp),
                        cursorBrush = SolidColor(Color(0xFF7DD3FC)),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
                val canCreate = newName.isNotBlank() && (app != null || allApps.isNotEmpty())
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(42.dp)
                        .clip(CircleShape)
                        .background(if (canCreate) Color(0xFFF8FAFC) else Color(0x24FFFFFF))
                        .clickable(enabled = canCreate) {
                            val seed = if (app != null) {
                                listOf(app.packageName)
                            } else {
                                allApps.take(4).map { it.packageName }
                            }
                            onCreateNew(newName.trim(), seed)
                            onDismiss()
                        }
                        .padding(horizontal = 18.dp),
                ) {
                    Text(
                        text = "创建",
                        color = if (canCreate) Color(0xFF0A0F1C) else Color(0x70FFFFFF),
                        fontSize = 13.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }
        }
    }
}
