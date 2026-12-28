package ai.astmora.workbench.launcher

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInRoot
import kotlin.math.hypot

internal enum class LauncherAppCategory(val label: String) {
    Social("社交"),
    Work("办公"),
    Media("影音"),
    Life("生活"),
    Tools("工具"),
}

internal object LauncherAppClassifier {
    private val CATEGORY_KEYWORDS: List<Pair<LauncherAppCategory, List<String>>> = listOf(
        LauncherAppCategory.Social to listOf(
            "tencent.mm", "mobileqq", "weibo", "xiaohongshu", "xhs", "telegram", "whatsapp",
            "discord", "twitter", "instagram", "facebook", "messenger", "soul", "momo",
            "微信", "qq", "微博", "小红书", "豆瓣", "贴吧", "知乎", "短信", "信息", "电话", "联系人",
        ),
        LauncherAppCategory.Work to listOf(
            "lark", "feishu", "dingtalk", "rimet", "wework", "wps", "office", "docs", "notion",
            "slack", "teams", "zoom", "mail", "outlook", "gmail", "astmora", "gemini", "grok",
            "deepseek", "doubao", "claude", "kimi", "chatgpt", "openai", "github", "termux",
            "飞书", "钉钉", "企业微信", "文档", "邮箱", "邮件", "会议", "笔记", "便签", "备忘录",
        ),
        LauncherAppCategory.Media to listOf(
            "douyin", "aweme", "bili", "music", "video", "youtube", "qishui", "spotify", "netflix",
            "iqiyi", "youku", "qqlive", "kugou", "kuwo", "cloudmusic", "qqmusic", "ximalaya",
            "camera", "gallery", "photos", "meitu", "capcut", "jianying",
            "抖音", "快手", "哔哩", "音乐", "视频", "影院", "相机", "相册", "图库", "剪映", "听书",
        ),
        LauncherAppCategory.Life to listOf(
            "taobao", "jingdong", "pinduoduo", "meituan", "ele", "alipay", "minimap", "baidumap",
            "didi", "ctrip", "mobileticket", "12306", "bank", "cmb", "icbc", "ccb", "stock",
            "weather", "health", "fitness", "delivery", "kfc", "starbucks", "dianping",
            "淘宝", "京东", "拼多多", "美团", "外卖", "饿了么", "支付宝", "地图", "高德", "滴滴",
            "携程", "火车", "银行", "自选股", "天气", "健康", "快递", "买菜", "大众点评",
        ),
    )

    fun classify(entry: LauncherAppEntry): LauncherAppCategory {
        val hay = "${entry.packageName} ${entry.label}".lowercase()
        for ((cat, keywords) in CATEGORY_KEYWORDS) {
            if (keywords.any { hay.contains(it) }) return cat
        }
        return LauncherAppCategory.Tools
    }
}

internal data class ContextPopoverPlacement(
    val xPx: Int,
    val yPx: Int,
    val opensAbove: Boolean,
)

/**
 * Computes exact screen-clamped coordinates for an anchored floating context popover next to
 * a long-pressed icon (opening above icons in the lower half / Dock and below icons near top).
 */
internal fun resolveContextPopoverPlacement(
    anchorLeft: Int,
    anchorTop: Int,
    anchorRight: Int,
    anchorBottom: Int,
    screenWidthPx: Int,
    screenHeightPx: Int,
    popoverWidthPx: Int,
    popoverHeightPx: Int,
    marginPx: Int,
    topSafePx: Int,
    bottomSafePx: Int,
    gapPx: Int,
): ContextPopoverPlacement {
    val anchorCx = (anchorLeft + anchorRight) / 2
    val rawX = anchorCx - popoverWidthPx / 2
    val maxX = (screenWidthPx - popoverWidthPx - marginPx).coerceAtLeast(marginPx)
    val x = rawX.coerceIn(marginPx, maxX)

    val spaceAbove = anchorTop - topSafePx - gapPx
    val spaceBelow = (screenHeightPx - bottomSafePx) - anchorBottom - gapPx
    val preferAbove = anchorTop > screenHeightPx / 2
    val opensAbove = when {
        preferAbove && spaceAbove >= popoverHeightPx -> true
        !preferAbove && spaceBelow >= popoverHeightPx -> false
        else -> spaceAbove >= spaceBelow
    }
    val rawY = if (opensAbove) {
        anchorTop - popoverHeightPx - gapPx
    } else {
        anchorBottom + gapPx
    }
    val maxY = (screenHeightPx - bottomSafePx - popoverHeightPx).coerceAtLeast(topSafePx)
    val y = rawY.coerceIn(topSafePx, maxY)
    return ContextPopoverPlacement(xPx = x, yPx = y, opensAbove = opensAbove)
}

internal enum class LauncherDragSource {
    HomeGrid,
    Dock,
    AppDrawer,
    HomeFolder,
}

@Immutable
internal data class ActiveLauncherDrag(
    val app: LauncherAppEntry? = null,
    val folder: LauncherFolderEntry? = null,
    val source: LauncherDragSource,
) {
    val displayLabel: String get() = app?.label ?: folder?.name.orEmpty()
    val isFolder: Boolean get() = folder != null
}

@Immutable
internal sealed interface LauncherDropTarget {
    data object RemoveFromHome : LauncherDropTarget
    data class FolderTile(val folderId: String, val folderName: String) : LauncherDropTarget
    data class MergeIntoNewFolder(val targetApp: LauncherAppEntry, val globalIndex: Int, val page: Int) : LauncherDropTarget
    data class DockSlot(val index: Int) : LauncherDropTarget
    data class HomeAppSlot(val globalIndex: Int, val page: Int) : LauncherDropTarget
    data class HomePageAppend(val page: Int, val appendIndex: Int) : LauncherDropTarget
}

internal data class DockDropResolution(
    val updatedDockPackages: List<String>,
    val evictedPackage: String?,
)

/**
 * Pure, unit-testable math for the infinite circular multi-page bottom Dock.
 */
internal object LauncherCircularDockMath {
    const val DOCK_PAGE_SIZE = 5
    const val CIRCULAR_VIRTUAL_PAGES = 10_000

    /**
     * Returns the starting virtual pager index positioned near the center of the virtual range
     * and aligned exactly to logical page 0, giving ~5,000 continuous circular swipes in either direction.
     */
    fun initialVirtualPage(realPageCount: Int): Int {
        if (realPageCount <= 1) return 0
        val mid = CIRCULAR_VIRTUAL_PAGES / 2
        return mid - (mid % realPageCount)
    }

    /** Maps any virtual pager index (positive or negative) into `[0, realPageCount - 1]`. */
    fun logicalPageIndex(virtualPage: Int, realPageCount: Int): Int {
        if (realPageCount <= 1) return 0
        val mod = virtualPage % realPageCount
        return if (mod < 0) mod + realPageCount else mod
    }

    /**
     * Computes the nearest virtual page index representing [targetLogicalPage] from
     * [currentVirtualPage] so programmatic jumps (e.g. tapping a Dock page dot or pressing Home)
     * animate along the shortest circular arc rather than rewinding across all pages.
     */
    fun shortestVirtualTargetForLogicalPage(
        currentVirtualPage: Int,
        targetLogicalPage: Int,
        realPageCount: Int,
    ): Int {
        if (realPageCount <= 1) return 0
        val normalizedTarget = logicalPageIndex(targetLogicalPage, realPageCount)
        val currentLogical = logicalPageIndex(currentVirtualPage, realPageCount)
        if (currentLogical == normalizedTarget) return currentVirtualPage

        val forwardDelta = (normalizedTarget - currentLogical + realPageCount) % realPageCount
        val backwardDelta = forwardDelta - realPageCount
        val shortestDelta = if (forwardDelta <= -backwardDelta) forwardDelta else backwardDelta
        return (currentVirtualPage + shortestDelta).coerceIn(0, CIRCULAR_VIRTUAL_PAGES - 1)
    }

    fun chunkDockPages(
        dockApps: List<LauncherAppEntry>,
        pageSize: Int = DOCK_PAGE_SIZE,
    ): List<List<LauncherAppEntry>> {
        if (dockApps.isEmpty() || pageSize <= 0) return emptyList()
        return dockApps.chunked(pageSize)
    }

    /**
     * Infers a crisp Chinese folder title when the user drags two apps together to form a new folder.
     */
    fun inferSmartFolderName(appA: LauncherAppEntry, appB: LauncherAppEntry): String {
        val buckets = listOf(
            "社交" to listOf("tencent.mm", "mobileqq", "weibo", "xiaohongshu", "xhs", "telegram", "whatsapp", "微信", "qq", "微博", "小红书"),
            "办公" to listOf("lark", "feishu", "dingtalk", "wework", "wps", "mail", "docs", "飞书", "钉钉", "企业微信", "邮件", "便签"),
            "影音" to listOf("douyin", "aweme", "bili", "music", "video", "youtube", "qishui", "抖音", "哔哩", "音乐", "视频", "汽水"),
            "购物" to listOf("taobao", "jingdong", "pinduoduo", "meituan", "ele", "alipay", "淘宝", "京东", "拼多多", "美团", "外卖", "支付宝"),
            "出行" to listOf("minimap", "baidumap", "didi", "ctrip", "mobileticket", "高德", "地图", "滴滴", "携程", "12306"),
            "AI" to listOf("astmora", "gemini", "grok", "openai", "deepseek", "doubao", "claude", "kimi"),
            "工具" to listOf("settings", "calculator", "clock", "calendar", "file", "gallery", "camera", "weather", "设置", "计算器", "时钟", "日历", "文件", "天气"),
        )
        fun categoryOf(entry: LauncherAppEntry): String? {
            val haystack = "${entry.packageName} ${entry.label}".lowercase()
            return buckets.firstOrNull { (_, keywords) -> keywords.any { haystack.contains(it) } }?.first
        }
        val catA = categoryOf(appA)
        val catB = categoryOf(appB)
        return when {
            catA != null && catA == catB -> catA
            catA != null -> catA
            catB != null -> catB
            else -> "文件夹"
        }
    }
}

/**
 * Pure, unit-testable drag-and-drop geometry and state resolution helpers.
 */
internal object LauncherDragMath {
    internal data class BoundsEntry<T>(
        val target: T,
        val left: Float,
        val top: Float,
        val right: Float,
        val bottom: Float,
    ) {
        fun contains(x: Float, y: Float, pad: Float = 0f): Boolean =
            x >= left - pad && x <= right + pad && y >= top - pad && y <= bottom + pad

        fun containsCenter(x: Float, y: Float, insetFraction: Float = 0.16f): Boolean {
            val dx = (right - left) * insetFraction
            val dy = (bottom - top) * insetFraction
            return x >= left + dx && x <= right - dx && y >= top + dy && y <= bottom - dy
        }

        fun distanceToCenter(x: Float, y: Float): Float {
            val cx = (left + right) * 0.5f
            val cy = (top + bottom) * 0.5f
            return hypot(x - cx, y - cy)
        }
    }

    /**
     * Resolves dropping [packageName] onto Dock slot [targetIndex] out of [maxDockCount] visible slots.
     * Returns the updated ordered Dock package list plus any 5th app displaced from the Dock so the
     * caller can cleanly return it to the Home grid rather than silently dropping it.
     */
    fun resolveDockDrop(
        currentDockPackages: List<String>,
        packageName: String,
        targetIndex: Int,
        maxDockCount: Int = 5,
    ): DockDropResolution {
        val pkg = packageName.trim()
        val deduped = currentDockPackages.map { it.trim() }.filter { it.isNotEmpty() }.distinct().toMutableList()
        if (pkg.isEmpty()) return DockDropResolution(deduped.take(maxDockCount), null)

        val wasInDock = deduped.remove(pkg)
        val clampedIdx = targetIndex.coerceIn(0, deduped.size)
        deduped.add(clampedIdx, pkg)

        val evicted = if (!wasInDock && deduped.size > maxDockCount) {
            deduped.removeAt(deduped.lastIndex)
        } else {
            null
        }
        return DockDropResolution(
            updatedDockPackages = deduped.take(maxDockCount),
            evictedPackage = evicted,
        )
    }

    /**
     * Resolves the highest-priority drop target at root-window coordinates `(x, y)`.
     * Priority:
     * 1. Top "移出主屏" pill (only when dragging from HomeGrid or Dock)
     * 2. Dock container / nearest Dock slot
     * 3. Folder tile center (merge app into Folder)
     * 4. Direct Home app slot hit (or nearest slot within snappy magnetic radius)
     * 5. Fallback append onto the active Home page (Page 1 or Page 2)
     */
    fun hitTestTarget(
        x: Float,
        y: Float,
        source: LauncherDragSource,
        activePage: Int,
        removeZone: BoundsEntry<Unit>?,
        dockContainer: BoundsEntry<Unit>?,
        dockSlots: List<BoundsEntry<Int>>,
        folderSlots: List<BoundsEntry<LauncherDropTarget.FolderTile>>,
        homeSlots: List<BoundsEntry<LauncherDropTarget.HomeAppSlot>>,
        appendIndexForPage: Int,
        magneticRadiusPx: Float,
    ): LauncherDropTarget? {
        if ((source == LauncherDragSource.HomeGrid ||
                source == LauncherDragSource.Dock ||
                source == LauncherDragSource.HomeFolder) &&
            removeZone != null &&
            removeZone.contains(x, y, pad = magneticRadiusPx * 0.35f)
        ) {
            return LauncherDropTarget.RemoveFromHome
        }

        if (source != LauncherDragSource.HomeFolder &&
            dockContainer != null &&
            dockContainer.contains(x, y, pad = magneticRadiusPx * 0.25f)
        ) {
            val nearestDock = dockSlots.minByOrNull { it.distanceToCenter(x, y) }
            if (nearestDock != null) {
                return LauncherDropTarget.DockSlot(nearestDock.target)
            }
        }

        // Only allow Folder / Home grid drops when viewing Home Page 1 or Extended Page 2
        if (activePage == 1 || activePage == 2) {
            val hitFolder = folderSlots.firstOrNull { it.containsCenter(x, y, insetFraction = 0.12f) }
            if (hitFolder != null) {
                return hitFolder.target
            }
            if (source == LauncherDragSource.HomeFolder) {
                return folderSlots.minByOrNull { it.distanceToCenter(x, y) }?.target
            }

            val pageSlots = homeSlots.filter { it.target.page == activePage }
            val directSlot = pageSlots.firstOrNull { it.contains(x, y, pad = 6f) }
            if (directSlot != null) {
                return directSlot.target
            }

            val nearestSlot = pageSlots
                .map { it to it.distanceToCenter(x, y) }
                .filter { it.second <= magneticRadiusPx }
                .minByOrNull { it.second }
                ?.first
            if (nearestSlot != null) {
                return nearestSlot.target
            }

            return LauncherDropTarget.HomePageAppend(page = activePage, appendIndex = appendIndexForPage)
        }

        return null
    }
}

/**
 * 120Hz zero-recomposition drag coordinator shared between Home Grid, Folders, Dock, and App Drawer.
 * - `fingerX` / `fingerY` are read ONLY inside the floating ghost's `graphicsLayer`.
 * - Target bounds live in plain non-State Maps (updated in-place on layout with zero snapshot churn).
 * - `hoveredTarget` updates ONLY when crossing between discrete targets.
 */
@Stable
internal class LauncherDragController {
    var activeDrag by mutableStateOf<ActiveLauncherDrag?>(null)
        private set

    var fingerX by mutableFloatStateOf(0f)
        private set

    var fingerY by mutableFloatStateOf(0f)
        private set

    var hoveredTarget by mutableStateOf<LauncherDropTarget?>(null)
        private set

    // Last observed root-window pointer coordinates from Root Box PointerEventPass.Initial
    private var lastRootPointerX = 0f
    private var lastRootPointerY = 0f

    // Store lightweight LayoutCoordinates refs during layout (ZERO boundsInRoot() matrix walks
    // during 120Hz scrolling/swiping!). Coordinates are projected lazily ONLY while activeDrag != null.
    private var removeZoneCoords: LayoutCoordinates? = null
    private var dockContainerCoords: LayoutCoordinates? = null
    private val dockSlotCoords = HashMap<Int, LayoutCoordinates>(8)
    private val folderSlotCoords = HashMap<String, Pair<String, LayoutCoordinates>>(16)
    private val homeSlotCoords = HashMap<Int, Pair<Int, LayoutCoordinates>>(32)

    fun recordRootPointer(x: Float, y: Float) {
        lastRootPointerX = x
        lastRootPointerY = y
        if (activeDrag != null) {
            fingerX = x
            fingerY = y
        }
    }

    fun registerRemoveZoneCoords(coords: LayoutCoordinates) {
        removeZoneCoords = coords
    }

    fun clearRemoveZoneBounds() {
        removeZoneCoords = null
    }

    fun registerDockContainerCoords(coords: LayoutCoordinates) {
        dockContainerCoords = coords
    }

    fun registerDockSlotCoords(index: Int, coords: LayoutCoordinates) {
        dockSlotCoords[index] = coords
    }

    fun registerFolderSlotCoords(folderId: String, folderName: String, coords: LayoutCoordinates) {
        folderSlotCoords[folderId] = folderName to coords
    }

    fun registerHomeSlotCoords(globalIndex: Int, page: Int, coords: LayoutCoordinates) {
        homeSlotCoords[globalIndex] = page to coords
    }

    fun pruneHomeSlots(validMaxExclusive: Int, validFolderIds: Set<String>) {
        homeSlotCoords.keys.removeAll { it >= validMaxExclusive }
        folderSlotCoords.keys.removeAll { !validFolderIds.contains(it) }
    }

    fun startDrag(app: LauncherAppEntry, source: LauncherDragSource) {
        fingerX = lastRootPointerX
        fingerY = lastRootPointerY
        activeDrag = ActiveLauncherDrag(app = app, folder = null, source = source)
        hoveredTarget = null
    }

    fun startFolderDrag(folder: LauncherFolderEntry) {
        fingerX = lastRootPointerX
        fingerY = lastRootPointerY
        activeDrag = ActiveLauncherDrag(app = null, folder = folder, source = LauncherDragSource.HomeFolder)
        hoveredTarget = null
    }

    /**
     * Promotes a steady HomeAppSlot hover into [LauncherDropTarget.MergeIntoNewFolder] once the
     * user dwells over another icon's center, enabling authentic drag-to-create-folder without
     * interfering with quick drag-reorder passes.
     */
    fun promoteHoverToMerge(targetApp: LauncherAppEntry, globalIndex: Int, page: Int): Boolean {
        val cur = hoveredTarget
        if (cur is LauncherDropTarget.MergeIntoNewFolder && cur.targetApp.packageName == targetApp.packageName) {
            return false
        }
        hoveredTarget = LauncherDropTarget.MergeIntoNewFolder(targetApp, globalIndex, page)
        return true
    }

    fun isFingerInsideHomeSlotCenter(globalIndex: Int, rootWidthPx: Float = 0f): Boolean {
        val pair = homeSlotCoords[globalIndex] ?: return false
        val entry = projectIfVisible(pair.second, rootWidthPx, globalIndex) ?: return false
        return entry.containsCenter(fingerX, fingerY, insetFraction = 0.18f)
    }

    private fun <T> projectIfVisible(
        coords: LayoutCoordinates?,
        rootWidthPx: Float,
        target: T,
    ): LauncherDragMath.BoundsEntry<T>? {
        val c = coords ?: return null
        if (!c.isAttached) return null
        val b = c.boundsInRoot()
        if (b.width <= 0f || b.height <= 0f) return null
        if (rootWidthPx > 1f && (b.right <= 0f || b.left >= rootWidthPx)) return null
        return LauncherDragMath.BoundsEntry(target, b.left, b.top, b.right, b.bottom)
    }

    /**
     * Re-evaluates hovered drop target at current finger coordinates.
     * Projects LayoutCoordinates lazily ONLY while a drag is actively in progress.
     * Returns `true` if the discrete target changed (so caller can fire a subtle haptic tick).
     */
    fun refreshHoverTarget(
        activePage: Int,
        appendIndexForPage: Int,
        magneticRadiusPx: Float,
        rootWidthPx: Float = 0f,
    ): Boolean {
        val drag = activeDrag ?: return false
        val rem = projectIfVisible(removeZoneCoords, rootWidthPx, Unit)
        val dock = projectIfVisible(dockContainerCoords, rootWidthPx, Unit)
        val dockList = ArrayList<LauncherDragMath.BoundsEntry<Int>>(dockSlotCoords.size)
        for ((idx, coords) in dockSlotCoords) {
            projectIfVisible(coords, rootWidthPx, idx)?.let { dockList.add(it) }
        }
        val folderList = ArrayList<LauncherDragMath.BoundsEntry<LauncherDropTarget.FolderTile>>(folderSlotCoords.size)
        for ((id, pair) in folderSlotCoords) {
            val (name, coords) = pair
            projectIfVisible(coords, rootWidthPx, LauncherDropTarget.FolderTile(id, name))?.let {
                folderList.add(it)
            }
        }
        val homeList = ArrayList<LauncherDragMath.BoundsEntry<LauncherDropTarget.HomeAppSlot>>(homeSlotCoords.size)
        for ((globalIdx, pair) in homeSlotCoords) {
            val (page, coords) = pair
            if (page == activePage) {
                projectIfVisible(coords, rootWidthPx, LauncherDropTarget.HomeAppSlot(globalIdx, page))?.let {
                    homeList.add(it)
                }
            }
        }
        val next = LauncherDragMath.hitTestTarget(
            x = fingerX,
            y = fingerY,
            source = drag.source,
            activePage = activePage,
            removeZone = rem,
            dockContainer = dock,
            dockSlots = dockList,
            folderSlots = folderList,
            homeSlots = homeList,
            appendIndexForPage = appendIndexForPage,
            magneticRadiusPx = magneticRadiusPx,
        )
        // Preserve an already-armed MergeIntoNewFolder while finger stays inside that exact icon's center
        val cur = hoveredTarget
        if (cur is LauncherDropTarget.MergeIntoNewFolder &&
            next is LauncherDropTarget.HomeAppSlot &&
            next.globalIndex == cur.globalIndex &&
            next.page == cur.page &&
            isFingerInsideHomeSlotCenter(cur.globalIndex, rootWidthPx)
        ) {
            return false
        }
        val changed = next != hoveredTarget
        if (changed) {
            hoveredTarget = next
        }
        return changed
    }

    fun finishDrag(): Pair<ActiveLauncherDrag, LauncherDropTarget?>? {
        val drag = activeDrag ?: return null
        val target = hoveredTarget
        activeDrag = null
        hoveredTarget = null
        return drag to target
    }

    fun cancelDrag() {
        activeDrag = null
        hoveredTarget = null
    }
}
