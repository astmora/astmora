package ai.astmora.workbench.launcher

import android.app.ActivityOptions
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.LauncherApps
import android.content.pm.PackageManager
import android.content.pm.ShortcutInfo
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Rect
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.Drawable
import android.net.Uri
import android.os.Bundle
import android.os.Process
import android.os.UserHandle
import android.provider.Settings
import android.util.DisplayMetrics
import android.util.LruCache
import android.view.View
import androidx.compose.runtime.Immutable
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import ai.astmora.workbench.OverlayPreferences
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.util.Locale

@Immutable
internal data class LauncherAppEntry(
    val packageName: String,
    val activityName: String,
    val label: String,
    val isSelf: Boolean = false,
    val isSystemApp: Boolean = false,
)

@Immutable
internal data class LauncherShortcutEntry(
    val id: String,
    val packageName: String,
    val label: String,
    val shortcutInfo: ShortcutInfo? = null,
)

internal object LauncherAppRepository {
    private val iconCache = LruCache<String, ImageBitmap>(256)

    fun getCachedAppIcon(packageName: String): ImageBitmap? = iconCache.get(packageName)

    suspend fun preloadAppIcons(context: Context, packages: List<String>) {
        withContext(Dispatchers.IO) {
            for (pkg in packages) {
                if (iconCache.get(pkg) == null) {
                    loadAppIcon(context, pkg)
                }
            }
        }
    }

    internal val CHINESE_APP_ALIASES: Map<String, List<String>> = mapOf(
        "com.tencent.mm" to listOf("微信", "wx", "weixin", "wechat"),
        "com.tencent.mobileqq" to listOf("qq", "腾讯qq"),
        "com.tencent.wework" to listOf("企业微信", "qywx", "wecom"),
        "com.ss.android.ugc.aweme" to listOf("抖音", "dy", "douyin", "tiktok"),
        "com.xingin.xhs" to listOf("小红书", "xhs", "xiaohongshu", "rednote"),
        "com.taobao.taobao" to listOf("淘宝", "tb", "taobao"),
        "com.jingdong.app.mall" to listOf("京东", "jd", "jingdong"),
        "com.xunmeng.pinduoduo" to listOf("拼多多", "pdd", "pinduoduo"),
        "com.eg.android.AlipayGphone" to listOf("支付宝", "zfb", "alipay"),
        "com.ss.android.lark" to listOf("飞书", "fs", "feishu", "lark"),
        "com.alibaba.android.rimet" to listOf("钉钉", "dd", "dingding", "dingtalk"),
        "com.android.settings" to listOf("设置", "sz", "shezhi", "settings"),
        "com.oplus.settings" to listOf("设置", "sz", "settings"),
        "com.android.camera" to listOf("相机", "xj", "camera"),
        "com.android.camera2" to listOf("相机", "xj", "camera"),
        "com.oplus.camera" to listOf("相机", "xj", "camera"),
        "com.miui.camera" to listOf("相机", "xj", "camera"),
        "com.android.chrome" to listOf("浏览器", "chrome", "llq", "browser"),
        "com.microsoft.emmx" to listOf("浏览器", "edge", "llq", "browser"),
        "com.android.dialer" to listOf("电话", "dh", "phone", "dialer"),
        "com.android.contacts" to listOf("电话", "联系人", "dh", "phone"),
        "com.google.android.dialer" to listOf("电话", "dh", "phone"),
        "com.android.mms" to listOf("短信", "dx", "sms", "messages"),
        "tv.danmaku.bili" to listOf("b站", "bilibili", "bili", "哔哩哔哩", "blbl"),
        "com.autonavi.minimap" to listOf("高德", "地图", "gaode", "amap", "dt", "map", "gddt"),
        "com.baidu.BaiduMap" to listOf("百度地图", "地图", "baidu", "dt", "map", "bddt"),
        "com.sankuai.meituan" to listOf("美团", "mt", "meituan"),
        "me.ele" to listOf("饿了么", "elm", "eleme"),
        "com.netease.cloudmusic" to listOf("网易云", "音乐", "wyy", "music"),
        "com.tencent.qqmusic" to listOf("qq音乐", "音乐", "qqyy", "music"),
        "com.zhihu.android" to listOf("知乎", "zh", "zhihu"),
        "com.sina.weibo" to listOf("微博", "wb", "weibo"),
        "ctrip.android.view" to listOf("携程", "xc", "ctrip"),
        "com.MobileTicket" to listOf("12306", "火车票", "铁路"),
        "cn.wps.moffice_eng" to listOf("wps", "文档", "office"),
        "ai.astmora" to listOf("astmora", "智能中枢", "中枢", "工作台", "ai", "hub", "core"),
        "ai.astmora.dev" to listOf("astmora", "astmora dev", "dev", "开发版", "智能中枢", "中枢", "工作台", "ai", "hub"),
    )

    private val SMART_DOCK_HINTS: List<List<String>> = listOf(
        listOf("dialer", "phone", "telecom", "电话", "拨号"),
        listOf("com.tencent.mm", "weixin", "wechat", "微信"),
        listOf("chrome", "emmx", "browser", "浏览器"),
        listOf("camera", "相机"),
        listOf("ai.astmora"),
        // Smart defaults for multi-page circular Dock (Page 2 / Page 3)
        listOf("mms", "messaging", "短信", "信息"),
        listOf("com.eg.android.alipaygphone", "alipay", "支付宝"),
        listOf("com.ss.android.ugc.aweme", "douyin", "抖音"),
        listOf("tv.danmaku.bili", "bilibili", "哔哩哔哩"),
        listOf("com.xingin.xhs", "xiaohongshu", "小红书"),
        listOf("com.taobao.taobao", "taobao", "淘宝"),
        listOf("com.jingdong.app.mall", "jingdong", "京东"),
        listOf("com.sankuai.meituan", "meituan", "美团"),
        listOf("com.ss.android.lark", "feishu", "飞书", "dingtalk", "钉钉", "wework", "企业微信"),
        listOf("com.autonavi.minimap", "baidumap", "高德", "地图"),
    )

    private val SMART_HOME_GRID_HINTS: List<List<String>> = listOf(
        listOf("settings", "设置"),
        listOf("alipay", "支付宝"),
        listOf("minimap", "baidumap", "高德", "地图"),
        listOf("gallery", "photos", "相册", "图库"),
        listOf("calendar", "日历"),
        listOf("deskclock", "clock", "时钟"),
        listOf("calculator", "计算器"),
        listOf("notes", "memo", "便签", "备忘录"),
        listOf("filemanager", "documentsui", "文件"),
        listOf("weather", "天气"),
        listOf("music", "音乐"),
        listOf("meituan", "taobao", "bilibili", "douyin", "lark", "ding"),
    )

    fun evictIcon(packageName: String?) {
        if (packageName.isNullOrBlank()) {
            iconCache.evictAll()
        } else {
            iconCache.remove(packageName)
        }
    }

    fun filterApps(
        apps: List<LauncherAppEntry>,
        query: String,
        hiddenPackages: Set<String> = emptySet(),
    ): List<LauncherAppEntry> {
        val visible = if (hiddenPackages.isEmpty()) {
            apps
        } else {
            apps.filterNot { hiddenPackages.contains(it.packageName) }
        }
        val q = query.trim().lowercase(Locale.ROOT)
        if (q.isEmpty()) return visible
        return visible.filter { entry ->
            val pkg = entry.packageName.lowercase(Locale.ROOT)
            val label = entry.label.lowercase(Locale.ROOT)
            if (label.contains(q) || pkg.contains(q)) return@filter true
            if (ChinesePinyinIndex.matchesPinyinQuery(entry.label, q)) return@filter true
            val aliases = CHINESE_APP_ALIASES[entry.packageName].orEmpty()
            if (aliases.any { it.lowercase(Locale.ROOT).contains(q) }) return@filter true
            CHINESE_APP_ALIASES.values.any { group ->
                val matchesQuery = group.any { it.contains(q) }
                matchesQuery && group.any { kw -> label.contains(kw) || pkg.contains(kw) }
            }
        }
    }

    fun resolveDockApps(
        apps: List<LauncherAppEntry>,
        pinnedPackages: List<String>,
        selfPackage: String,
        maxCount: Int = 5,
        avoidDefaultFillPackages: Set<String> = emptySet(),
    ): List<LauncherAppEntry> {
        if (apps.isEmpty() || maxCount <= 0) return emptyList()
        val byPkg = apps.associateBy { it.packageName }
        val result = ArrayList<LauncherAppEntry>(maxCount)
        val used = HashSet<String>()

        fun addIfAbsent(entry: LauncherAppEntry?) {
            if (entry != null && result.size < maxCount && used.add(entry.packageName)) {
                result.add(entry)
            }
        }

        // 1. User pinned packages in exact order (always honored)
        for (pkg in pinnedPackages) {
            addIfAbsent(byPkg[pkg])
        }

        // 2. Smart default slots — prefer apps not already occupying the Home grid first
        fun fillSmartHints(skipAvoidSet: Boolean) {
            for (hints in SMART_DOCK_HINTS) {
                if (result.size >= maxCount) break
                val candidate = apps.firstOrNull { entry ->
                    !used.contains(entry.packageName) &&
                        (!skipAvoidSet || !avoidDefaultFillPackages.contains(entry.packageName)) &&
                        hints.any { hint ->
                            if (hint == "ai.astmora") {
                                entry.packageName == selfPackage || entry.isSelf
                            } else {
                                entry.packageName.lowercase(Locale.ROOT).contains(hint) ||
                                    entry.label.lowercase(Locale.ROOT).contains(hint)
                            }
                        }
                }
                addIfAbsent(candidate)
            }
        }
        fillSmartHints(skipAvoidSet = true)
        if (result.size < maxCount && avoidDefaultFillPackages.isNotEmpty()) {
            fillSmartHints(skipAvoidSet = false)
        }

        // 3. Fill remaining slots alphabetically (preferring non-Home apps first)
        for (entry in apps) {
            if (result.size >= maxCount) break
            if (!avoidDefaultFillPackages.contains(entry.packageName)) {
                addIfAbsent(entry)
            }
        }
        for (entry in apps) {
            if (result.size >= maxCount) break
            addIfAbsent(entry)
        }
        return result
    }

    fun resolveHomeGridApps(
        apps: List<LauncherAppEntry>,
        savedHomePackages: List<String>,
        dockPackages: Set<String>,
        hiddenPackages: Set<String>,
        initialized: Boolean,
        defaultSeedLimit: Int = 12,
    ): List<LauncherAppEntry> {
        if (apps.isEmpty()) return emptyList()
        val visible = apps.filterNot { hiddenPackages.contains(it.packageName) }
        val byPkg = visible.associateBy { it.packageName }
        if (initialized) {
            return savedHomePackages.mapNotNull { byPkg[it] }.distinctBy { it.packageName }
        }
        val result = ArrayList<LauncherAppEntry>(defaultSeedLimit)
        val used = HashSet<String>(dockPackages)
        for (hints in SMART_HOME_GRID_HINTS) {
            if (result.size >= defaultSeedLimit) break
            val candidate = visible.firstOrNull { entry ->
                !used.contains(entry.packageName) && hints.any { hint ->
                    entry.packageName.lowercase(Locale.ROOT).contains(hint) ||
                        entry.label.lowercase(Locale.ROOT).contains(hint)
                }
            }
            if (candidate != null && used.add(candidate.packageName)) {
                result.add(candidate)
            }
        }
        for (entry in visible) {
            if (result.size >= defaultSeedLimit) break
            if (used.add(entry.packageName)) {
                result.add(entry)
            }
        }
        return result
    }

    fun sortAppsWithRecents(
        apps: List<LauncherAppEntry>,
        recentPackages: List<String>,
        pinnedPackages: List<String>,
    ): List<LauncherAppEntry> {
        val pinOrder = pinnedPackages.withIndex().associate { it.value to it.index }
        val recentOrder = recentPackages.withIndex().associate { it.value to it.index }
        return apps.sortedWith(
            compareBy<LauncherAppEntry> { entry ->
                when {
                    pinOrder.containsKey(entry.packageName) -> 0
                    recentOrder.containsKey(entry.packageName) -> 1
                    else -> 2
                }
            }
                .thenBy { pinOrder[it.packageName] ?: recentOrder[it.packageName] ?: Int.MAX_VALUE }
                .thenBy { it.label.lowercase(Locale.ROOT) },
        )
    }

    suspend fun loadInstalledApps(context: Context): List<LauncherAppEntry> = withContext(Dispatchers.IO) {
        val pm = context.packageManager
        val selfPkg = context.packageName
        val intent = Intent(Intent.ACTION_MAIN).apply {
            addCategory(Intent.CATEGORY_LAUNCHER)
        }
        val resolved = runCatching {
            @Suppress("DEPRECATION")
            pm.queryIntentActivities(intent, PackageManager.MATCH_ALL)
        }.getOrDefault(emptyList())

        val seen = HashSet<String>()
        val items = ArrayList<LauncherAppEntry>(resolved.size)
        for (info in resolved) {
            val ai = info.activityInfo ?: continue
            val pkg = ai.packageName ?: continue
            val cls = ai.name ?: continue
            if (cls == AstmoraLauncherController.HOME_ACTIVITY_CLASS ||
                cls == AstmoraLauncherController.HOME_PREVIEW_ACTIVITY_CLASS
            ) {
                continue
            }
            if (!seen.add(pkg)) continue
            val label = runCatching { info.loadLabel(pm)?.toString() }.getOrNull()
                ?.trim()
                ?.takeIf { it.isNotEmpty() }
                ?: pkg
            val flags = ai.applicationInfo?.flags ?: 0
            val isSystem = (flags and ApplicationInfo.FLAG_SYSTEM) != 0 &&
                (flags and ApplicationInfo.FLAG_UPDATED_SYSTEM_APP) == 0
            items.add(
                LauncherAppEntry(
                    packageName = pkg,
                    activityName = cls,
                    label = label,
                    isSelf = pkg == selfPkg,
                    isSystemApp = isSystem,
                ),
            )
        }
        items.sortBy { it.label.lowercase(Locale.ROOT) }
        items
    }

    fun observePackageChanges(
        context: Context,
        onChanged: (changedPackage: String?) -> Unit,
    ): () -> Unit {
        val launcherApps = context.getSystemService(LauncherApps::class.java) ?: return {}
        val callback = object : LauncherApps.Callback() {
            override fun onPackageRemoved(packageName: String, user: UserHandle) {
                evictIcon(packageName)
                onChanged(packageName)
            }

            override fun onPackageAdded(packageName: String, user: UserHandle) {
                evictIcon(packageName)
                onChanged(packageName)
            }

            override fun onPackageChanged(packageName: String, user: UserHandle) {
                evictIcon(packageName)
                onChanged(packageName)
            }

            override fun onPackagesAvailable(
                packageNames: Array<out String>,
                user: UserHandle,
                replacing: Boolean,
            ) {
                packageNames.forEach(::evictIcon)
                onChanged(null)
            }

            override fun onPackagesUnavailable(
                packageNames: Array<out String>,
                user: UserHandle,
                replacing: Boolean,
            ) {
                packageNames.forEach(::evictIcon)
                onChanged(null)
            }
        }
        val registered = runCatching {
            launcherApps.registerCallback(callback)
            true
        }.getOrDefault(false)
        if (!registered) return {}
        return {
            runCatching { launcherApps.unregisterCallback(callback) }
        }
    }

    suspend fun loadAppShortcuts(
        context: Context,
        packageName: String,
        limit: Int = 4,
    ): List<LauncherShortcutEntry> = withContext(Dispatchers.IO) {
        val launcherApps = context.getSystemService(LauncherApps::class.java) ?: return@withContext emptyList()
        if (!runCatching { launcherApps.hasShortcutHostPermission() }.getOrDefault(false)) {
            return@withContext emptyList()
        }
        val query = LauncherApps.ShortcutQuery().apply {
            setPackage(packageName)
            setQueryFlags(
                LauncherApps.ShortcutQuery.FLAG_MATCH_DYNAMIC or
                    LauncherApps.ShortcutQuery.FLAG_MATCH_MANIFEST or
                    LauncherApps.ShortcutQuery.FLAG_MATCH_PINNED,
            )
        }
        val raw = runCatching {
            launcherApps.getShortcuts(query, Process.myUserHandle()).orEmpty()
        }.getOrDefault(emptyList())
        raw
            .filter { it.isEnabled }
            .sortedBy { it.rank }
            .distinctBy { it.id }
            .take(limit)
            .map { info ->
                val text = info.shortLabel?.toString()?.trim().takeUnless { it.isNullOrEmpty() }
                    ?: info.longLabel?.toString()?.trim().takeUnless { it.isNullOrEmpty() }
                    ?: info.id
                LauncherShortcutEntry(
                    id = info.id,
                    packageName = info.`package`,
                    label = text,
                    shortcutInfo = info,
                )
            }
    }

    fun launchShortcut(
        context: Context,
        shortcut: LauncherShortcutEntry,
        anchorView: View? = null,
        boundsInView: Rect? = null,
    ): Boolean {
        val info = shortcut.shortcutInfo ?: return false
        val launcherApps = context.getSystemService(LauncherApps::class.java) ?: return false
        val (sourceBounds, optionsBundle) = buildLaunchAnimationParams(anchorView, boundsInView)
        return runCatching {
            launcherApps.startShortcut(info, sourceBounds, optionsBundle)
            OverlayPreferences.recordRecentPackage(context, shortcut.packageName)
            true
        }.getOrDefault(false)
    }

    suspend fun loadAppIcon(context: Context, packageName: String): ImageBitmap? {
        iconCache.get(packageName)?.let { return it }
        return withContext(Dispatchers.IO) {
            val density = context.resources.displayMetrics.density.coerceAtLeast(2f)
            val targetPx = (64f * density).toInt().coerceIn(168, 256)
            val launcherApps = context.getSystemService(LauncherApps::class.java)
            val drawable = runCatching {
                launcherApps?.getActivityList(packageName, Process.myUserHandle())
                    ?.firstOrNull()
                    ?.getBadgedIcon(DisplayMetrics.DENSITY_XXXHIGH)
            }.getOrNull() ?: runCatching {
                context.packageManager.getApplicationIcon(packageName)
            }.getOrNull() ?: return@withContext null
            val bmp = drawableToBitmap(drawable, targetPx)
            val image = bmp.asImageBitmap()
            iconCache.put(packageName, image)
            image
        }
    }

    fun launchApp(
        context: Context,
        entry: LauncherAppEntry,
        anchorView: View? = null,
        boundsInView: Rect? = null,
    ): Boolean {
        OverlayPreferences.recordRecentPackage(context, entry.packageName)
        val (sourceBounds, optionsBundle) = buildLaunchAnimationParams(anchorView, boundsInView)

        // Prefer official LauncherApps.startMainActivity with icon sourceBounds + ClipReveal
        // so Android WindowManager expands the app smoothly out of the exact icon tapped.
        if (entry.activityName.isNotBlank()) {
            val launcherApps = context.getSystemService(LauncherApps::class.java)
            if (launcherApps != null) {
                val component = ComponentName(entry.packageName, entry.activityName)
                val startedViaLauncherApps = runCatching {
                    launcherApps.startMainActivity(
                        component,
                        Process.myUserHandle(),
                        sourceBounds,
                        optionsBundle,
                    )
                    true
                }.getOrDefault(false)
                if (startedViaLauncherApps) return true
            }
        }

        val pm = context.packageManager
        val intent = pm.getLaunchIntentForPackage(entry.packageName)
            ?: Intent(Intent.ACTION_MAIN).apply {
                addCategory(Intent.CATEGORY_LAUNCHER)
                component = ComponentName(entry.packageName, entry.activityName)
            }
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED)
        if (sourceBounds != null) {
            intent.sourceBounds = sourceBounds
        }
        return runCatching {
            context.startActivity(intent, optionsBundle)
            true
        }.getOrDefault(false)
    }

    private fun buildLaunchAnimationParams(
        anchorView: View?,
        boundsInView: Rect?,
    ): Pair<Rect?, Bundle?> {
        if (anchorView == null || boundsInView == null || boundsInView.width() <= 0 || boundsInView.height() <= 0) {
            return null to null
        }
        val loc = IntArray(2)
        anchorView.getLocationOnScreen(loc)
        val screenBounds = Rect(
            loc[0] + boundsInView.left,
            loc[1] + boundsInView.top,
            loc[0] + boundsInView.right,
            loc[1] + boundsInView.bottom,
        )
        val options = runCatching {
            ActivityOptions.makeClipRevealAnimation(
                anchorView,
                boundsInView.left,
                boundsInView.top,
                boundsInView.width(),
                boundsInView.height(),
            ).toBundle()
        }.getOrNull()
        return screenBounds to options
    }

    fun openAppInfo(context: Context, packageName: String): Boolean {
        val intent = Intent(
            Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
            Uri.fromParts("package", packageName, null),
        ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return runCatching {
            context.startActivity(intent)
            true
        }.getOrDefault(false)
    }

    fun uninstallApp(context: Context, packageName: String): Boolean {
        if (packageName == context.packageName) return false
        val intent = Intent(
            Intent.ACTION_DELETE,
            Uri.fromParts("package", packageName, null),
        ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return runCatching {
            context.startActivity(intent)
            true
        }.getOrDefault(false)
    }

    private fun drawableToBitmap(drawable: Drawable, targetPx: Int): Bitmap {
        if (drawable is BitmapDrawable && drawable.bitmap != null) {
            val src = drawable.bitmap
            if (src.width == targetPx && src.height == targetPx) return src
            return Bitmap.createScaledBitmap(src, targetPx, targetPx, true)
        }
        val bmp = Bitmap.createBitmap(targetPx, targetPx, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bmp)
        drawable.setBounds(0, 0, canvas.width, canvas.height)
        drawable.draw(canvas)
        return bmp
    }
}
