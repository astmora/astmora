package ai.astmora.workbench.launcher

import android.content.Context
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json

internal enum class LauncherBackdropStyle(val key: String, val label: String) {
    Translucent("translucent", "通透壁纸"),
    Balanced("balanced", "平衡毛玻璃"),
    Immersive("immersive", "深邃沉浸");

    companion object {
        fun fromKey(raw: String?): LauncherBackdropStyle =
            entries.firstOrNull { it.key.equals(raw?.trim(), ignoreCase = true) } ?: Balanced
    }
}

internal enum class LauncherBadgeStyle(val key: String, val label: String) {
    Count("count", "数字角标"),
    Dot("dot", "极简红点"),
    Hidden("hidden", "关闭");

    companion object {
        fun fromKey(raw: String?): LauncherBadgeStyle =
            entries.firstOrNull { it.key.equals(raw?.trim(), ignoreCase = true) } ?: Count
    }
}

internal enum class LauncherSwipeDownAction(val key: String, val label: String) {
    Notifications("notifications", "通知栏"),
    Search("search", "全局搜索"),
    Disabled("disabled", "关闭");

    companion object {
        fun fromKey(raw: String?): LauncherSwipeDownAction =
            entries.firstOrNull { it.key.equals(raw?.trim(), ignoreCase = true) } ?: Notifications
    }
}

internal enum class LauncherClockStyle(val key: String, val label: String) {
    Editorial("editorial", "流光"),
    Stacked("stacked", "海报"),
    Flip("flip", "翻页"),
    Minimal("minimal", "极简");

    fun next(): LauncherClockStyle = when (this) {
        Editorial -> Stacked
        Stacked -> Flip
        Flip -> Minimal
        Minimal -> Editorial
    }

    companion object {
        fun fromKey(raw: String?): LauncherClockStyle =
            entries.firstOrNull { it.key.equals(raw?.trim(), ignoreCase = true) } ?: Editorial
    }
}

internal enum class LauncherIconShape(val key: String, val label: String) {
    Squircle("squircle", "方圆"),
    Rounded("rounded", "微方"),
    Circle("circle", "圆形"),
    Pebble("pebble", "鹅卵石");

    companion object {
        fun fromKey(raw: String?): LauncherIconShape =
            entries.firstOrNull { it.key.equals(raw?.trim(), ignoreCase = true) } ?: Squircle
    }
}

internal data class SmartOrganizePlan(
    val folders: List<LauncherFolderEntry>,
    val remainingLoosePackages: List<String>,
    val groupedCount: Int,
)

internal enum class LauncherWidgetSize(val key: String, val label: String, val heightDp: Int, val spanColumns: Int = 2) {
    Compact("compact", "紧凑 4×1", 96, spanColumns = 2),
    HalfSquare("half_square", "半宽 2×2", 168, spanColumns = 1),
    Medium("medium", "标准 4×2", 172, spanColumns = 2),
    Tall("tall", "宽大 4×3", 272, spanColumns = 2);

    fun next(): LauncherWidgetSize = when (this) {
        Compact -> HalfSquare
        HalfSquare -> Medium
        Medium -> Tall
        Tall -> Compact
    }

    companion object {
        fun fromKey(raw: String?): LauncherWidgetSize =
            entries.firstOrNull { it.key.equals(raw?.trim(), ignoreCase = true) } ?: Medium
    }
}

/**
 * Groups desktop widgets into visual rows so two consecutive [LauncherWidgetSize.HalfSquare]
 * widgets sit cleanly side-by-side (2×2 + 2×2), while full-width widgets occupy their own row.
 */
internal fun groupWidgetsIntoRows(widgets: List<LauncherWidgetEntry>): List<List<LauncherWidgetEntry>> {
    if (widgets.isEmpty()) return emptyList()
    val rows = ArrayList<List<LauncherWidgetEntry>>()
    var i = 0
    while (i < widgets.size) {
        val cur = widgets[i]
        if (cur.size == LauncherWidgetSize.HalfSquare &&
            i + 1 < widgets.size &&
            widgets[i + 1].size == LauncherWidgetSize.HalfSquare
        ) {
            rows.add(listOf(cur, widgets[i + 1]))
            i += 2
        } else {
            rows.add(listOf(cur))
            i += 1
        }
    }
    return rows
}

internal data class LauncherWidgetEntry(
    val appWidgetId: Int,
    val size: LauncherWidgetSize = LauncherWidgetSize.Medium,
)

@Serializable
internal data class LauncherFolderEntry(
    val id: String,
    val name: String,
    val packages: List<String> = emptyList(),
)

@Serializable
internal data class LauncherLayoutBackup(
    val version: Int = 1,
    val backdropStyle: String = LauncherBackdropStyle.Balanced.key,
    val defaultHomePage: Int = 1,
    val showHomeClock: Boolean = true,
    val clockStyle: String = LauncherClockStyle.Editorial.key,
    val iconShape: String = LauncherIconShape.Squircle.key,
    val showDesktopBuddy: Boolean = true,
    val showFocusTimerCard: Boolean = true,
    val showHomeLabels: Boolean = true,
    val showDockLabels: Boolean = false,
    val showAstmoraMeshCard: Boolean = true,
    val gridColumns: Int = 4,
    val badgeStyle: String = LauncherBadgeStyle.Count.key,
    val swipeDownAction: String = LauncherSwipeDownAction.Notifications.key,
    val dockPageCount: Int = 2,
    val homeApps: List<String> = emptyList(),
    val dockPinnedApps: List<String> = emptyList(),
    val hiddenPackages: List<String> = emptyList(),
    val folders: List<LauncherFolderEntry> = emptyList(),
)

internal data class LauncherConfig(
    val backdropStyle: LauncherBackdropStyle = LauncherBackdropStyle.Balanced,
    val defaultHomePage: Int = 1,
    val autoStandByOnCharge: Boolean = true,
    val keepScreenOnCharging: Boolean = false,
    val doubleTapToLock: Boolean = true,
    val swipeDownNotifications: Boolean = true,
    val swipeDownAction: LauncherSwipeDownAction = LauncherSwipeDownAction.Notifications,
    val showDockLabels: Boolean = false,
    val showHomeLabels: Boolean = true,
    val showHomeClock: Boolean = true,
    val clockStyle: LauncherClockStyle = LauncherClockStyle.Editorial,
    val iconShape: LauncherIconShape = LauncherIconShape.Squircle,
    val showDesktopBuddy: Boolean = true,
    val showFocusTimerCard: Boolean = true,
    val showAstmoraMeshCard: Boolean = true,
    val gridColumns: Int = 4,
    val badgeStyle: LauncherBadgeStyle = LauncherBadgeStyle.Count,
    val dockPageCount: Int = 2,
    val homeAppsInitialized: Boolean = false,
    val homeApps: List<String> = emptyList(),
    val hiddenPackages: Set<String> = emptySet(),
    val widgets: List<LauncherWidgetEntry> = emptyList(),
    val folders: List<LauncherFolderEntry> = emptyList(),
)

internal object AstmoraLauncherPreferences {
    private const val PREFS_NAME = "astmora_launcher_prefs"
    private const val KEY_BACKDROP_STYLE = "backdrop_style"
    private const val KEY_DEFAULT_HOME_PAGE = "default_home_page"
    private const val KEY_HUB_3PAGE_MIGRATED = "hub_3page_migrated_v1"
    private const val KEY_AUTO_STANDBY_ON_CHARGE = "auto_standby_on_charge"
    private const val KEY_KEEP_SCREEN_ON_CHARGING = "keep_screen_on_charging"
    private const val KEY_DOUBLE_TAP_LOCK = "double_tap_lock"
    private const val KEY_SWIPE_DOWN_NOTIFICATIONS = "swipe_down_notifications"
    private const val KEY_SWIPE_DOWN_ACTION = "swipe_down_action"
    private const val KEY_SHOW_DOCK_LABELS = "show_dock_labels"
    private const val KEY_SHOW_HOME_LABELS = "show_home_labels"
    private const val KEY_SHOW_HOME_CLOCK = "show_home_clock"
    private const val KEY_CLOCK_STYLE = "clock_style"
    private const val KEY_ICON_SHAPE = "icon_shape"
    private const val KEY_SHOW_DESKTOP_BUDDY = "show_desktop_buddy"
    private const val KEY_SHOW_FOCUS_TIMER_CARD = "show_focus_timer_card"
    private const val KEY_SHOW_ASTMORA_MESH_CARD = "show_astmora_mesh_card"
    private const val KEY_GRID_COLUMNS = "grid_columns"
    private const val KEY_BADGE_STYLE = "badge_style"
    private const val KEY_DOCK_PAGE_COUNT = "dock_page_count"
    private const val KEY_HOME_APPS_INIT = "home_apps_initialized"
    private const val KEY_HOME_APPS = "home_apps"
    private const val KEY_HIDDEN_APPS = "hidden_apps"
    private const val KEY_WIDGETS = "widgets"
    private const val KEY_FOLDERS = "folders_json"

    private val folderJson = Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
    }

    private fun prefs(context: Context) =
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    fun read(context: Context): LauncherConfig {
        val sp = prefs(context)
        val defaultPage = if (!sp.getBoolean(KEY_HUB_3PAGE_MIGRATED, false)) {
            val prev = sp.getInt(KEY_DEFAULT_HOME_PAGE, 0)
            val migrated = if (prev == 1) 2 else 1
            sp.edit()
                .putInt(KEY_DEFAULT_HOME_PAGE, migrated)
                .putBoolean(KEY_HUB_3PAGE_MIGRATED, true)
                .apply()
            migrated
        } else {
            sp.getInt(KEY_DEFAULT_HOME_PAGE, 1).coerceIn(0, 2)
        }
        return LauncherConfig(
            backdropStyle = LauncherBackdropStyle.fromKey(sp.getString(KEY_BACKDROP_STYLE, null)),
            defaultHomePage = defaultPage,
            autoStandByOnCharge = sp.getBoolean(KEY_AUTO_STANDBY_ON_CHARGE, true),
            keepScreenOnCharging = sp.getBoolean(KEY_KEEP_SCREEN_ON_CHARGING, false),
            doubleTapToLock = sp.getBoolean(KEY_DOUBLE_TAP_LOCK, true),
            swipeDownNotifications = sp.getBoolean(KEY_SWIPE_DOWN_NOTIFICATIONS, true),
            swipeDownAction = sp.getString(KEY_SWIPE_DOWN_ACTION, null)?.let {
                LauncherSwipeDownAction.fromKey(it)
            } ?: if (sp.getBoolean(KEY_SWIPE_DOWN_NOTIFICATIONS, true)) {
                LauncherSwipeDownAction.Notifications
            } else {
                LauncherSwipeDownAction.Disabled
            },
            showDockLabels = sp.getBoolean(KEY_SHOW_DOCK_LABELS, false),
            showHomeLabels = sp.getBoolean(KEY_SHOW_HOME_LABELS, true),
            showHomeClock = sp.getBoolean(KEY_SHOW_HOME_CLOCK, true),
            clockStyle = LauncherClockStyle.fromKey(sp.getString(KEY_CLOCK_STYLE, null)),
            iconShape = LauncherIconShape.fromKey(sp.getString(KEY_ICON_SHAPE, null)),
            showDesktopBuddy = sp.getBoolean(KEY_SHOW_DESKTOP_BUDDY, true),
            showFocusTimerCard = sp.getBoolean(KEY_SHOW_FOCUS_TIMER_CARD, true),
            showAstmoraMeshCard = sp.getBoolean(KEY_SHOW_ASTMORA_MESH_CARD, true),
            gridColumns = sp.getInt(KEY_GRID_COLUMNS, 4).coerceIn(4, 5),
            badgeStyle = LauncherBadgeStyle.fromKey(sp.getString(KEY_BADGE_STYLE, null)),
            dockPageCount = sp.getInt(KEY_DOCK_PAGE_COUNT, 2).coerceIn(1, 4),
            homeAppsInitialized = sp.getBoolean(KEY_HOME_APPS_INIT, false),
            homeApps = parseLines(sp.getString(KEY_HOME_APPS, "")),
            hiddenPackages = parseLines(sp.getString(KEY_HIDDEN_APPS, "")).toSet(),
            widgets = parseWidgets(sp.getString(KEY_WIDGETS, "")),
            folders = parseFoldersJson(sp.getString(KEY_FOLDERS, "")),
        )
    }

    fun setBackdropStyle(context: Context, style: LauncherBackdropStyle) {
        prefs(context).edit().putString(KEY_BACKDROP_STYLE, style.key).apply()
    }

    fun setDefaultHomePage(context: Context, page: Int) {
        prefs(context).edit()
            .putInt(KEY_DEFAULT_HOME_PAGE, page.coerceIn(0, 2))
            .putBoolean(KEY_HUB_3PAGE_MIGRATED, true)
            .apply()
    }

    fun setAutoStandByOnCharge(context: Context, enabled: Boolean) {
        prefs(context).edit().putBoolean(KEY_AUTO_STANDBY_ON_CHARGE, enabled).apply()
    }

    fun setKeepScreenOnCharging(context: Context, enabled: Boolean) {
        prefs(context).edit().putBoolean(KEY_KEEP_SCREEN_ON_CHARGING, enabled).apply()
    }

    fun setDoubleTapToLock(context: Context, enabled: Boolean) {
        prefs(context).edit().putBoolean(KEY_DOUBLE_TAP_LOCK, enabled).apply()
    }

    fun setSwipeDownNotifications(context: Context, enabled: Boolean) {
        prefs(context).edit()
            .putBoolean(KEY_SWIPE_DOWN_NOTIFICATIONS, enabled)
            .putString(
                KEY_SWIPE_DOWN_ACTION,
                if (enabled) LauncherSwipeDownAction.Notifications.key else LauncherSwipeDownAction.Disabled.key,
            )
            .apply()
    }

    fun setSwipeDownAction(context: Context, action: LauncherSwipeDownAction) {
        prefs(context).edit()
            .putString(KEY_SWIPE_DOWN_ACTION, action.key)
            .putBoolean(KEY_SWIPE_DOWN_NOTIFICATIONS, action == LauncherSwipeDownAction.Notifications)
            .apply()
    }

    fun setShowDockLabels(context: Context, enabled: Boolean) {
        prefs(context).edit().putBoolean(KEY_SHOW_DOCK_LABELS, enabled).apply()
    }

    fun setShowHomeLabels(context: Context, enabled: Boolean) {
        prefs(context).edit().putBoolean(KEY_SHOW_HOME_LABELS, enabled).apply()
    }

    fun setShowHomeClock(context: Context, enabled: Boolean) {
        prefs(context).edit().putBoolean(KEY_SHOW_HOME_CLOCK, enabled).apply()
    }

    fun setClockStyle(context: Context, style: LauncherClockStyle) {
        prefs(context).edit().putString(KEY_CLOCK_STYLE, style.key).apply()
    }

    fun setIconShape(context: Context, shape: LauncherIconShape) {
        prefs(context).edit().putString(KEY_ICON_SHAPE, shape.key).apply()
    }

    fun setShowDesktopBuddy(context: Context, enabled: Boolean) {
        prefs(context).edit().putBoolean(KEY_SHOW_DESKTOP_BUDDY, enabled).apply()
    }

    fun setShowFocusTimerCard(context: Context, enabled: Boolean) {
        prefs(context).edit().putBoolean(KEY_SHOW_FOCUS_TIMER_CARD, enabled).apply()
    }

    fun setShowAstmoraMeshCard(context: Context, enabled: Boolean) {
        prefs(context).edit().putBoolean(KEY_SHOW_ASTMORA_MESH_CARD, enabled).apply()
    }

    internal fun buildSmartAutoFolders(
        looseApps: List<LauncherAppEntry>,
        existingFolders: List<LauncherFolderEntry>,
    ): SmartOrganizePlan {
        val alreadyInFolder = existingFolders.flatMap { it.packages }.toSet()
        val candidates = looseApps.filterNot { alreadyInFolder.contains(it.packageName) }
        if (candidates.size < 2) {
            return SmartOrganizePlan(
                folders = existingFolders,
                remainingLoosePackages = candidates.map { it.packageName },
                groupedCount = 0,
            )
        }
        val categoryFolderName = mapOf(
            LauncherAppCategory.Social to "社交沟通",
            LauncherAppCategory.Work to "办公效率",
            LauncherAppCategory.Media to "影音娱乐",
            LauncherAppCategory.Life to "生活出行",
            LauncherAppCategory.Tools to "实用工具",
        )
        val groupedByCat = LinkedHashMap<LauncherAppCategory, MutableList<LauncherAppEntry>>()
        candidates.forEach { app ->
            val cat = LauncherAppClassifier.classify(app)
            groupedByCat.getOrPut(cat) { ArrayList() }.add(app)
        }
        val updatedFolders = existingFolders.toMutableList()
        val remainingLoose = ArrayList<String>()
        var groupedCount = 0
        for (cat in LauncherAppCategory.entries) {
            val bucket = groupedByCat[cat].orEmpty()
            if (bucket.isEmpty()) continue
            val folderTitle = categoryFolderName[cat] ?: cat.label
            val existingIdx = updatedFolders.indexOfFirst { it.name == folderTitle || it.name == cat.label }
            if (existingIdx >= 0) {
                val existing = updatedFolders[existingIdx]
                val merged = (existing.packages + bucket.map { it.packageName }).distinct().take(16)
                updatedFolders[existingIdx] = existing.copy(packages = merged)
                groupedCount += bucket.size
            } else if (bucket.size >= 2) {
                updatedFolders.add(
                    LauncherFolderEntry(
                        id = "auto_${cat.name.lowercase()}",
                        name = folderTitle,
                        packages = bucket.map { it.packageName }.distinct().take(16),
                    ),
                )
                groupedCount += bucket.size
            } else {
                remainingLoose.addAll(bucket.map { it.packageName })
            }
        }
        return SmartOrganizePlan(
            folders = updatedFolders.take(12),
            remainingLoosePackages = remainingLoose.distinct(),
            groupedCount = groupedCount,
        )
    }

    fun applySmartAutoOrganize(
        context: Context,
        looseHomeApps: List<LauncherAppEntry>,
        dockPinnedPackages: List<String>,
    ): Int {
        val current = read(context)
        val plan = buildSmartAutoFolders(looseHomeApps, current.folders)
        if (plan.groupedCount <= 0) return 0
        // Auto-backup before modifying so user can 1-tap restore anytime
        exportLayoutBackupJson(context, dockPinnedPackages)
        saveFolders(context, plan.folders)
        saveHomeApps(context, plan.remainingLoosePackages)
        return plan.groupedCount
    }

    internal fun serializeLayoutBackup(
        config: LauncherConfig,
        dockPinnedApps: List<String>,
    ): String {
        val payload = LauncherLayoutBackup(
            version = 1,
            backdropStyle = config.backdropStyle.key,
            defaultHomePage = config.defaultHomePage,
            showHomeClock = config.showHomeClock,
            clockStyle = config.clockStyle.key,
            iconShape = config.iconShape.key,
            showDesktopBuddy = config.showDesktopBuddy,
            showFocusTimerCard = config.showFocusTimerCard,
            showHomeLabels = config.showHomeLabels,
            showDockLabels = config.showDockLabels,
            showAstmoraMeshCard = config.showAstmoraMeshCard,
            gridColumns = config.gridColumns,
            badgeStyle = config.badgeStyle.key,
            swipeDownAction = config.swipeDownAction.key,
            dockPageCount = config.dockPageCount,
            homeApps = config.homeApps,
            dockPinnedApps = dockPinnedApps.distinct().take(20),
            hiddenPackages = config.hiddenPackages.sorted(),
            folders = config.folders,
        )
        return folderJson.encodeToString(payload)
    }

    internal fun parseLayoutBackup(raw: String?): LauncherLayoutBackup? {
        if (raw.isNullOrBlank()) return null
        val trimmed = raw.trim()
        if (!trimmed.startsWith("{")) return null
        return runCatching {
            folderJson.decodeFromString<LauncherLayoutBackup>(trimmed)
        }.getOrNull()
    }

    fun exportLayoutBackupJson(context: Context, dockPinnedApps: List<String>): String {
        val json = serializeLayoutBackup(read(context), dockPinnedApps)
        runCatching {
            java.io.File(context.applicationContext.filesDir, "launcher_layout_backup.json")
                .writeText(json, Charsets.UTF_8)
        }
        return json
    }

    fun readSavedLocalBackupJson(context: Context): String? = runCatching {
        val file = java.io.File(context.applicationContext.filesDir, "launcher_layout_backup.json")
        if (file.exists()) file.readText(Charsets.UTF_8) else null
    }.getOrNull()

    fun applyLayoutBackup(
        context: Context,
        rawJson: String,
        onDockPinnedRestored: (List<String>) -> Unit,
    ): Boolean {
        val parsed = parseLayoutBackup(rawJson) ?: return false
        setBackdropStyle(context, LauncherBackdropStyle.fromKey(parsed.backdropStyle))
        setDefaultHomePage(context, parsed.defaultHomePage)
        setShowHomeClock(context, parsed.showHomeClock)
        setClockStyle(context, LauncherClockStyle.fromKey(parsed.clockStyle))
        setIconShape(context, LauncherIconShape.fromKey(parsed.iconShape))
        setShowDesktopBuddy(context, parsed.showDesktopBuddy)
        setShowFocusTimerCard(context, parsed.showFocusTimerCard)
        setShowHomeLabels(context, parsed.showHomeLabels)
        setShowDockLabels(context, parsed.showDockLabels)
        setShowAstmoraMeshCard(context, parsed.showAstmoraMeshCard)
        setGridColumns(context, parsed.gridColumns)
        setBadgeStyle(context, LauncherBadgeStyle.fromKey(parsed.badgeStyle))
        setSwipeDownAction(context, LauncherSwipeDownAction.fromKey(parsed.swipeDownAction))
        setDockPageCount(context, parsed.dockPageCount)
        if (parsed.homeApps.isNotEmpty()) {
            saveHomeApps(context, parsed.homeApps)
        }
        prefs(context).edit()
            .putString(KEY_HIDDEN_APPS, parsed.hiddenPackages.distinct().sorted().joinToString("\n"))
            .apply()
        saveFolders(context, parsed.folders)
        if (parsed.dockPinnedApps.isNotEmpty()) {
            onDockPinnedRestored(parsed.dockPinnedApps.distinct().take(20))
        }
        return true
    }

    fun setGridColumns(context: Context, columns: Int) {
        prefs(context).edit().putInt(KEY_GRID_COLUMNS, columns.coerceIn(4, 5)).apply()
    }

    fun setBadgeStyle(context: Context, style: LauncherBadgeStyle) {
        prefs(context).edit().putString(KEY_BADGE_STYLE, style.key).apply()
    }

    fun setDockPageCount(context: Context, pages: Int) {
        prefs(context).edit().putInt(KEY_DOCK_PAGE_COUNT, pages.coerceIn(1, 4)).apply()
    }

    fun reorderFolder(context: Context, folderId: String, targetIndex: Int) {
        val current = read(context).folders
        val idx = current.indexOfFirst { it.id == folderId }
        if (idx < 0) return
        val out = current.toMutableList()
        val moved = out.removeAt(idx)
        out.add(targetIndex.coerceIn(0, out.size), moved)
        saveFolders(context, out)
    }

    fun saveHomeApps(context: Context, packages: List<String>) {
        val cleaned = packages.map { it.trim() }.filter { it.isNotEmpty() }.distinct().take(28)
        prefs(context).edit()
            .putBoolean(KEY_HOME_APPS_INIT, true)
            .putString(KEY_HOME_APPS, cleaned.joinToString("\n"))
            .apply()
    }

    fun placeHomeAppAt(
        context: Context,
        packageName: String,
        targetIndex: Int,
        currentVisibleGridPackages: List<String>,
    ): List<String> {
        val pkg = packageName.trim()
        if (pkg.isEmpty()) return currentVisibleGridPackages
        unhidePackage(context, pkg)
        val cfg = read(context)
        val base = if (cfg.homeAppsInitialized) cfg.homeApps else currentVisibleGridPackages
        val updated = insertOrMovePackageAt(base, pkg, targetIndex, maxCount = 28)
        saveHomeApps(context, updated)
        return updated
    }

    fun removeHomeApp(
        context: Context,
        packageName: String,
        currentVisibleGridPackages: List<String>,
    ): List<String> {
        val pkg = packageName.trim()
        if (pkg.isEmpty()) return currentVisibleGridPackages
        val cfg = read(context)
        val base = if (cfg.homeAppsInitialized) cfg.homeApps else currentVisibleGridPackages
        val updated = base.filterNot { it == pkg }
        saveHomeApps(context, updated)
        return updated
    }

    fun toggleHomeApp(
        context: Context,
        packageName: String,
        currentVisibleGridPackages: List<String>,
    ): Boolean {
        val pkg = packageName.trim()
        if (pkg.isEmpty()) return false
        val base = if (read(context).homeAppsInitialized) {
            read(context).homeApps.toMutableList()
        } else {
            currentVisibleGridPackages.toMutableList()
        }
        val added = if (base.contains(pkg)) {
            base.remove(pkg)
            false
        } else {
            base.add(pkg)
            true
        }
        saveHomeApps(context, base)
        return added
    }

    fun moveHomeApp(
        context: Context,
        packageName: String,
        delta: Int,
        currentVisibleGridPackages: List<String>,
    ): List<String> {
        val base = if (read(context).homeAppsInitialized) {
            read(context).homeApps
        } else {
            currentVisibleGridPackages
        }
        val reordered = reorderPackage(base, packageName, delta)
        saveHomeApps(context, reordered)
        return reordered
    }

    fun toggleHiddenPackage(context: Context, packageName: String): Boolean {
        val pkg = packageName.trim()
        if (pkg.isEmpty()) return false
        val cur = read(context).hiddenPackages.toMutableSet()
        val nowHidden = if (cur.contains(pkg)) {
            cur.remove(pkg)
            false
        } else {
            cur.add(pkg)
            true
        }
        prefs(context).edit().putString(KEY_HIDDEN_APPS, cur.sorted().joinToString("\n")).apply()
        return nowHidden
    }

    fun unhidePackage(context: Context, packageName: String) {
        val cur = read(context).hiddenPackages.toMutableSet()
        if (cur.remove(packageName.trim())) {
            prefs(context).edit().putString(KEY_HIDDEN_APPS, cur.sorted().joinToString("\n")).apply()
        }
    }

    fun saveWidgets(context: Context, widgets: List<LauncherWidgetEntry>) {
        prefs(context).edit().putString(KEY_WIDGETS, serializeWidgets(widgets)).apply()
    }

    fun addWidget(context: Context, appWidgetId: Int, size: LauncherWidgetSize = LauncherWidgetSize.Medium) {
        if (appWidgetId <= 0) return
        val current = read(context).widgets.filterNot { it.appWidgetId == appWidgetId }
        saveWidgets(context, current + LauncherWidgetEntry(appWidgetId, size))
    }

    fun removeWidget(context: Context, appWidgetId: Int) {
        val current = read(context).widgets.filterNot { it.appWidgetId == appWidgetId }
        saveWidgets(context, current)
    }

    fun cycleWidgetSize(context: Context, appWidgetId: Int): LauncherWidgetSize {
        var nextSize = LauncherWidgetSize.Medium
        val updated = read(context).widgets.map { entry ->
            if (entry.appWidgetId == appWidgetId) {
                nextSize = entry.size.next()
                entry.copy(size = nextSize)
            } else {
                entry
            }
        }
        saveWidgets(context, updated)
        return nextSize
    }

    internal fun insertOrMovePackageAt(
        items: List<String>,
        packageName: String,
        targetIndex: Int,
        maxCount: Int = 28,
    ): List<String> {
        val pkg = packageName.trim()
        if (pkg.isEmpty()) return items
        val out = items.map { it.trim() }.filter { it.isNotEmpty() }.distinct().toMutableList()
        val oldIdx = out.indexOf(pkg)
        if (oldIdx >= 0) {
            out.removeAt(oldIdx)
        }
        val insertIdx = targetIndex.coerceIn(0, out.size)
        out.add(insertIdx, pkg)
        return if (out.size > maxCount) out.take(maxCount) else out
    }

    internal fun reorderPackage(items: List<String>, target: String, delta: Int): List<String> {
        val idx = items.indexOf(target)
        if (idx < 0 || delta == 0) return items
        val nextIdx = (idx + delta).coerceIn(0, items.lastIndex)
        if (nextIdx == idx) return items
        val out = items.toMutableList()
        val moved = out.removeAt(idx)
        out.add(nextIdx, moved)
        return out
    }

    internal fun parseLines(raw: String?): List<String> {
        if (raw.isNullOrBlank()) return emptyList()
        val seen = LinkedHashSet<String>()
        for (line in raw.lineSequence()) {
            val trimmed = line.trim()
            if (trimmed.isNotEmpty()) seen.add(trimmed)
        }
        return seen.toList()
    }

    internal fun parseWidgets(raw: String?): List<LauncherWidgetEntry> {
        if (raw.isNullOrBlank()) return emptyList()
        val seen = HashSet<Int>()
        val result = ArrayList<LauncherWidgetEntry>()
        for (line in raw.lineSequence()) {
            val trimmed = line.trim()
            if (trimmed.isEmpty()) continue
            val parts = trimmed.split(':')
            val id = parts.getOrNull(0)?.trim()?.toIntOrNull() ?: continue
            if (id <= 0 || !seen.add(id)) continue
            val size = LauncherWidgetSize.fromKey(parts.getOrNull(1))
            result.add(LauncherWidgetEntry(appWidgetId = id, size = size))
        }
        return result
    }

    internal fun serializeWidgets(widgets: List<LauncherWidgetEntry>): String =
        widgets
            .filter { it.appWidgetId > 0 }
            .distinctBy { it.appWidgetId }
            .joinToString("\n") { "${it.appWidgetId}:${it.size.key}" }

    fun saveFolders(context: Context, folders: List<LauncherFolderEntry>) {
        val cleaned = folders
            .map { f ->
                f.copy(
                    name = f.name.trim().ifEmpty { "文件夹" }.take(12),
                    packages = f.packages.map { it.trim() }.filter { it.isNotEmpty() }.distinct().take(16),
                )
            }
            .filter { it.id.isNotBlank() && it.packages.isNotEmpty() }
            .take(12)
        prefs(context).edit().putString(KEY_FOLDERS, serializeFoldersJson(cleaned)).apply()
    }

    fun createFolder(
        context: Context,
        name: String,
        initialPackages: List<String>,
    ): LauncherFolderEntry? {
        val pkgs = initialPackages.map { it.trim() }.filter { it.isNotEmpty() }.distinct().take(16)
        if (pkgs.isEmpty()) return null
        val cleanName = name.trim().ifEmpty { "文件夹" }.take(12)
        val entry = LauncherFolderEntry(
            id = "folder_${System.currentTimeMillis()}",
            name = cleanName,
            packages = pkgs,
        )
        // Remove newly added packages from any previous folder so every app lives cleanly in one place
        val updated = read(context).folders
            .map { existing -> existing.copy(packages = existing.packages.filterNot { pkgs.contains(it) }) }
            .filter { it.packages.isNotEmpty() } + entry
        saveFolders(context, updated)
        return entry
    }

    fun renameFolder(context: Context, folderId: String, newName: String) {
        val clean = newName.trim().take(12)
        if (clean.isEmpty()) return
        val updated = read(context).folders.map { f ->
            if (f.id == folderId) f.copy(name = clean) else f
        }
        saveFolders(context, updated)
    }

    fun addAppToFolder(context: Context, folderId: String, packageName: String) {
        val updated = addPackageToFolderList(read(context).folders, folderId, packageName)
        saveFolders(context, updated)
    }

    fun removeAppFromFolder(context: Context, folderId: String, packageName: String) {
        val updated = removePackageFromFolderList(read(context).folders, folderId, packageName)
        saveFolders(context, updated)
    }

    fun deleteFolder(context: Context, folderId: String) {
        val updated = read(context).folders.filterNot { it.id == folderId }
        saveFolders(context, updated)
    }

    internal fun addPackageToFolderList(
        folders: List<LauncherFolderEntry>,
        folderId: String,
        packageName: String,
    ): List<LauncherFolderEntry> {
        val pkg = packageName.trim()
        if (pkg.isEmpty()) return folders
        return folders.mapNotNull { folder ->
            when {
                folder.id == folderId -> {
                    val next = (folder.packages.filterNot { it == pkg } + pkg).take(16)
                    folder.copy(packages = next)
                }
                folder.packages.contains(pkg) -> {
                    val next = folder.packages.filterNot { it == pkg }
                    if (next.isEmpty()) null else folder.copy(packages = next)
                }
                else -> folder
            }
        }
    }

    internal fun removePackageFromFolderList(
        folders: List<LauncherFolderEntry>,
        folderId: String,
        packageName: String,
    ): List<LauncherFolderEntry> {
        val pkg = packageName.trim()
        return folders.mapNotNull { folder ->
            if (folder.id != folderId) {
                folder
            } else {
                val next = folder.packages.filterNot { it == pkg }
                if (next.isEmpty()) null else folder.copy(packages = next)
            }
        }
    }

    internal fun parseFoldersJson(raw: String?): List<LauncherFolderEntry> {
        if (raw.isNullOrBlank()) return emptyList()
        return runCatching {
            folderJson.decodeFromString<List<LauncherFolderEntry>>(raw)
                .filter { it.id.isNotBlank() && it.packages.isNotEmpty() }
        }.getOrDefault(emptyList())
    }

    internal fun serializeFoldersJson(folders: List<LauncherFolderEntry>): String =
        runCatching { folderJson.encodeToString(folders) }.getOrDefault("[]")
}
