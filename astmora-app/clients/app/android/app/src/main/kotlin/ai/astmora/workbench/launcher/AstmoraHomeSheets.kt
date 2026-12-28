package ai.astmora.workbench.launcher

import android.app.Activity
import android.appwidget.AppWidgetProviderInfo
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.Rect
import android.view.View
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.DrawableRes
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.Velocity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import ai.astmora.workbench.AstmoraAccessibilityService
import ai.astmora.workbench.MainActivity
import ai.astmora.workbench.R

internal enum class AppDrawerTab(val label: String, val category: LauncherAppCategory? = null) {
    All("全部"),
    Recent("最近"),
    Social("社交", LauncherAppCategory.Social),
    Work("办公", LauncherAppCategory.Work),
    Media("影音", LauncherAppCategory.Media),
    Life("生活", LauncherAppCategory.Life),
    Tools("工具", LauncherAppCategory.Tools),
    Pinned("已固定"),
}

internal fun buildDrawerLetterIndexMap(apps: List<LauncherAppEntry>): Map<String, Int> {
    val map = LinkedHashMap<String, Int>(27)
    apps.forEachIndexed { idx, app ->
        val letter = ChinesePinyinIndex.sectionLetter(app.label)
        if (!map.containsKey(letter)) {
            map[letter] = idx
        }
    }
    return map
}

@OptIn(ExperimentalFoundationApi::class, ExperimentalLayoutApi::class)
@Composable
internal fun LauncherAppDrawerOverlay(
    context: Context,
    apps: List<LauncherAppEntry>,
    skills: List<LauncherSkill> = emptyList(),
    pinnedDockPackages: List<String>,
    pinnedHomePackages: List<String>,
    recentPackages: List<String>,
    hiddenPackages: Set<String>,
    glass: LauncherGlassPalette,
    query: String,
    autoFocusSearch: Boolean = false,
    onAutoFocusConsumed: () -> Unit = {},
    draggingPackage: String? = null,
    onQueryChange: (String) -> Unit,
    onDragDeltaPx: (Float) -> Unit = {},
    onDragRelease: (Float) -> Unit = {},
    onDismiss: () -> Unit,
    onLaunchApp: (LauncherAppEntry, View, Rect?) -> Unit,
    onLongPressApp: (LauncherAppEntry, Rect?) -> Unit,
    onStartDragAppToHome: ((LauncherAppEntry) -> Unit)? = null,
    onDragMoveAppToHome: (() -> Unit)? = null,
    onEndDragAppToHome: (() -> Unit)? = null,
    onCancelDragAppToHome: (() -> Unit)? = null,
    onRunCommand: (String) -> Unit = {},
    onOpenCustomize: () -> Unit,
) {
    val gridState = rememberLazyGridState()
    val scope = rememberCoroutineScope()
    val haptics = LocalHapticFeedback.current
    val rootView = LocalView.current
    val searchFocusRequester = remember { FocusRequester() }
    var activeTab by remember { mutableStateOf(AppDrawerTab.All) }
    var scrubbingLetter by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(autoFocusSearch) {
        if (autoFocusSearch) {
            runCatching { searchFocusRequester.requestFocus() }
            onAutoFocusConsumed()
        }
    }

    val visibleApps = remember(apps, query, activeTab, pinnedDockPackages, pinnedHomePackages, recentPackages, hiddenPackages) {
        val sorted = if (activeTab == AppDrawerTab.All && query.isBlank()) {
            // Alphabetical Pinyin section order when browsing All so A–Z scrubber lands predictably!
            apps.sortedWith(
                compareBy<LauncherAppEntry> {
                    val sec = ChinesePinyinIndex.sectionLetter(it.label)
                    if (sec == "#") "ZZ" else sec
                }.thenBy { ChinesePinyinIndex.initialsOf(it.label) }
                    .thenBy { it.label.lowercase() },
            )
        } else {
            LauncherAppRepository.sortAppsWithRecents(apps, recentPackages, pinnedDockPackages)
        }
        val filtered = LauncherAppRepository.filterApps(sorted, query, hiddenPackages)
        when (activeTab) {
            AppDrawerTab.All -> filtered
            AppDrawerTab.Recent -> {
                val recentSet = recentPackages.toSet()
                filtered.filter { recentSet.contains(it.packageName) }
            }
            AppDrawerTab.Pinned -> {
                val pinSet = pinnedDockPackages.toSet() + pinnedHomePackages.toSet()
                filtered.filter { pinSet.contains(it.packageName) }
            }
            else -> {
                val cat = activeTab.category
                if (cat == null) filtered else filtered.filter { LauncherAppClassifier.classify(it) == cat }
            }
        }
    }
    val letterIndexMap = remember(visibleApps, activeTab, query) {
        if (activeTab == AppDrawerTab.All && query.isBlank()) {
            buildDrawerLetterIndexMap(visibleApps)
        } else {
            emptyMap()
        }
    }
    val railLetters = remember(letterIndexMap) { letterIndexMap.keys.toList() }

    // Real 1:1 finger-tracked pull-down when scrolled to top of App Drawer
    val drawerNestedScroll = remember(gridState) {
        object : NestedScrollConnection {
            private var pullingDown = false

            override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
                if (source != NestedScrollSource.UserInput) return Offset.Zero
                val atTop = gridState.firstVisibleItemIndex == 0 && gridState.firstVisibleItemScrollOffset == 0
                if (pullingDown || (atTop && available.y > 0.5f)) {
                    pullingDown = true
                    onDragDeltaPx(available.y)
                    return Offset(0f, available.y)
                }
                return Offset.Zero
            }

            override fun onPostScroll(
                consumed: Offset,
                available: Offset,
                source: NestedScrollSource,
            ): Offset {
                if (source == NestedScrollSource.UserInput && available.y > 0.5f) {
                    pullingDown = true
                    onDragDeltaPx(available.y)
                    return Offset(0f, available.y)
                }
                return Offset.Zero
            }

            override suspend fun onPostFling(consumed: Velocity, available: Velocity): Velocity {
                if (pullingDown || (available.y > 750f && gridState.firstVisibleItemIndex == 0 && gridState.firstVisibleItemScrollOffset == 0)) {
                    onDragRelease(available.y)
                }
                pullingDown = false
                return Velocity.Zero
            }
        }
    }

    Column(
        verticalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier
            .fillMaxSize()
            .background(glass.drawerBackdrop)
            .statusBarsPadding()
            .navigationBarsPadding()
            .imePadding()
            .padding(horizontal = 18.dp, vertical = 10.dp),
    ) {
        // Top Finger-Tracked Swipe-Down Handle Bar
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .fillMaxWidth()
                .pointerInput(Unit) {
                    var lastVy = 0f
                    detectVerticalDragGestures(
                        onDragStart = { lastVy = 0f },
                        onVerticalDrag = { _, dy ->
                            lastVy = dy * 45f
                            onDragDeltaPx(dy)
                        },
                        onDragEnd = { onDragRelease(lastVy) },
                        onDragCancel = { onDragRelease(0f) },
                    )
                }
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                ) { onDismiss() }
                .padding(vertical = 6.dp),
        ) {
            Box(
                modifier = Modifier
                    .width(42.dp)
                    .height(4.dp)
                    .clip(CircleShape)
                    .background(Color(0x68FFFFFF)),
            )
        }

        // Horizontally Scrollable Smart Local Category Pill Bar + App Count
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(2.dp),
                modifier = Modifier
                    .weight(1f)
                    .horizontalScroll(rememberScrollState())
                    .clip(CircleShape)
                    .background(Color(0x14FFFFFF))
                    .padding(3.dp),
            ) {
                AppDrawerTab.entries.forEach { tab ->
                    val selected = activeTab == tab
                    Box(
                        modifier = Modifier
                            .clip(CircleShape)
                            .background(if (selected) Color(0x30FFFFFF) else Color.Transparent)
                            .clickable { activeTab = tab }
                            .padding(horizontal = 11.dp, vertical = 5.dp),
                    ) {
                        Text(
                            text = tab.label,
                            color = if (selected) Color.White else Color(0x99FFFFFF),
                            fontSize = 11.5.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            maxLines = 1,
                        )
                    }
                }
            }
            Text(
                text = "${visibleApps.size}",
                color = Color(0x78FFFFFF),
                fontSize = 11.sp,
            )
            if (hiddenPackages.isNotEmpty()) {
                Text(
                    text = "· 隐${hiddenPackages.size}",
                    color = Color(0xB8FFFFFF),
                    fontSize = 11.sp,
                    modifier = Modifier.clickable {
                        onDismiss()
                        onOpenCustomize()
                    },
                )
            }
        }

        if (visibleApps.isEmpty()) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f),
            ) {
                Text(
                    text = if (query.isNotBlank()) "无匹配应用，可直接点下方技能或交由 Astmora 执行" else "暂无应用",
                    color = Color(0x88FFFFFF),
                    fontSize = 12.5.sp,
                )
            }
        } else {
            val showLetterRail = railLetters.size >= 4 && visibleApps.size >= 16 && draggingPackage == null
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f),
            ) {
                LazyVerticalGrid(
                    state = gridState,
                    userScrollEnabled = draggingPackage == null,
                    columns = GridCells.Fixed(4),
                    verticalArrangement = Arrangement.spacedBy(22.dp),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    contentPadding = PaddingValues(
                        top = 6.dp,
                        bottom = 14.dp,
                        end = if (showLetterRail) 22.dp else 0.dp,
                    ),
                    modifier = Modifier
                        .fillMaxSize()
                        .nestedScroll(drawerNestedScroll),
                ) {
                    items(visibleApps, key = { it.packageName }, contentType = { "app" }) { app ->
                        InteractiveAppIconTile(
                            context = context,
                            entry = app,
                            showLabel = true,
                            iconSize = 55.dp,
                            floatingOnWallpaper = true,
                            isBeingDragged = draggingPackage == app.packageName,
                            dragEnabled = onStartDragAppToHome != null,
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(vertical = 2.dp),
                            onLaunch = onLaunchApp,
                            onLongPress = { entry -> onLongPressApp(entry, null) },
                            onLongPressWithBounds = onLongPressApp,
                            onDragStart = onStartDragAppToHome,
                            onDragMove = onDragMoveAppToHome,
                            onDragEnd = onEndDragAppToHome,
                            onDragCancel = onCancelDragAppToHome,
                        )
                    }
                }

                // Right-edge A–Z Pinyin Fast-Scroll Scrubber Rail
                if (showLetterRail) {
                    var railHeightPx by remember { mutableStateOf(1f) }
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.SpaceEvenly,
                        modifier = Modifier
                            .align(Alignment.CenterEnd)
                            .padding(vertical = 10.dp)
                            .width(20.dp)
                            .clip(CircleShape)
                            .background(Color(0x220A0F1A))
                            .padding(vertical = 6.dp)
                            .onSizeChanged { if (it.height > 0) railHeightPx = it.height.toFloat() }
                            .pointerInput(railLetters, letterIndexMap) {
                                fun jumpAtY(y: Float) {
                                    if (railLetters.isEmpty()) return
                                    val frac = (y / railHeightPx).coerceIn(0f, 0.9999f)
                                    val idx = (frac * railLetters.size).toInt().coerceIn(0, railLetters.lastIndex)
                                    val letter = railLetters[idx]
                                    if (letter != scrubbingLetter) {
                                        scrubbingLetter = letter
                                        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                        val targetItem = letterIndexMap[letter] ?: return
                                        scope.launch { gridState.scrollToItem(targetItem) }
                                    }
                                }
                                awaitEachGesture {
                                    val down = awaitFirstDown(requireUnconsumed = false)
                                    down.consume()
                                    jumpAtY(down.position.y)
                                    try {
                                        while (true) {
                                            val ev = awaitPointerEvent()
                                            val ch = ev.changes.firstOrNull { it.id == down.id } ?: break
                                            ch.consume()
                                            if (!ch.pressed) break
                                            jumpAtY(ch.position.y)
                                        }
                                    } finally {
                                        scrubbingLetter = null
                                    }
                                }
                            },
                    ) {
                        railLetters.forEach { letter ->
                            val isSelected = scrubbingLetter == letter
                            Text(
                                text = letter,
                                color = if (isSelected) Color(0xFF7DD3FC) else Color(0x88FFFFFF),
                                fontSize = if (isSelected) 11.sp else 9.5.sp,
                                fontWeight = if (isSelected) FontWeight.Bold else FontWeight.Medium,
                                lineHeight = 12.sp,
                            )
                        }
                    }
                }

                // Centered Frosted Floating Letter Bubble while scrubbing A–Z rail
                val activeLetter = scrubbingLetter
                if (activeLetter != null) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .align(Alignment.Center)
                            .size(68.dp)
                            .clip(RoundedCornerShape(22.dp))
                            .background(Color(0xDD0D1628))
                            .border(1.dp, Color(0x667DD3FC), RoundedCornerShape(22.dp)),
                    ) {
                        Text(
                            text = activeLetter,
                            color = Color.White,
                            fontSize = 30.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                }
            }
        }

        // Bottom One-Handed Thumb-Zone Spotlight Suggestions + Search Pill (rides cleanly above IME)
        val trimmedQuery = query.trim()
        if (trimmedQuery.isNotEmpty()) {
            val matchedSkills = remember(skills, trimmedQuery) {
                LauncherSkillsStore.filterSkills(skills, trimmedQuery).take(3)
            }
            val matchedActions = remember(trimmedQuery) {
                LauncherSkillsStore.filterQuickActions(trimmedQuery).take(3)
            }
            Column(verticalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                if (matchedSkills.isNotEmpty() || matchedActions.isNotEmpty()) {
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        matchedActions.forEach { act ->
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                modifier = Modifier
                                    .clip(CircleShape)
                                    .background(Color(0x20FFFFFF))
                                    .border(0.55.dp, Color(0x32FFFFFF), CircleShape)
                                    .clickable { onRunCommand(act.command) }
                                    .padding(horizontal = 12.dp, vertical = 7.dp),
                            ) {
                                Icon(
                                    painter = painterResource(resolveHubIconRes(act.iconKey)),
                                    contentDescription = null,
                                    tint = Color(0xFF7DD3FC),
                                    modifier = Modifier.size(13.dp),
                                )
                                Text(act.title, color = Color.White, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                            }
                        }
                        matchedSkills.forEach { skill ->
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                modifier = Modifier
                                    .clip(CircleShape)
                                    .background(Color(0x2438BDF8))
                                    .border(0.55.dp, Color(0x4D38BDF8), CircleShape)
                                    .clickable { onRunCommand(skill.command) }
                                    .padding(horizontal = 12.dp, vertical = 7.dp),
                            ) {
                                Icon(
                                    painter = painterResource(resolveHubIconRes(skill.iconKey)),
                                    contentDescription = null,
                                    tint = Color(0xFFE0F2FE),
                                    modifier = Modifier.size(13.dp),
                                )
                                Text(skill.title, color = Color.White, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                            }
                        }
                    }
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(16.dp))
                        .background(Color(0x24FFFFFF))
                        .border(0.6.dp, Color(0x3838BDF8), RoundedCornerShape(16.dp))
                        .clickable { onRunCommand(trimmedQuery) }
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_sparkles),
                        contentDescription = null,
                        tint = Color(0xFF7DD3FC),
                        modifier = Modifier.size(16.dp),
                    )
                    Text(
                        text = "让 Astmora 执行「$trimmedQuery」",
                        color = Color.White,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Text("执行 →", color = Color(0xFF7DD3FC), fontSize = 12.sp, fontWeight = FontWeight.SemiBold)
                }
            }
        }

        // Bottom Frosted Spotlight Search Pill (instant one-handed thumb reach + Enter-to-Launch #1 match!)
        val searchShape = CircleShape
        fun submitBottomSearch() {
            val q = query.trim()
            if (q.isEmpty()) return
            val firstMatch = visibleApps.firstOrNull()
            if (firstMatch != null) {
                haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                onLaunchApp(firstMatch, rootView, null)
            } else {
                onRunCommand(q)
            }
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(bottom = 2.dp)
                .height(46.dp)
                .clip(searchShape)
                .background(Color(0x2AFFFFFF))
                .border(0.65.dp, Color(0x36FFFFFF), searchShape)
                .padding(horizontal = 16.dp),
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_lucide_search),
                contentDescription = "搜索",
                tint = Color(0xB8FFFFFF),
                modifier = Modifier.size(16.dp),
            )
            Box(
                contentAlignment = Alignment.CenterStart,
                modifier = Modifier.weight(1f),
            ) {
                if (query.isEmpty()) {
                    Text(
                        text = "搜索应用、技能，或直接对 Astmora 下指令",
                        color = Color(0x88FFFFFF),
                        fontSize = 13.5.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                BasicTextField(
                    value = query,
                    onValueChange = onQueryChange,
                    singleLine = true,
                    textStyle = TextStyle(color = Color.White, fontSize = 14.sp),
                    cursorBrush = SolidColor(Color.White),
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Go),
                    keyboardActions = KeyboardActions(onGo = { submitBottomSearch() }),
                    modifier = Modifier
                        .fillMaxWidth()
                        .focusRequester(searchFocusRequester),
                )
            }
            if (query.isNotEmpty() && visibleApps.isNotEmpty()) {
                Box(
                    modifier = Modifier
                        .clip(CircleShape)
                        .background(Color(0x3238BDF8))
                        .clickable { submitBottomSearch() }
                        .padding(horizontal = 8.dp, vertical = 3.dp),
                ) {
                    Text(
                        text = "直达",
                        color = Color(0xFFE0F2FE),
                        fontSize = 11.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }
            if (query.isNotEmpty()) {
                Text(
                    text = "✕",
                    color = Color(0xCCFFFFFF),
                    fontSize = 13.sp,
                    modifier = Modifier
                        .clickable { onQueryChange("") }
                        .padding(horizontal = 4.dp, vertical = 2.dp),
                )
            }
        }
    }
}

/**
 * Anchored Liquid-Glass Context Popover Menu (iOS 18 / ColorOS 15 style):
 * Appears directly above or below the long-pressed icon with native app shortcuts right under
 * the fingertip and compact icon-pill actions (Dock / Home / Folder / Info / Hide / Uninstall).
 */
@Composable
internal fun LauncherAppActionSheet(
    context: Context,
    app: LauncherAppEntry,
    anchorBounds: Rect? = null,
    isPinnedDock: Boolean,
    isPinnedHome: Boolean,
    isHidden: Boolean,
    showReorderControls: Boolean,
    glass: LauncherGlassPalette,
    onDismiss: () -> Unit,
    onToggleDockPin: () -> Unit,
    onToggleHomePin: () -> Unit,
    onMoveHomeApp: (Int) -> Unit,
    onAddToFolder: () -> Unit = {},
    onToggleHidden: () -> Unit,
) {
    var shortcuts by remember(app.packageName) { mutableStateOf<List<LauncherShortcutEntry>>(emptyList()) }
    LaunchedEffect(app.packageName) {
        shortcuts = LauncherAppRepository.loadAppShortcuts(context, app.packageName, limit = 4)
    }

    val density = LocalDensity.current
    val popoverWidthDp = 264.dp
    val popoverWidthPx = with(density) { popoverWidthDp.roundToPx() }
    val estHeightPx = with(density) {
        val shortcutH = if (shortcuts.isEmpty()) 0 else (34 + shortcuts.size * 40)
        val extraReorder = if (showReorderControls && isPinnedHome) 40 else 0
        (178 + shortcutH + extraReorder).dp.roundToPx()
    }
    val marginPx = with(density) { 14.dp.roundToPx() }
    val topSafePx = with(density) { 46.dp.roundToPx() }
    val bottomSafePx = with(density) { 52.dp.roundToPx() }
    val gapPx = with(density) { 10.dp.roundToPx() }
    val cardShape = RoundedCornerShape(24.dp)

    BoxWithConstraints(
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0x5203060D))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) { onDismiss() },
    ) {
        val screenW = constraints.maxWidth
        val screenH = constraints.maxHeight
        val placement = anchorBounds?.let { b ->
            resolveContextPopoverPlacement(
                anchorLeft = b.left,
                anchorTop = b.top,
                anchorRight = b.right,
                anchorBottom = b.bottom,
                screenWidthPx = screenW,
                screenHeightPx = screenH,
                popoverWidthPx = popoverWidthPx,
                popoverHeightPx = estHeightPx,
                marginPx = marginPx,
                topSafePx = topSafePx,
                bottomSafePx = bottomSafePx,
                gapPx = gapPx,
            )
        }

        val cardModifier = if (placement != null) {
            Modifier
                .offset { IntOffset(placement.xPx, placement.yPx) }
                .width(popoverWidthDp)
        } else {
            Modifier
                .align(Alignment.Center)
                .width(292.dp)
        }

        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = cardModifier
                .shadow(
                    elevation = 24.dp,
                    shape = cardShape,
                    ambientColor = Color(0x99000000),
                    spotColor = Color(0xCC000000),
                    clip = false,
                )
                .clip(cardShape)
                .background(glass.sheetSurface.copy(alpha = 0.95f))
                .border(0.85.dp, glass.rimBrush, cardShape)
                .clickable(enabled = false) {}
                .padding(horizontal = 13.dp, vertical = 12.dp),
        ) {
            // Compact Clean Header (no noisy raw package name)
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(9.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                HomeAppIconTile(
                    context = context,
                    entry = app,
                    showLabel = false,
                    iconSize = 32.dp,
                    badgeStyle = LauncherBadgeStyle.Hidden,
                )
                Text(
                    text = app.label,
                    color = Color.White,
                    fontSize = 14.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                if (!app.isSelf && !app.isSystemApp) {
                    Box(
                        modifier = Modifier
                            .clip(CircleShape)
                            .background(Color(0x28EF4444))
                            .border(0.6.dp, Color(0x66EF4444), CircleShape)
                            .clickable {
                                onDismiss()
                                LauncherAppRepository.uninstallApp(context, app.packageName)
                            }
                            .padding(horizontal = 9.dp, vertical = 4.dp),
                    ) {
                        Text("卸载", color = Color(0xFFFCA5A5), fontSize = 11.sp, fontWeight = FontWeight.Medium)
                    }
                }
            }

            // Native App Shortcuts right next to the icon
            if (shortcuts.isNotEmpty()) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(5.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(15.dp))
                        .background(Color(0x14FFFFFF))
                        .border(0.6.dp, Color(0x20FFFFFF), RoundedCornerShape(15.dp))
                        .padding(7.dp),
                ) {
                    shortcuts.forEach { sc ->
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(Color(0x16FFFFFF))
                                .clickable {
                                    onDismiss()
                                    if (!LauncherAppRepository.launchShortcut(context, sc)) {
                                        Toast.makeText(context, "无法启动快捷方式", Toast.LENGTH_SHORT).show()
                                    }
                                }
                                .padding(horizontal = 10.dp, vertical = 8.dp),
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_zap),
                                contentDescription = null,
                                tint = glass.accent,
                                modifier = Modifier.size(13.dp),
                            )
                            Text(
                                text = sc.label,
                                color = Color.White,
                                fontSize = 12.5.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
            }

            // Row 1: Primary Desktop Actions
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                PopoverMiniAction(
                    label = if (isPinnedDock) "移出底栏" else "固底栏",
                    iconRes = R.drawable.ic_lucide_layout_grid,
                    accent = if (isPinnedDock) Color(0xFF06B6D4) else null,
                    modifier = Modifier.weight(1f),
                ) {
                    onToggleDockPin()
                    onDismiss()
                }
                PopoverMiniAction(
                    label = if (isPinnedHome) "移出桌面" else "放桌面",
                    iconRes = R.drawable.ic_lucide_plus,
                    accent = if (isPinnedHome) Color(0xFF10B981) else null,
                    modifier = Modifier.weight(1f),
                ) {
                    onToggleHomePin()
                    onDismiss()
                }
                PopoverMiniAction(
                    label = "文件夹",
                    iconRes = R.drawable.ic_lucide_folder,
                    accent = glass.accent,
                    modifier = Modifier.weight(1f),
                ) {
                    onDismiss()
                    onAddToFolder()
                }
            }

            // Row 2: Secondary Info & Hide (+ Optional Fine Reorder)
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                PopoverMiniAction(
                    label = "应用信息",
                    iconRes = R.drawable.ic_lucide_settings,
                    modifier = Modifier.weight(1f),
                ) {
                    onDismiss()
                    LauncherAppRepository.openAppInfo(context, app.packageName)
                }
                if (!app.isSelf) {
                    PopoverMiniAction(
                        label = if (isHidden) "恢复显示" else "隐藏应用",
                        iconRes = R.drawable.ic_lucide_panel_right_close,
                        modifier = Modifier.weight(1f),
                    ) {
                        onToggleHidden()
                        onDismiss()
                    }
                }
            }

            if (showReorderControls && isPinnedHome) {
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                    SheetActionButton(label = "← 前移", modifier = Modifier.weight(1f)) {
                        onMoveHomeApp(-1)
                    }
                    SheetActionButton(label = "后移 →", modifier = Modifier.weight(1f)) {
                        onMoveHomeApp(1)
                    }
                }
            }
        }
    }
}

@Composable
private fun PopoverMiniAction(
    label: String,
    @DrawableRes iconRes: Int,
    accent: Color? = null,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val shape = RoundedCornerShape(13.dp)
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp),
        modifier = modifier
            .clip(shape)
            .background(accent?.copy(alpha = 0.22f) ?: Color(0x18FFFFFF))
            .border(0.65.dp, accent?.copy(alpha = 0.55f) ?: Color(0x22FFFFFF), shape)
            .clickable(onClick = onClick)
            .padding(vertical = 8.dp, horizontal = 4.dp),
    ) {
        Icon(
            painter = painterResource(iconRes),
            contentDescription = label,
            tint = if (accent != null) Color(0xFFE0F2FE) else Color(0xE8FFFFFF),
            modifier = Modifier.size(15.dp),
        )
        Text(
            text = label,
            color = Color.White,
            fontSize = 10.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun LauncherCustomizeSheet(
    context: Context,
    config: LauncherConfig,
    installedApps: List<LauncherAppEntry>,
    pinnedDockPackages: List<String> = emptyList(),
    glass: LauncherGlassPalette,
    onDismiss: () -> Unit,
    onOpenWidgetPicker: () -> Unit,
    onOpenNewFolder: () -> Unit = {},
    onOpenStandBy: () -> Unit = {},
    onOpenDockManager: () -> Unit = {},
    onSmartAutoOrganize: () -> Unit = {},
    onRestoreDockPackages: (List<String>) -> Unit = {},
    onConfigUpdated: (LauncherConfig) -> Unit,
) {
    val scope = rememberCoroutineScope()
    val homeState = remember { AstmoraLauncherController.getHomeState(context) }
    val appByPkg = remember(installedApps) { installedApps.associateBy { it.packageName } }
    val accessibilityReady = remember { AstmoraAccessibilityService.connected() }
    val roleHomeLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        if (result.resultCode == Activity.RESULT_OK) {
            Toast.makeText(context, "已将 Astmora 设为默认系统桌面", Toast.LENGTH_SHORT).show()
            onDismiss()
        } else {
            AstmoraLauncherController.openHomeSettings(context)
        }
    }

    val sheetShape = RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp)
    Box(
        contentAlignment = Alignment.BottomCenter,
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0x66000000))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) { onDismiss() },
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 620.dp)
                .clip(sheetShape)
                .background(glass.sheetSurface)
                .border(0.85.dp, glass.rimBrush, sheetShape)
                .clickable(enabled = false) {}
                .navigationBarsPadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 18.dp, vertical = 14.dp),
        ) {
            Box(modifier = Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                Box(
                    modifier = Modifier
                        .width(36.dp)
                        .height(4.dp)
                        .clip(CircleShape)
                        .background(Color(0x4AFFFFFF)),
                )
            }

            Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = "桌面自定义",
                        color = Color.White,
                        fontSize = 16.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = when (homeState) {
                            LauncherHomeState.ActiveDefault -> "已设为系统默认主屏幕"
                            LauncherHomeState.EnabledNotDefault -> "已注册桌面候选，尚未设为默认"
                            LauncherHomeState.Disabled -> "预览模式（主屏幕入口已隐藏）"
                        },
                        color = Color(0xA8CBD5E1),
                        fontSize = 11.5.sp,
                    )
                }
                GlassActionPill(label = "完成") { onDismiss() }
            }

            // Built-In Astmora Flagship OLED Wallpaper Gallery (1-tap apply to Home & Lock)
            Column(verticalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
                    Text(
                        text = "Astmora 旗舰壁纸",
                        color = Color(0xE8FFFFFF),
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        modifier = Modifier.weight(1f),
                    )
                    Text(
                        text = "系统壁纸 →",
                        color = Color(0xFF7DD3FC),
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clip(CircleShape)
                            .clickable {
                                onDismiss()
                                if (!AstmoraLauncherController.openWallpaperPicker(context)) {
                                    Toast.makeText(context, "无法打开系统壁纸选择器", Toast.LENGTH_SHORT).show()
                                }
                            }
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
                Row(horizontalArrangement = Arrangement.spacedBy(9.dp), modifier = Modifier.fillMaxWidth()) {
                    BuiltInWallpaperPreset.entries.forEach { preset ->
                        val cardShape = RoundedCornerShape(16.dp)
                        SpringPressableBox(
                            pressedScale = 0.94f,
                            modifier = Modifier.weight(1f),
                            onClick = {
                                onDismiss()
                                scope.launch {
                                    val ok = withContext(Dispatchers.IO) {
                                        AstmoraLauncherController.applyBuiltInWallpaper(context, preset)
                                    }
                                    Toast.makeText(
                                        context,
                                        if (ok) "已应用「${preset.title}」旗舰壁纸" else "应用壁纸失败",
                                        Toast.LENGTH_SHORT,
                                    ).show()
                                }
                            },
                        ) {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .height(106.dp)
                                    .clip(cardShape)
                                    .border(0.75.dp, Color(0x34FFFFFF), cardShape),
                            ) {
                                Image(
                                    painter = painterResource(preset.drawableRes),
                                    contentDescription = preset.title,
                                    contentScale = ContentScale.Crop,
                                    modifier = Modifier.fillMaxSize(),
                                )
                                Box(
                                    modifier = Modifier
                                        .fillMaxSize()
                                        .background(
                                            Brush.verticalGradient(
                                                0.0f to Color.Transparent,
                                                0.48f to Color(0x18050810),
                                                1.0f to Color(0xDD050810),
                                            ),
                                        ),
                                )
                                Column(
                                    modifier = Modifier
                                        .align(Alignment.BottomStart)
                                        .padding(horizontal = 8.dp, vertical = 7.dp),
                                ) {
                                    Text(
                                        text = preset.title,
                                        color = Color.White,
                                        fontSize = 11.5.sp,
                                        fontWeight = FontWeight.SemiBold,
                                        maxLines = 1,
                                    )
                                    Text(
                                        text = preset.subtitle,
                                        color = Color(0xB8CBD5E1),
                                        fontSize = 9.5.sp,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                        }
                    }
                }
            }

            // Quick Actions with Lucide Vector Icons
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                SheetActionButton(
                    label = "添加小组件",
                    iconRes = R.drawable.ic_lucide_plus,
                    modifier = Modifier.weight(1f),
                ) {
                    onDismiss()
                    onOpenWidgetPicker()
                }
                SheetActionButton(
                    label = "新建文件夹",
                    iconRes = R.drawable.ic_lucide_folder,
                    modifier = Modifier.weight(1f),
                ) {
                    onDismiss()
                    onOpenNewFolder()
                }
            }

            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                SheetActionButton(
                    label = "进入桌搭中枢",
                    iconRes = R.drawable.ic_lucide_monitor_smartphone,
                    accent = glass.accent,
                    modifier = Modifier.weight(1f),
                ) {
                    onDismiss()
                    onOpenStandBy()
                }
                SheetActionButton(
                    label = "Astmora 设置",
                    iconRes = R.drawable.ic_lucide_settings,
                    modifier = Modifier.weight(1f),
                ) {
                    onDismiss()
                    runCatching {
                        context.startActivity(
                            Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                        )
                    }
                }
            }

            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                SheetActionButton(
                    label = "一键智能整理",
                    iconRes = R.drawable.ic_lucide_sparkles,
                    accent = glass.accent,
                    modifier = Modifier.weight(1f),
                ) {
                    onDismiss()
                    onSmartAutoOrganize()
                }
                SheetActionButton(
                    label = "切换/恢复原桌面",
                    iconRes = R.drawable.ic_lucide_layout_grid,
                    modifier = Modifier.weight(1f),
                ) {
                    scope.launch {
                        // Ensure stock OEM launcher activity is enabled before opening system Home chooser
                        RootSystemBridge.restoreStockHome()
                        val roleIntent = AstmoraLauncherController.buildRoleHomeRequestIntent(context)
                        if (roleIntent != null) {
                            val ok = runCatching {
                                roleHomeLauncher.launch(roleIntent)
                                true
                            }.getOrDefault(false)
                            if (!ok) {
                                onDismiss()
                                AstmoraLauncherController.openHomeSettings(context)
                            }
                        } else {
                            onDismiss()
                            AstmoraLauncherController.openHomeSettings(context)
                        }
                    }
                }
            }

            // Editorial Clock Style Gallery (Tap clock on desktop to cycle anytime!)
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text("主屏时钟样式（点时钟也可切换）", color = Color(0xCCFFFFFF), fontSize = 12.sp, fontWeight = FontWeight.Medium)
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                    LauncherClockStyle.entries.forEach { style ->
                        val selected = config.clockStyle == style
                        val shape = RoundedCornerShape(12.dp)
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .height(35.dp)
                                .clip(shape)
                                .background(if (selected) glass.accent.copy(alpha = 0.28f) else Color(0x16FFFFFF))
                                .border(
                                    0.8.dp,
                                    if (selected) glass.accent.copy(alpha = 0.85f) else Color(0x24FFFFFF),
                                    shape,
                                )
                                .clickable {
                                    AstmoraLauncherPreferences.setClockStyle(context, style)
                                    onConfigUpdated(AstmoraLauncherPreferences.read(context))
                                },
                        ) {
                            Text(
                                text = style.label,
                                color = if (selected) Color.White else Color(0xC8FFFFFF),
                                fontSize = 11.5.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            )
                        }
                    }
                }
            }

            // Icon Geometry Playground (Live-morphs icons across Home, Dock & Drawer!)
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text("图标几何形态", color = Color(0xCCFFFFFF), fontSize = 12.sp, fontWeight = FontWeight.Medium)
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                    LauncherIconShape.entries.forEach { iconStyle ->
                        val selected = config.iconShape == iconStyle
                        val shape = RoundedCornerShape(12.dp)
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .height(35.dp)
                                .clip(shape)
                                .background(if (selected) glass.accent.copy(alpha = 0.28f) else Color(0x16FFFFFF))
                                .border(
                                    0.8.dp,
                                    if (selected) glass.accent.copy(alpha = 0.85f) else Color(0x24FFFFFF),
                                    shape,
                                )
                                .clickable {
                                    AstmoraLauncherPreferences.setIconShape(context, iconStyle)
                                    onConfigUpdated(AstmoraLauncherPreferences.read(context))
                                },
                        ) {
                            Text(
                                text = iconStyle.label,
                                color = if (selected) Color.White else Color(0xC8FFFFFF),
                                fontSize = 11.5.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            )
                        }
                    }
                }
            }

            // Multi-Page Circular Dock Page Count Selector (1..4 pages = 5..20 apps)
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
                    Text(
                        text = "底栏分页（循环滑动）",
                        color = Color(0xCCFFFFFF),
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier.weight(1f),
                    )
                    Text(
                        text = "管理底栏应用 →",
                        color = Color(0xFF7DD3FC),
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clip(CircleShape)
                            .clickable {
                                onDismiss()
                                onOpenDockManager()
                            }
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                    listOf(1, 2, 3, 4).forEach { pages ->
                        val selected = config.dockPageCount == pages
                        val shape = RoundedCornerShape(12.dp)
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .height(35.dp)
                                .clip(shape)
                                .background(if (selected) glass.accent.copy(alpha = 0.28f) else Color(0x16FFFFFF))
                                .border(
                                    0.8.dp,
                                    if (selected) glass.accent.copy(alpha = 0.72f) else Color(0x20FFFFFF),
                                    shape,
                                )
                                .clickable {
                                    AstmoraLauncherPreferences.setDockPageCount(context, pages)
                                    onConfigUpdated(AstmoraLauncherPreferences.read(context))
                                },
                        ) {
                            Text(
                                text = "${pages}页·${pages * 5}应用",
                                color = if (selected) Color.White else Color(0xBDFFFFFF),
                                fontSize = 11.5.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            )
                        }
                    }
                }
            }

            // Desktop Grid Columns (4-col spacious vs 5-col high-density for 2K displays)
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text("主屏网格密度", color = Color(0xCCFFFFFF), fontSize = 12.sp, fontWeight = FontWeight.Medium)
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                    listOf(4 to "4 列 · 疏朗大图标", 5 to "5 列 · 大屏高密度").forEach { (cols, label) ->
                        val selected = config.gridColumns == cols
                        val shape = RoundedCornerShape(12.dp)
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .height(35.dp)
                                .clip(shape)
                                .background(if (selected) glass.accent.copy(alpha = 0.28f) else Color(0x16FFFFFF))
                                .border(
                                    0.8.dp,
                                    if (selected) glass.accent.copy(alpha = 0.85f) else Color(0x24FFFFFF),
                                    shape,
                                )
                                .clickable {
                                    AstmoraLauncherPreferences.setGridColumns(context, cols)
                                    onConfigUpdated(AstmoraLauncherPreferences.read(context))
                                },
                        ) {
                            Text(
                                text = label,
                                color = if (selected) Color.White else Color(0xC8FFFFFF),
                                fontSize = 11.5.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            )
                        }
                    }
                }
            }

            // Notification Badge Style Selector
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text("未读角标样式", color = Color(0xCCFFFFFF), fontSize = 12.sp, fontWeight = FontWeight.Medium)
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                    LauncherBadgeStyle.entries.forEach { style ->
                        val selected = config.badgeStyle == style
                        val shape = RoundedCornerShape(12.dp)
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .height(35.dp)
                                .clip(shape)
                                .background(if (selected) glass.accent.copy(alpha = 0.28f) else Color(0x16FFFFFF))
                                .border(
                                    0.8.dp,
                                    if (selected) glass.accent.copy(alpha = 0.85f) else Color(0x24FFFFFF),
                                    shape,
                                )
                                .clickable {
                                    AstmoraLauncherPreferences.setBadgeStyle(context, style)
                                    onConfigUpdated(AstmoraLauncherPreferences.read(context))
                                },
                        ) {
                            Text(
                                text = style.label,
                                color = if (selected) Color.White else Color(0xC8FFFFFF),
                                fontSize = 11.5.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            )
                        }
                    }
                }
            }

            // Desktop Swipe-Down Action Selector (Notifications vs Global Spotlight Search)
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text("桌面下滑手势", color = Color(0xCCFFFFFF), fontSize = 12.sp, fontWeight = FontWeight.Medium)
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                    LauncherSwipeDownAction.entries.forEach { action ->
                        val selected = config.swipeDownAction == action
                        val shape = RoundedCornerShape(12.dp)
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .height(35.dp)
                                .clip(shape)
                                .background(if (selected) glass.accent.copy(alpha = 0.28f) else Color(0x16FFFFFF))
                                .border(
                                    0.8.dp,
                                    if (selected) glass.accent.copy(alpha = 0.85f) else Color(0x24FFFFFF),
                                    shape,
                                )
                                .clickable {
                                    AstmoraLauncherPreferences.setSwipeDownAction(context, action)
                                    onConfigUpdated(AstmoraLauncherPreferences.read(context))
                                },
                        ) {
                            Text(
                                text = action.label,
                                color = if (selected) Color.White else Color(0xC8FFFFFF),
                                fontSize = 11.5.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            )
                        }
                    }
                }
            }

            // Backdrop Style Selector
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text("玻璃通透度", color = Color(0xCCFFFFFF), fontSize = 12.sp, fontWeight = FontWeight.Medium)
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                    LauncherBackdropStyle.entries.forEach { style ->
                        val selected = config.backdropStyle == style
                        val shape = RoundedCornerShape(12.dp)
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .height(35.dp)
                                .clip(shape)
                                .background(if (selected) glass.accent.copy(alpha = 0.28f) else Color(0x16FFFFFF))
                                .border(
                                    0.8.dp,
                                    if (selected) glass.accent.copy(alpha = 0.85f) else Color(0x24FFFFFF),
                                    shape,
                                )
                                .clickable {
                                    AstmoraLauncherPreferences.setBackdropStyle(context, style)
                                    onConfigUpdated(AstmoraLauncherPreferences.read(context))
                                },
                        ) {
                            Text(
                                text = style.label,
                                color = if (selected) Color.White else Color(0xC8FFFFFF),
                                fontSize = 11.5.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            )
                        }
                    }
                }
            }

            // Default Home Page Selector
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text("按 Home 键默认主屏", color = Color(0xCCFFFFFF), fontSize = 12.sp, fontWeight = FontWeight.Medium)
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                    listOf(0 to "智能中枢", 1 to "极简主屏", 2 to "小组件屏").forEach { (idx, label) ->
                        val selected = config.defaultHomePage == idx
                        val shape = RoundedCornerShape(12.dp)
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .height(35.dp)
                                .clip(shape)
                                .background(if (selected) glass.accent.copy(alpha = 0.28f) else Color(0x16FFFFFF))
                                .border(
                                    0.8.dp,
                                    if (selected) glass.accent.copy(alpha = 0.85f) else Color(0x24FFFFFF),
                                    shape,
                                )
                                .clickable {
                                    AstmoraLauncherPreferences.setDefaultHomePage(context, idx)
                                    onConfigUpdated(AstmoraLauncherPreferences.read(context))
                                },
                        ) {
                            Text(
                                text = label,
                                color = if (selected) Color.White else Color(0xC8FFFFFF),
                                fontSize = 11.5.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                            )
                        }
                    }
                }
            }

            SheetToggleRow(
                title = "插入充电自动切入活体桌搭",
                subtitle = "在桌面插入充电线瞬间自动进入 Astmora 活体充电工位看板（上滑即退出）",
                checked = config.autoStandByOnCharge,
                accentColor = glass.accent,
            ) { next ->
                AstmoraLauncherPreferences.setAutoStandByOnCharge(context, next)
                onConfigUpdated(AstmoraLauncherPreferences.read(context))
            }

            SheetToggleRow(
                title = "工位摆件：充电时保持亮屏",
                subtitle = "备用机 / 平板插电放在桌面时常亮作为 AI 中控副屏",
                checked = config.keepScreenOnCharging,
                accentColor = glass.accent,
            ) { next ->
                AstmoraLauncherPreferences.setKeepScreenOnCharging(context, next)
                onConfigUpdated(AstmoraLauncherPreferences.read(context))
            }

            SheetToggleRow(
                title = "双击顶部时钟/空白处锁屏",
                subtitle = if (accessibilityReady) "已连接无障碍通道，可一键锁屏" else "需开启 Astmora 无障碍服务生效",
                checked = config.doubleTapToLock,
                accentColor = glass.accent,
            ) { next ->
                AstmoraLauncherPreferences.setDoubleTapToLock(context, next)
                onConfigUpdated(AstmoraLauncherPreferences.read(context))
            }

            SheetToggleRow(
                title = "扩展页显示 Astmora 原生中控玻璃卡",
                subtitle = "与壁纸同质感黑曜石玻璃，直连多端远控设备与快捷技能",
                checked = config.showAstmoraMeshCard,
                accentColor = glass.accent,
            ) { next ->
                AstmoraLauncherPreferences.setShowAstmoraMeshCard(context, next)
                onConfigUpdated(AstmoraLauncherPreferences.read(context))
            }

            SheetToggleRow(
                title = "主屏时钟旁显示活体小宠物挂件",
                subtitle = "轻点互动彩蛋 · 双击切小墨/小柠 · 长按直达桌搭模式",
                checked = config.showDesktopBuddy,
                accentColor = glass.accent,
            ) { next ->
                AstmoraLauncherPreferences.setShowDesktopBuddy(context, next)
                onConfigUpdated(AstmoraLauncherPreferences.read(context))
            }

            SheetToggleRow(
                title = "扩展页显示极简专注番茄钟",
                subtitle = "内置 5m 呼吸 / 15m / 25m / 45m 专注环，静止零耗电",
                checked = config.showFocusTimerCard,
                accentColor = glass.accent,
            ) { next ->
                AstmoraLauncherPreferences.setShowFocusTimerCard(context, next)
                onConfigUpdated(AstmoraLauncherPreferences.read(context))
            }

            // Desktop Layout Backup & Restore (Local file + Clipboard JSON)
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                SheetActionButton(
                    label = "备份桌面布局",
                    iconRes = R.drawable.ic_lucide_copy,
                    modifier = Modifier.weight(1f),
                ) {
                    val json = AstmoraLauncherPreferences.exportLayoutBackupJson(context, pinnedDockPackages)
                    runCatching {
                        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                        cm?.setPrimaryClip(ClipData.newPlainText("Astmora Desktop Layout", json))
                    }
                    Toast.makeText(context, "已备份布局到本机并复制 JSON 到剪贴板", Toast.LENGTH_SHORT).show()
                }
                SheetActionButton(
                    label = "恢复桌面布局",
                    iconRes = R.drawable.ic_lucide_refresh_cw,
                    modifier = Modifier.weight(1f),
                ) {
                    val clipText = runCatching {
                        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                        cm?.primaryClip?.getItemAt(0)?.coerceToText(context)?.toString()
                    }.getOrNull()
                    val candidate = clipText?.takeIf { AstmoraLauncherPreferences.parseLayoutBackup(it) != null }
                        ?: AstmoraLauncherPreferences.readSavedLocalBackupJson(context)
                    if (candidate == null) {
                        Toast.makeText(context, "未找到可用的布局备份（请先备份或复制备份 JSON）", Toast.LENGTH_SHORT).show()
                    } else {
                        val ok = AstmoraLauncherPreferences.applyLayoutBackup(
                            context = context,
                            rawJson = candidate,
                            onDockPinnedRestored = onRestoreDockPackages,
                        )
                        if (ok) {
                            onConfigUpdated(AstmoraLauncherPreferences.read(context))
                            Toast.makeText(context, "已恢复桌面布局与底栏配置", Toast.LENGTH_SHORT).show()
                        } else {
                            Toast.makeText(context, "布局备份格式无效", Toast.LENGTH_SHORT).show()
                        }
                    }
                }
            }

            SheetToggleRow(
                title = "显示主屏顶部大时钟",
                subtitle = "关闭后可搭配自定义时钟/天气小组件，避免时间重复",
                checked = config.showHomeClock,
                accentColor = glass.accent,
            ) { next ->
                AstmoraLauncherPreferences.setShowHomeClock(context, next)
                onConfigUpdated(AstmoraLauncherPreferences.read(context))
            }

            SheetToggleRow(
                title = "主屏显示应用名称",
                subtitle = "关闭后呈纯图标极简桌面，突出壁纸空间感",
                checked = config.showHomeLabels,
                accentColor = glass.accent,
            ) { next ->
                AstmoraLauncherPreferences.setShowHomeLabels(context, next)
                onConfigUpdated(AstmoraLauncherPreferences.read(context))
            }

            SheetToggleRow(
                title = "底栏 Dock 显示应用名称",
                subtitle = "关闭时保持极简纯图标风格",
                checked = config.showDockLabels,
                accentColor = glass.accent,
            ) { next ->
                AstmoraLauncherPreferences.setShowDockLabels(context, next)
                onConfigUpdated(AstmoraLauncherPreferences.read(context))
            }

            if (config.hiddenPackages.isNotEmpty()) {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(
                        text = "已隐藏应用（点击恢复）",
                        color = Color(0xCCFFFFFF),
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        config.hiddenPackages.sorted().forEach { pkg ->
                            val label = appByPkg[pkg]?.label ?: pkg
                            Box(
                                modifier = Modifier
                                    .clip(RoundedCornerShape(12.dp))
                                    .background(Color(0x22FFFFFF))
                                    .border(0.75.dp, Color(0x30FFFFFF), RoundedCornerShape(12.dp))
                                    .clickable {
                                        AstmoraLauncherPreferences.unhidePackage(context, pkg)
                                        onConfigUpdated(AstmoraLauncherPreferences.read(context))
                                        Toast.makeText(context, "已恢复显示「$label」", Toast.LENGTH_SHORT).show()
                                    }
                                    .padding(horizontal = 10.dp, vertical = 6.dp),
                            ) {
                                Text(text = "$label ✕", color = Color.White, fontSize = 11.5.sp)
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
internal fun LauncherWidgetPickerSheet(
    context: Context,
    widgetManager: LauncherWidgetManager,
    glass: LauncherGlassPalette,
    onDismiss: () -> Unit,
    onPickWidget: (AppWidgetProviderInfo) -> Unit,
) {
    var allWidgets by remember { mutableStateOf<List<AvailableWidgetItem>>(emptyList()) }
    var loading by remember { mutableStateOf(true) }
    var query by remember { mutableStateOf("") }

    LaunchedEffect(Unit) {
        loading = true
        allWidgets = widgetManager.loadAvailableWidgets(context)
        loading = false
    }

    val filtered = remember(allWidgets, query) {
        val q = query.trim().lowercase()
        if (q.isEmpty()) {
            allWidgets
        } else {
            allWidgets.filter { item ->
                item.appLabel.lowercase().contains(q) ||
                    item.widgetLabel.lowercase().contains(q) ||
                    item.packageName.lowercase().contains(q) ||
                    ChinesePinyinIndex.matchesPinyinQuery(item.appLabel, q) ||
                    ChinesePinyinIndex.matchesPinyinQuery(item.widgetLabel, q)
            }
        }
    }

    Column(
        verticalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier
            .fillMaxSize()
            .background(glass.drawerBackdrop)
            .statusBarsPadding()
            .navigationBarsPadding()
            .imePadding()
            .padding(horizontal = 18.dp, vertical = 12.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Text(
                text = "添加系统小组件",
                color = Color.White,
                fontSize = 16.5.sp,
                fontWeight = FontWeight.SemiBold,
                modifier = Modifier.weight(1f),
            )
            GlassActionPill(label = "关闭") { onDismiss() }
        }

        val searchShape = RoundedCornerShape(20.dp)
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier
                .fillMaxWidth()
                .height(42.dp)
                .liquidGlassSurface(searchShape, glass.cardBrush, glass.rimBrush)
                .padding(horizontal = 14.dp),
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_lucide_search),
                contentDescription = null,
                tint = Color(0x99FFFFFF),
                modifier = Modifier.size(15.dp),
            )
            Box(contentAlignment = Alignment.CenterStart, modifier = Modifier.weight(1f)) {
                if (query.isEmpty()) {
                    Text("搜索小组件或所属应用…", color = Color(0x88FFFFFF), fontSize = 12.5.sp)
                }
                BasicTextField(
                    value = query,
                    onValueChange = { query = it },
                    singleLine = true,
                    textStyle = TextStyle(color = Color.White, fontSize = 13.sp),
                    cursorBrush = SolidColor(glass.accent),
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        }

        if (loading) {
            Box(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxWidth().weight(1f)) {
                Text("正在读取已安装的小组件…", color = Color(0xA8FFFFFF), fontSize = 13.sp)
            }
        } else if (filtered.isEmpty()) {
            Box(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxWidth().weight(1f)) {
                Text("未找到可用的系统小组件", color = Color(0xA8FFFFFF), fontSize = 13.sp)
            }
        } else {
            LazyColumn(
                verticalArrangement = Arrangement.spacedBy(8.dp),
                contentPadding = PaddingValues(bottom = 24.dp),
                modifier = Modifier.fillMaxWidth().weight(1f),
            ) {
                items(
                    items = filtered,
                    key = { "${it.provider.provider.flattenToShortString()}:${it.widgetLabel}" },
                ) { item ->
                    val cardShape = RoundedCornerShape(20.dp)
                    var previewBmp by remember(item.provider.provider) {
                        mutableStateOf<ImageBitmap?>(widgetManager.getCachedWidgetPreview(item.provider))
                    }
                    LaunchedEffect(item.provider.provider) {
                        if (previewBmp == null) {
                            previewBmp = widgetManager.loadWidgetPreview(context, item.provider)
                        }
                    }
                    Column(
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .liquidGlassSurface(cardShape, glass.cardBrush, glass.rimBrush)
                            .clickable {
                                onDismiss()
                                onPickWidget(item.provider)
                            }
                            .padding(horizontal = 13.dp, vertical = 11.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            HomeAppIconTile(
                                context = context,
                                entry = LauncherAppEntry(item.packageName, "", item.appLabel),
                                showLabel = false,
                                iconSize = 34.dp,
                            )
                            Column(
                                verticalArrangement = Arrangement.spacedBy(1.dp),
                                modifier = Modifier.weight(1f),
                            ) {
                                Text(
                                    text = item.widgetLabel,
                                    color = Color.White,
                                    fontSize = 13.5.sp,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    text = "${item.appLabel} · ${item.sizeHint}",
                                    color = Color(0xA8CBD5E1),
                                    fontSize = 11.sp,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(28.dp)
                                    .clip(CircleShape)
                                    .background(glass.accent.copy(alpha = 0.22f)),
                            ) {
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_plus),
                                    contentDescription = "添加",
                                    tint = glass.accent,
                                    modifier = Modifier.size(15.dp),
                                )
                            }
                        }
                        val preview = previewBmp
                        if (preview != null) {
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .heightIn(min = 76.dp, max = 148.dp)
                                    .clip(RoundedCornerShape(14.dp))
                                    .background(Color(0x28050811))
                                    .padding(8.dp),
                            ) {
                                Image(
                                    bitmap = preview,
                                    contentDescription = item.widgetLabel,
                                    contentScale = ContentScale.Fit,
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .heightIn(max = 132.dp),
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SheetActionButton(
    label: String,
    accent: Color? = null,
    @DrawableRes iconRes: Int? = null,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val bgBrush = if (accent != null) {
        Brush.verticalGradient(listOf(accent.copy(alpha = 0.30f), accent.copy(alpha = 0.16f)))
    } else {
        Brush.verticalGradient(listOf(Color(0x22FFFFFF), Color(0x12FFFFFF)))
    }
    val border = accent?.copy(alpha = 0.72f) ?: Color(0x26FFFFFF)
    val shape = RoundedCornerShape(13.dp)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally),
        modifier = modifier
            .height(40.dp)
            .clip(shape)
            .background(bgBrush)
            .border(0.8.dp, border, shape)
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp),
    ) {
        if (iconRes != null) {
            Icon(
                painter = painterResource(iconRes),
                contentDescription = null,
                tint = Color(0xF0FFFFFF),
                modifier = Modifier.size(14.dp),
            )
        }
        Text(
            text = label,
            color = Color.White,
            fontSize = 12.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun SheetToggleRow(
    title: String,
    subtitle: String,
    checked: Boolean,
    accentColor: Color,
    onCheckedChange: (Boolean) -> Unit,
) {
    val shape = RoundedCornerShape(15.dp)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(shape)
            .background(Color(0x16FFFFFF))
            .border(0.75.dp, Color(0x22FFFFFF), shape)
            .clickable { onCheckedChange(!checked) }
            .padding(horizontal = 13.dp, vertical = 11.dp),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(2.dp), modifier = Modifier.weight(1f)) {
            Text(text = title, color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.Medium)
            Text(text = subtitle, color = Color(0x99CBD5E1), fontSize = 11.sp, lineHeight = 15.sp)
        }
        Box(
            contentAlignment = if (checked) Alignment.CenterEnd else Alignment.CenterStart,
            modifier = Modifier
                .size(width = 42.dp, height = 24.dp)
                .clip(CircleShape)
                .background(if (checked) accentColor else Color(0x34FFFFFF))
                .padding(3.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(18.dp)
                    .clip(CircleShape)
                    .background(Color.White),
            )
        }
    }
}
