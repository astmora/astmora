package ai.astmora.workbench.launcher

import android.app.Activity
import android.appwidget.AppWidgetProviderInfo
import android.content.Context
import android.content.Intent
import android.graphics.Rect
import android.view.View
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.DrawableRes
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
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
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Velocity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import ai.astmora.workbench.AstmoraAccessibilityService
import ai.astmora.workbench.MainActivity
import ai.astmora.workbench.R

internal enum class AppDrawerTab(val label: String) {
    All("全部"),
    Recent("最近"),
    Pinned("已固定"),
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
    onQueryChange: (String) -> Unit,
    onDragDeltaPx: (Float) -> Unit = {},
    onDragRelease: (Float) -> Unit = {},
    onDismiss: () -> Unit,
    onLaunchApp: (LauncherAppEntry, View, Rect?) -> Unit,
    onLongPressApp: (LauncherAppEntry) -> Unit,
    onRunCommand: (String) -> Unit = {},
    onOpenCustomize: () -> Unit,
) {
    val gridState = rememberLazyGridState()
    var activeTab by remember { mutableStateOf(AppDrawerTab.All) }

    val visibleApps = remember(apps, query, activeTab, pinnedDockPackages, pinnedHomePackages, recentPackages, hiddenPackages) {
        val sorted = LauncherAppRepository.sortAppsWithRecents(apps, recentPackages, pinnedDockPackages)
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
        }
    }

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

        // Clean Full-Width Frosted Spotlight Search Pill (no awkward side button!)
        val searchShape = CircleShape
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .height(44.dp)
                .clip(searchShape)
                .background(Color(0x1EFFFFFF))
                .border(0.55.dp, Color(0x28FFFFFF), searchShape)
                .padding(horizontal = 16.dp),
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_lucide_search),
                contentDescription = "搜索",
                tint = Color(0x99FFFFFF),
                modifier = Modifier.size(16.dp),
            )
            Box(
                contentAlignment = Alignment.CenterStart,
                modifier = Modifier.weight(1f),
            ) {
                if (query.isEmpty()) {
                    Text(
                        text = "搜索应用、技能，或直接对 Astmora 下指令",
                        color = Color(0x80FFFFFF),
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
                    modifier = Modifier.fillMaxWidth(),
                )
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

        // Sleek iOS-style Segmented Capsule Track
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(2.dp),
                modifier = Modifier
                    .clip(CircleShape)
                    .background(Color(0x14FFFFFF))
                    .padding(3.dp),
            ) {
                AppDrawerTab.entries.forEach { tab ->
                    val selected = activeTab == tab
                    Box(
                        modifier = Modifier
                            .clip(CircleShape)
                            .background(if (selected) Color(0x2EFFFFFF) else Color.Transparent)
                            .clickable { activeTab = tab }
                            .padding(horizontal = 13.dp, vertical = 5.dp),
                    ) {
                        Text(
                            text = tab.label,
                            color = if (selected) Color.White else Color(0x99FFFFFF),
                            fontSize = 12.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                        )
                    }
                }
            }
            Spacer(modifier = Modifier.weight(1f))
            Text(
                text = "${visibleApps.size} 个应用",
                color = Color(0x78FFFFFF),
                fontSize = 11.5.sp,
            )
            if (hiddenPackages.isNotEmpty()) {
                Text(
                    text = "· 隐藏 ${hiddenPackages.size}",
                    color = Color(0xB8FFFFFF),
                    fontSize = 11.5.sp,
                    modifier = Modifier.clickable {
                        onDismiss()
                        onOpenCustomize()
                    },
                )
            }
        }

        // Unified Spotlight Results: Matched Skills / Actions + 1-Tap Astmora Command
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
                        .background(Color(0x22FFFFFF))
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

        if (visibleApps.isEmpty()) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f),
            ) {
                Text(
                    text = if (query.isNotBlank()) "无匹配应用，可直接点上方技能或交由 Astmora 执行" else "暂无应用",
                    color = Color(0x88FFFFFF),
                    fontSize = 12.5.sp,
                )
            }
        } else {
            LazyVerticalGrid(
                state = gridState,
                columns = GridCells.Fixed(4),
                verticalArrangement = Arrangement.spacedBy(22.dp),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                contentPadding = PaddingValues(top = 8.dp, bottom = 32.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f)
                    .nestedScroll(drawerNestedScroll),
            ) {
                items(visibleApps, key = { it.packageName }) { app ->
                    InteractiveAppIconTile(
                        context = context,
                        entry = app,
                        showLabel = true,
                        iconSize = 55.dp,
                        floatingOnWallpaper = true,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(vertical = 2.dp),
                        onLaunch = onLaunchApp,
                        onLongPress = onLongPressApp,
                    )
                }
            }
        }
    }
}

@Composable
internal fun LauncherAppActionSheet(
    context: Context,
    app: LauncherAppEntry,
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
                .clip(sheetShape)
                .background(glass.sheetSurface)
                .border(0.85.dp, glass.rimBrush, sheetShape)
                .clickable(enabled = false) {}
                .navigationBarsPadding()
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

            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                HomeAppIconTile(
                    context = context,
                    entry = app,
                    showLabel = false,
                    iconSize = 48.dp,
                )
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = app.label,
                        color = Color.White,
                        fontSize = 16.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = app.packageName,
                        color = Color(0x88CBD5E1),
                        fontSize = 11.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                GlassActionPill(label = "关闭") { onDismiss() }
            }

            if (shortcuts.isNotEmpty()) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(16.dp))
                        .background(Color(0x16FFFFFF))
                        .border(0.75.dp, Color(0x22FFFFFF), RoundedCornerShape(16.dp))
                        .padding(10.dp),
                ) {
                    Text(
                        text = "快捷方式",
                        color = glass.accent,
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    shortcuts.forEach { sc ->
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(11.dp))
                                .background(Color(0x18FFFFFF))
                                .clickable {
                                    onDismiss()
                                    if (!LauncherAppRepository.launchShortcut(context, sc)) {
                                        Toast.makeText(context, "无法启动快捷方式", Toast.LENGTH_SHORT).show()
                                    }
                                }
                                .padding(horizontal = 11.dp, vertical = 9.dp),
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_zap),
                                contentDescription = null,
                                tint = glass.accent,
                                modifier = Modifier.size(14.dp),
                            )
                            Text(
                                text = sc.label,
                                color = Color.White,
                                fontSize = 13.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
            }

            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                SheetActionButton(
                    label = if (isPinnedDock) "取消底栏固定" else "固定到底栏",
                    accent = if (isPinnedDock) Color(0xFF06B6D4) else null,
                    modifier = Modifier.weight(1f),
                ) {
                    onToggleDockPin()
                    onDismiss()
                }
                SheetActionButton(
                    label = if (isPinnedHome) "移出桌面页" else "放到桌面页",
                    accent = if (isPinnedHome) Color(0xFF10B981) else null,
                    modifier = Modifier.weight(1f),
                ) {
                    onToggleHomePin()
                    onDismiss()
                }
            }

            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                SheetActionButton(
                    label = "放入桌面文件夹",
                    iconRes = R.drawable.ic_lucide_folder,
                    accent = glass.accent,
                    modifier = Modifier.weight(1f),
                ) {
                    onDismiss()
                    onAddToFolder()
                }
            }

            if (showReorderControls && isPinnedHome) {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    SheetActionButton(label = "向前移一位", modifier = Modifier.weight(1f)) {
                        onMoveHomeApp(-1)
                    }
                    SheetActionButton(label = "向后移一位", modifier = Modifier.weight(1f)) {
                        onMoveHomeApp(1)
                    }
                }
            }

            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                SheetActionButton(label = "应用信息", modifier = Modifier.weight(1f)) {
                    onDismiss()
                    LauncherAppRepository.openAppInfo(context, app.packageName)
                }
                if (!app.isSelf) {
                    SheetActionButton(
                        label = if (isHidden) "取消隐藏" else "隐藏应用",
                        modifier = Modifier.weight(1f),
                    ) {
                        onToggleHidden()
                        onDismiss()
                    }
                }
                if (!app.isSelf && !app.isSystemApp) {
                    SheetActionButton(
                        label = "卸载",
                        accent = Color(0xFFEF4444),
                        modifier = Modifier.weight(0.85f),
                    ) {
                        onDismiss()
                        LauncherAppRepository.uninstallApp(context, app.packageName)
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun LauncherCustomizeSheet(
    context: Context,
    config: LauncherConfig,
    installedApps: List<LauncherAppEntry>,
    glass: LauncherGlassPalette,
    onDismiss: () -> Unit,
    onOpenWidgetPicker: () -> Unit,
    onOpenNewFolder: () -> Unit = {},
    onOpenStandBy: () -> Unit = {},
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

            // Quick Actions with Lucide Vector Icons
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                SheetActionButton(
                    label = "黑曜石专属壁纸",
                    iconRes = R.drawable.ic_lucide_sparkles,
                    accent = glass.accent,
                    modifier = Modifier.weight(1f),
                ) {
                    onDismiss()
                    scope.launch {
                        val ok = withContext(Dispatchers.IO) {
                            AstmoraLauncherController.applyBuiltInObsidianWallpaper(context)
                        }
                        Toast.makeText(
                            context,
                            if (ok) "已应用 Astmora 黑曜石液态玻璃壁纸" else "应用壁纸失败",
                            Toast.LENGTH_SHORT,
                        ).show()
                    }
                }
                SheetActionButton(
                    label = "更换系统壁纸",
                    iconRes = R.drawable.ic_lucide_palette,
                    modifier = Modifier.weight(1f),
                ) {
                    onDismiss()
                    if (!AstmoraLauncherController.openWallpaperPicker(context)) {
                        Toast.makeText(context, "无法打开系统壁纸选择器", Toast.LENGTH_SHORT).show()
                    }
                }
            }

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
                title = "桌面下滑展开系统通知栏",
                subtitle = "在主页顶部下滑直接拉下通知中心",
                checked = config.swipeDownNotifications,
                accentColor = glass.accent,
            ) { next ->
                AstmoraLauncherPreferences.setSwipeDownNotifications(context, next)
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
                    val cardShape = RoundedCornerShape(18.dp)
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .liquidGlassSurface(cardShape, glass.cardBrush, glass.rimBrush)
                            .clickable {
                                onDismiss()
                                onPickWidget(item.provider)
                            }
                            .padding(horizontal = 12.dp, vertical = 10.dp),
                    ) {
                        HomeAppIconTile(
                            context = context,
                            entry = LauncherAppEntry(item.packageName, "", item.appLabel),
                            showLabel = false,
                            iconSize = 44.dp,
                        )
                        Column(
                            verticalArrangement = Arrangement.spacedBy(2.dp),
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
                                fontSize = 11.5.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_plus),
                            contentDescription = "添加",
                            tint = glass.accent,
                            modifier = Modifier.size(18.dp),
                        )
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
