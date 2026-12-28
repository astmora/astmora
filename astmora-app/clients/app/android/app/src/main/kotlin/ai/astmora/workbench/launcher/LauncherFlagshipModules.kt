package ai.astmora.workbench.launcher

import android.content.Context
import android.content.Intent
import android.widget.Toast
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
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
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import ai.astmora.workbench.AstmoraRobotProfileStore
import ai.astmora.workbench.ControlDeviceItem
import ai.astmora.workbench.MainActivity
import ai.astmora.workbench.R
import ai.astmora.workbench.RemoteControlApi
import ai.astmora.workbench.RemoteDesktopActivity
import ai.astmora.workbench.ServerEndpointStore
import kotlinx.coroutines.launch

/**
 * Astmora Native Obsidian Liquid-Glass Command & Multi-Device Desktop Card.
 * 100% visually unified with the dark OLED wallpaper & frosted Dock — shows live online
 * Mesh PCs/devices with 1-tap Remote Desktop launch plus quick AI skills & StandBy access.
 * Fetches control devices lazily ONLY when the hosting page is settled (zero mid-swipe jank).
 */
@Composable
internal fun AstmoraNativeDesktopCard(
    context: Context,
    glass: LauncherGlassPalette,
    hostConnected: Boolean,
    skills: List<LauncherSkill>,
    active: Boolean,
    onRunSkill: (String) -> Unit,
    onOpenAiAssistant: () -> Unit,
    onOpenStandBy: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    var devices by remember { mutableStateOf<List<ControlDeviceItem>>(emptyList()) }
    var lastRefreshMs by remember { mutableLongStateOf(0L) }
    var refreshing by remember { mutableStateOf(false) }

    fun refreshDevices(force: Boolean) {
        if (refreshing) return
        val now = System.currentTimeMillis()
        if (!force && now - lastRefreshMs < 20_000L && devices.isNotEmpty()) return
        if (ServerEndpointStore.activeHostSpace(context) == null) {
            devices = emptyList()
            return
        }
        refreshing = true
        scope.launch {
            val fetched = RemoteControlApi.fetchControlDevices(context, refresh = force).getOrDefault(emptyList())
            devices = fetched.filter { !it.isLocal }
            lastRefreshMs = System.currentTimeMillis()
            refreshing = false
        }
    }

    LaunchedEffect(active, hostConnected) {
        if (active) {
            refreshDevices(force = false)
        }
    }

    val onlineRemotes = remember(devices) { devices.filter { it.online } }
    val robotProfile by AstmoraRobotProfileStore.profile.collectAsState()
    val cardAccent = if (robotProfile.isGirl) Color(0xFFFB7185) else Color(0xFF38BDF8)
    val cardAccentBright = if (robotProfile.isGirl) Color(0xFFFDA4AF) else Color(0xFF7DD3FC)
    val cardShape = RoundedCornerShape(24.dp)

    Column(
        verticalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier
            .fillMaxWidth()
            .liquidGlassSurface(
                shape = cardShape,
                brush = glass.cardBrush,
                rimBrush = glass.rimBrush,
                borderWidth = 0.65.dp,
            )
            .padding(horizontal = 15.dp, vertical = 14.dp),
    ) {
        // Header: Live Mesh Multi-Device Status + Quick Refresh / Workbench
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Box(
                modifier = Modifier
                    .size(8.dp)
                    .clip(CircleShape)
                    .background(
                        when {
                            onlineRemotes.isNotEmpty() || hostConnected -> Color(0xFF34D399)
                            else -> Color(0xFF64748B)
                        },
                    ),
            )
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = "Astmora 多端中控",
                    color = Color(0xF5FFFFFF),
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.SemiBold,
                )
                Text(
                    text = when {
                        onlineRemotes.isNotEmpty() -> "已发现 ${onlineRemotes.size} 台在线远程设备，轻点直连桌面"
                        hostConnected -> "已连接主控服务，可随时语音控屏或调用技能"
                        else -> "本机离线快路径待命，可在工作台配对 PC / 主机"
                    },
                    color = Color(0xA8CBD5E1),
                    fontSize = 11.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            GlassIconButton(
                iconRes = R.drawable.ic_lucide_refresh_cw,
                contentDescription = "刷新设备",
                size = 30.dp,
                iconSize = 13.dp,
            ) { refreshDevices(force = true) }
        }

        // Live Online Remote PCs / Devices (1-Tap Remote Desktop!)
        if (onlineRemotes.isNotEmpty()) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState()),
            ) {
                onlineRemotes.take(4).forEach { dev ->
                    val pillShape = RoundedCornerShape(14.dp)
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(7.dp),
                        modifier = Modifier
                            .clip(pillShape)
                            .background(cardAccent.copy(alpha = 0.18f))
                            .border(0.65.dp, cardAccentBright.copy(alpha = 0.44f), pillShape)
                            .clickable { RemoteDesktopActivity.launch(context, dev) }
                            .padding(horizontal = 11.dp, vertical = 8.dp),
                    ) {
                        Icon(
                            painter = painterResource(
                                if (dev.isPhone) R.drawable.ic_lucide_monitor_smartphone else R.drawable.ic_lucide_server,
                            ),
                            contentDescription = null,
                            tint = cardAccentBright,
                            modifier = Modifier.size(14.dp),
                        )
                        Column {
                            Text(
                                text = dev.name.ifBlank { dev.id },
                                color = Color.White,
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Medium,
                                maxLines = 1,
                            )
                            Text(
                                text = "${dev.hostPlatform.uppercase()} · 远控",
                                color = cardAccentBright.copy(alpha = 0.82f),
                                fontSize = 9.5.sp,
                                maxLines = 1,
                            )
                        }
                    }
                }
            }
        }

        // Sleek 3-Pill Native Quick Actions (User Custom Skills or Core Hub Actions)
        val quickSkills = remember(skills) { skills.take(2) }
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            if (quickSkills.isNotEmpty()) {
                quickSkills.forEach { sk ->
                    NativeCardQuickPill(
                        label = sk.title,
                        iconRes = resolveHubIconRes(sk.iconKey),
                        accent = glass.accent,
                        modifier = Modifier.weight(1f),
                    ) { onRunSkill(sk.command) }
                }
            } else {
                NativeCardQuickPill(
                    label = "AI 语音操控",
                    iconRes = R.drawable.ic_lucide_sparkles,
                    accent = glass.accent,
                    modifier = Modifier.weight(1f),
                ) { onOpenAiAssistant() }
                NativeCardQuickPill(
                    label = "活体桌搭",
                    iconRes = R.drawable.ic_lucide_monitor_smartphone,
                    accent = null,
                    modifier = Modifier.weight(1f),
                ) { onOpenStandBy() }
            }
            NativeCardQuickPill(
                label = "工作台",
                iconRes = R.drawable.ic_lucide_layout_grid,
                accent = null,
                modifier = Modifier.weight(1f),
            ) {
                runCatching {
                    context.startActivity(
                        Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                    )
                }
            }
        }
    }
}

@Composable
private fun NativeCardQuickPill(
    label: String,
    iconRes: Int,
    accent: Color?,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val shape = RoundedCornerShape(14.dp)
    SpringPressableBox(pressedScale = 0.95f, onClick = onClick, modifier = modifier) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp, Alignment.CenterHorizontally),
            modifier = Modifier
                .fillMaxWidth()
                .height(36.dp)
                .clip(shape)
                .background(accent?.copy(alpha = 0.22f) ?: Color(0x18FFFFFF))
                .border(0.6.dp, accent?.copy(alpha = 0.48f) ?: Color(0x26FFFFFF), shape)
                .padding(horizontal = 8.dp),
        ) {
            Icon(
                painter = painterResource(iconRes),
                contentDescription = null,
                tint = if (accent != null) Color(0xFFE0F2FE) else Color(0xE8FFFFFF),
                modifier = Modifier.size(13.5.dp),
            )
            Text(
                text = label,
                color = Color.White,
                fontSize = 11.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/**
 * Visual Multi-Page Circular Dock Editor:
 * Inspect every Dock page (1..4), reorder/remove icons on each page, or 1-tap add any app
 * directly into the selected Dock page.
 */
@Composable
internal fun LauncherDockManagerSheet(
    context: Context,
    dockApps: List<LauncherAppEntry>,
    allApps: List<LauncherAppEntry>,
    dockPageCount: Int,
    glass: LauncherGlassPalette,
    onDismiss: () -> Unit,
    onUpdateDockPackages: (List<String>) -> Unit,
) {
    val pages = dockPageCount.coerceIn(1, 4)
    val maxSlots = pages * LauncherCircularDockMath.DOCK_PAGE_SIZE
    var selectedPage by remember(pages) { mutableIntStateOf(0) }
    var searchQuery by remember { mutableStateOf("") }

    val currentPackages = remember(dockApps) { dockApps.map { it.packageName } }
    val currentSet = remember(currentPackages) { currentPackages.toSet() }
    val pageStart = (selectedPage.coerceIn(0, pages - 1)) * LauncherCircularDockMath.DOCK_PAGE_SIZE
    val pageApps = remember(dockApps, pageStart) {
        dockApps.drop(pageStart).take(LauncherCircularDockMath.DOCK_PAGE_SIZE)
    }
    val candidateApps = remember(allApps, searchQuery, currentSet) {
        LauncherAppRepository.filterApps(allApps, searchQuery)
            .filterNot { currentSet.contains(it.packageName) }
    }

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
                .heightIn(max = 620.dp)
                .clip(sheetShape)
                .background(glass.sheetSurface)
                .border(0.85.dp, glass.rimBrush, sheetShape)
                .clickable(enabled = false) {}
                .navigationBarsPadding()
                .imePadding()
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
                    Text("管理循环底栏应用", color = Color.White, fontSize = 16.sp, fontWeight = FontWeight.SemiBold)
                    Text(
                        text = "当前共 $pages 页（每页 5 个），左右滑底栏无限循环切换",
                        color = Color(0x99CBD5E1),
                        fontSize = 11.5.sp,
                    )
                }
                GlassActionPill(label = "完成") { onDismiss() }
            }

            // Dock Page Tabs (Page 1 .. Page N)
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                repeat(pages) { p ->
                    val selected = selectedPage == p
                    val tabShape = RoundedCornerShape(12.dp)
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .weight(1f)
                            .height(34.dp)
                            .clip(tabShape)
                            .background(if (selected) glass.accent.copy(alpha = 0.28f) else Color(0x16FFFFFF))
                            .border(
                                0.8.dp,
                                if (selected) glass.accent.copy(alpha = 0.78f) else Color(0x22FFFFFF),
                                tabShape,
                            )
                            .clickable { selectedPage = p },
                    ) {
                        Text(
                            text = "第 ${p + 1} 页",
                            color = if (selected) Color.White else Color(0xB8FFFFFF),
                            fontSize = 12.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                        )
                    }
                }
            }

            // Active Dock Page 5-Slot Preview Strip with 1-tap Move Left/Right & Remove
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(20.dp))
                    .background(Color(0x1AFFFFFF))
                    .border(0.65.dp, Color(0x2AFFFFFF), RoundedCornerShape(20.dp))
                    .padding(horizontal = 10.dp, vertical = 10.dp),
            ) {
                pageApps.forEachIndexed { localIdx, app ->
                    val globalIdx = pageStart + localIdx
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(5.dp),
                        modifier = Modifier.weight(1f),
                    ) {
                        Box(contentAlignment = Alignment.TopEnd) {
                            HomeAppIconTile(
                                context = context,
                                entry = app,
                                showLabel = true,
                                iconSize = 44.dp,
                                badgeStyle = LauncherBadgeStyle.Hidden,
                            )
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(18.dp)
                                    .clip(CircleShape)
                                    .background(Color(0xD8EF4444))
                                    .clickable {
                                        val next = currentPackages.filterNot { it == app.packageName }
                                        onUpdateDockPackages(next)
                                    },
                            ) {
                                Text("✕", color = Color.White, fontSize = 9.5.sp, fontWeight = FontWeight.Bold)
                            }
                        }
                        Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                            if (globalIdx > 0) {
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .clip(CircleShape)
                                        .background(Color(0x26FFFFFF))
                                        .clickable {
                                            val moved = AstmoraLauncherPreferences.reorderPackage(currentPackages, app.packageName, -1)
                                            onUpdateDockPackages(moved)
                                        }
                                        .padding(horizontal = 6.dp, vertical = 2.dp),
                                ) {
                                    Text("←", color = Color.White, fontSize = 10.sp)
                                }
                            }
                            if (globalIdx < currentPackages.lastIndex) {
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .clip(CircleShape)
                                        .background(Color(0x26FFFFFF))
                                        .clickable {
                                            val moved = AstmoraLauncherPreferences.reorderPackage(currentPackages, app.packageName, 1)
                                            onUpdateDockPackages(moved)
                                        }
                                        .padding(horizontal = 6.dp, vertical = 2.dp),
                                ) {
                                    Text("→", color = Color.White, fontSize = 10.sp)
                                }
                            }
                        }
                    }
                }
                repeat((LauncherCircularDockMath.DOCK_PAGE_SIZE - pageApps.size).coerceAtLeast(0)) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .weight(1f)
                            .height(74.dp)
                            .clip(RoundedCornerShape(14.dp))
                            .border(0.7.dp, Color(0x26FFFFFF), RoundedCornerShape(14.dp)),
                    ) {
                        Text("空位", color = Color(0x55FFFFFF), fontSize = 10.sp)
                    }
                }
            }

            // Searchable App Picker to add directly to selected Dock page
            val searchShape = CircleShape
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .height(40.dp)
                    .clip(searchShape)
                    .background(Color(0x1EFFFFFF))
                    .border(0.55.dp, Color(0x2AFFFFFF), searchShape)
                    .padding(horizontal = 14.dp),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_search),
                    contentDescription = null,
                    tint = Color(0x88FFFFFF),
                    modifier = Modifier.size(14.dp),
                )
                Box(modifier = Modifier.weight(1f)) {
                    if (searchQuery.isEmpty()) {
                        Text("搜索并点选应用添加到第 ${selectedPage + 1} 页底栏…", color = Color(0x75FFFFFF), fontSize = 12.sp)
                    }
                    BasicTextField(
                        value = searchQuery,
                        onValueChange = { searchQuery = it },
                        singleLine = true,
                        textStyle = TextStyle(color = Color.White, fontSize = 13.sp),
                        cursorBrush = SolidColor(Color.White),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }

            LazyVerticalGrid(
                columns = GridCells.Fixed(4),
                verticalArrangement = Arrangement.spacedBy(12.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                contentPadding = PaddingValues(bottom = 16.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f),
            ) {
                items(candidateApps, key = { it.packageName }) { app ->
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                        modifier = Modifier
                            .clip(RoundedCornerShape(14.dp))
                            .background(Color(0x12FFFFFF))
                            .clickable {
                                val insertIdx = (pageStart + pageApps.size).coerceAtMost(currentPackages.size)
                                val res = LauncherDragMath.resolveDockDrop(
                                    currentDockPackages = currentPackages,
                                    packageName = app.packageName,
                                    targetIndex = insertIdx.coerceAtMost(maxSlots - 1),
                                    maxDockCount = maxSlots,
                                )
                                onUpdateDockPackages(res.updatedDockPackages)
                                Toast.makeText(
                                    context,
                                    "已将「${app.label}」加入底栏第 ${selectedPage + 1} 页",
                                    Toast.LENGTH_SHORT,
                                ).show()
                            }
                            .padding(vertical = 8.dp, horizontal = 4.dp),
                    ) {
                        HomeAppIconTile(
                            context = context,
                            entry = app,
                            showLabel = true,
                            iconSize = 44.dp,
                            badgeStyle = LauncherBadgeStyle.Hidden,
                        )
                    }
                }
            }
        }
    }
}
