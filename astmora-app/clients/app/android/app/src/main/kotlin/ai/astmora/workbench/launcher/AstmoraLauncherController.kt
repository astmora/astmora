package ai.astmora.workbench.launcher

import android.annotation.SuppressLint
import android.app.WallpaperManager
import android.app.role.RoleManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.BitmapFactory
import android.os.Build
import android.os.SystemClock
import android.provider.Settings
import androidx.annotation.DrawableRes
import ai.astmora.workbench.AstmoraAccessibilityService
import ai.astmora.workbench.R
import java.util.Locale

enum class BuiltInWallpaperPreset(
    val id: String,
    val title: String,
    val subtitle: String,
    @DrawableRes val drawableRes: Int,
) {
    Aurora("aurora", "深空极光", "液态蓝曜石", R.drawable.astmora_obsidian_wallpaper),
    Nebula("nebula", "流光星云", "冰蓝玫瑰丝绸", R.drawable.astmora_wallpaper_nebula),
    AlpineDusk("dusk", "极夜山岚", "青岚静夜山影", R.drawable.astmora_wallpaper_dusk),
    ;

    companion object {
        fun fromId(raw: String?): BuiltInWallpaperPreset =
            entries.firstOrNull { it.id.equals(raw?.trim(), ignoreCase = true) } ?: Aurora
    }
}

enum class LauncherHomeState {
    Disabled,
    EnabledNotDefault,
    ActiveDefault,
}

data class HomeRegistrationDiagnostics(
    val componentEnabled: Boolean,
    val registeredInSystemQuery: Boolean,
    val roleHomeAvailable: Boolean,
    val roleHomeHeld: Boolean,
    val currentDefaultPackage: String?,
    val candidateCount: Int,
)

object AstmoraLauncherController {
    const val HOME_ACTIVITY_CLASS = "ai.astmora.workbench.launcher.AstmoraHomeActivity"
    const val HOME_PREVIEW_ACTIVITY_CLASS = "ai.astmora.workbench.launcher.AstmoraHomePreviewActivity"
    const val HOME_ALIAS_CLASS = HOME_ACTIVITY_CLASS
    const val EXTRA_PREVIEW_MODE = "preview_mode"
    const val EXTRA_APPLY_BUILTIN_WALLPAPER = "apply_builtin_wallpaper"
    const val EXTRA_APPLY_WALLPAPER_PRESET = "apply_wallpaper_preset"

    /**
     * Applies one of the bundled Astmora Flagship OLED wallpapers to Home (& Lock screen)
     * via official Android `WallpaperManager`. Call from a background/IO thread.
     */
    fun applyBuiltInWallpaper(
        context: Context,
        preset: BuiltInWallpaperPreset = BuiltInWallpaperPreset.Aurora,
    ): Boolean {
        val appCtx = context.applicationContext
        val bmp = runCatching {
            BitmapFactory.decodeResource(appCtx.resources, preset.drawableRes)
        }.getOrNull() ?: return false
        return try {
            val wm = WallpaperManager.getInstance(appCtx)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
                wm.setBitmap(bmp, null, true, WallpaperManager.FLAG_SYSTEM or WallpaperManager.FLAG_LOCK)
            } else {
                wm.setBitmap(bmp)
            }
            true
        } catch (_: Throwable) {
            runCatching {
                WallpaperManager.getInstance(appCtx).setBitmap(bmp)
                true
            }.getOrDefault(false)
        } finally {
            runCatching { bmp.recycle() }
        }
    }

    fun applyBuiltInObsidianWallpaper(context: Context): Boolean =
        applyBuiltInWallpaper(context, BuiltInWallpaperPreset.Aurora)

    @Volatile
    private var lastOemRedirectMs: Long = 0L
    private const val OEM_REDIRECT_DEBOUNCE_MS = 320L

    private val OEM_LAUNCHER_PACKAGES = setOf(
        "com.android.launcher",
        "com.oppo.launcher",
        "com.miui.home",
        "com.bbk.launcher2",
        "com.huawei.android.launcher",
        "com.hihonor.android.launcher",
    )

    private val EXCLUDED_LAUNCHER_CLASS_HINTS = listOf(
        "recents", "quickstep", "overview", "settings", "wallpaper",
        "folder", "dialog", "popup", "menu", "widget", "search",
        "edit", "split", "picker", "lock", "task", "assistant",
    )

    /**
     * Exact check for stock OEM Home desktop activities that ColorOS/HyperOS sometimes bounce back
     * into on bottom-edge swipe gestures even while `ROLE_HOME` is held by `ai.astmora`.
     * Strictly excludes Recents/Quickstep/Overview/Settings so system multitasking is never affected.
     */
    @JvmStatic
    fun shouldRedirectOemStockLauncher(packageName: String?, className: String?): Boolean {
        val pkg = packageName?.trim().orEmpty()
        val cls = className?.trim().orEmpty()
        if (pkg !in OEM_LAUNCHER_PACKAGES || cls.isEmpty()) return false
        val clsLower = cls.lowercase(Locale.ROOT)
        if (EXCLUDED_LAUNCHER_CLASS_HINTS.any { clsLower.contains(it) }) return false
        return cls == "$pkg.Launcher" ||
            cls == ".Launcher" ||
            cls.endsWith(".Launcher") ||
            cls.endsWith(".UniHomeLauncher")
    }

    /**
     * Snaps cleanly back to `AstmoraHomeActivity` when an OEM ROM ignores `ROLE_HOME` and drops
     * the user into the stock launcher during a swipe-up gesture.
     * Immediately stands down whenever the user disables Astmora Home or revokes `ROLE_HOME`.
     */
    @JvmStatic
    fun redirectOemStockLauncherIfPreferred(
        context: Context,
        packageName: String?,
        className: String?,
    ): Boolean {
        if (!shouldRedirectOemStockLauncher(packageName, className)) return false
        if (!isHomeAliasEnabled(context) || !isRoleHomeHeld(context)) return false
        val now = SystemClock.elapsedRealtime()
        if (now - lastOemRedirectMs < OEM_REDIRECT_DEBOUNCE_MS) return false
        lastOemRedirectMs = now
        val intent = Intent(Intent.ACTION_MAIN).apply {
            addCategory(Intent.CATEGORY_HOME)
            setClassName(context.packageName, HOME_ACTIVITY_CLASS)
            addFlags(
                Intent.FLAG_ACTIVITY_NEW_TASK or
                    Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED or
                    Intent.FLAG_ACTIVITY_SINGLE_TOP or
                    Intent.FLAG_ACTIVITY_NO_ANIMATION,
            )
        }
        return runCatching {
            context.startActivity(intent)
            true
        }.getOrDefault(false)
    }

    fun resolveLauncherHomeState(
        aliasEnabled: Boolean,
        currentDefaultHomePackage: String?,
        selfPackage: String,
    ): LauncherHomeState {
        if (!aliasEnabled) return LauncherHomeState.Disabled
        val defPkg = currentDefaultHomePackage?.trim().orEmpty()
        return if (defPkg.isNotEmpty() && defPkg == selfPackage) {
            LauncherHomeState.ActiveDefault
        } else {
            LauncherHomeState.EnabledNotDefault
        }
    }

    fun isComponentSettingEnabled(setting: Int): Boolean =
        setting == PackageManager.COMPONENT_ENABLED_STATE_DEFAULT ||
            setting == PackageManager.COMPONENT_ENABLED_STATE_ENABLED

    fun homeComponent(context: Context): ComponentName =
        ComponentName(context.packageName, HOME_ACTIVITY_CLASS)

    fun homeAliasComponent(context: Context): ComponentName = homeComponent(context)

    fun isHomeAliasEnabled(context: Context): Boolean {
        val state = runCatching {
            context.packageManager.getComponentEnabledSetting(homeComponent(context))
        }.getOrDefault(PackageManager.COMPONENT_ENABLED_STATE_DEFAULT)
        return isComponentSettingEnabled(state)
    }

    fun setHomeAliasEnabled(context: Context, enabled: Boolean): Boolean {
        if (!enabled) {
            // Safety valve: always re-enable OEM stock Home activity BEFORE disabling AstmoraHomeActivity
            // so the user can never be left without an active launcher.
            runCatching { RootSystemBridge.restoreStockHomeBlocking() }
        }
        val targetState = if (enabled) {
            PackageManager.COMPONENT_ENABLED_STATE_ENABLED
        } else {
            PackageManager.COMPONENT_ENABLED_STATE_DISABLED
        }
        return runCatching {
            context.packageManager.setComponentEnabledSetting(
                homeComponent(context),
                targetState,
                PackageManager.DONT_KILL_APP,
            )
            true
        }.getOrDefault(false)
    }

    fun isRoleHomeHeld(context: Context): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return false
        val rm = context.getSystemService(RoleManager::class.java) ?: return false
        return runCatching { rm.isRoleHeld(RoleManager.ROLE_HOME) }.getOrDefault(false)
    }

    fun isRoleHomeAvailable(context: Context): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return false
        val rm = context.getSystemService(RoleManager::class.java) ?: return false
        return runCatching { rm.isRoleAvailable(RoleManager.ROLE_HOME) }.getOrDefault(false)
    }

    fun buildRoleHomeRequestIntent(context: Context): Intent? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return null
        val rm = context.getSystemService(RoleManager::class.java) ?: return null
        return runCatching {
            if (!rm.isRoleAvailable(RoleManager.ROLE_HOME)) return null
            if (rm.isRoleHeld(RoleManager.ROLE_HOME)) return null
            rm.createRequestRoleIntent(RoleManager.ROLE_HOME)
        }.getOrNull()
    }

    fun resolveEffectiveDefaultHomePackage(
        resolvedHomePackage: String?,
        roleHomeHeld: Boolean,
        selfPackage: String,
    ): String? {
        val pkg = resolvedHomePackage?.trim().orEmpty()
        if (pkg.isNotEmpty() && pkg != "android") {
            return pkg
        }
        return if (roleHomeHeld) selfPackage else null
    }

    fun currentDefaultHomePackage(context: Context): String? {
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME)
        val info = runCatching {
            context.packageManager.resolveActivity(intent, PackageManager.MATCH_DEFAULT_ONLY)
        }.getOrNull()
        val resolvedPkg = info?.activityInfo?.packageName
        return resolveEffectiveDefaultHomePackage(
            resolvedHomePackage = resolvedPkg,
            roleHomeHeld = isRoleHomeHeld(context),
            selfPackage = context.packageName,
        )
    }

    /**
     * When Astmora AI Home is enabled and either active default OR still holding `ROLE_HOME`
     * (e.g. ColorOS silently overrides `MAIN+HOME` back to `OplusLauncher` after `adb install -r`),
     * explicitly bring `AstmoraHomeActivity` to the foreground so remote/voice "回桌面" lands
     * reliably on Astmora AI Home instead of the stock OEM launcher.
     */
    @JvmStatic
    fun launchHomeIfPreferred(context: Context): Boolean {
        if (!isHomeAliasEnabled(context)) return false
        val activeOrRoleHeld =
            currentDefaultHomePackage(context) == context.packageName || isRoleHomeHeld(context)
        if (!activeOrRoleHeld) return false
        val intent = Intent(Intent.ACTION_MAIN).apply {
            addCategory(Intent.CATEGORY_HOME)
            setClassName(context.packageName, HOME_ACTIVITY_CLASS)
            addFlags(
                Intent.FLAG_ACTIVITY_NEW_TASK or
                    Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED or
                    Intent.FLAG_ACTIVITY_SINGLE_TOP,
            )
        }
        return runCatching {
            context.startActivity(intent)
            true
        }.getOrDefault(false)
    }

    fun diagnoseHomeRegistration(context: Context): HomeRegistrationDiagnostics {
        val enabled = isHomeAliasEnabled(context)
        val homeIntent = Intent(Intent.ACTION_MAIN).apply {
            addCategory(Intent.CATEGORY_HOME)
            addCategory(Intent.CATEGORY_DEFAULT)
        }
        val candidates = runCatching {
            @Suppress("DEPRECATION")
            context.packageManager.queryIntentActivities(homeIntent, PackageManager.MATCH_DEFAULT_ONLY)
        }.getOrDefault(emptyList())
        val registered = candidates.any { it.activityInfo?.packageName == context.packageName }
        return HomeRegistrationDiagnostics(
            componentEnabled = enabled,
            registeredInSystemQuery = registered,
            roleHomeAvailable = isRoleHomeAvailable(context),
            roleHomeHeld = isRoleHomeHeld(context),
            currentDefaultPackage = currentDefaultHomePackage(context),
            candidateCount = candidates.size,
        )
    }

    fun getHomeState(context: Context): LauncherHomeState =
        resolveLauncherHomeState(
            aliasEnabled = isHomeAliasEnabled(context),
            currentDefaultHomePackage = currentDefaultHomePackage(context),
            selfPackage = context.packageName,
        )

    fun openHomeSettings(context: Context): Boolean {
        val intents = listOf(
            Intent(Settings.ACTION_HOME_SETTINGS),
            Intent(Settings.ACTION_MANAGE_DEFAULT_APPS_SETTINGS),
            Intent(Settings.ACTION_SETTINGS),
        )
        for (intent in intents) {
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            val launched = runCatching {
                context.startActivity(intent)
                true
            }.getOrDefault(false)
            if (launched) return true
        }
        return false
    }

    fun openHomePreview(context: Context): Boolean {
        val intent = Intent().apply {
            setClassName(context.packageName, HOME_PREVIEW_ACTIVITY_CLASS)
            putExtra(EXTRA_PREVIEW_MODE, true)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        }
        return runCatching {
            context.startActivity(intent)
            true
        }.getOrDefault(false)
    }

    fun openWallpaperPicker(context: Context): Boolean {
        val intent = Intent.createChooser(Intent(Intent.ACTION_SET_WALLPAPER), "选择系统壁纸")
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return runCatching {
            context.startActivity(intent)
            true
        }.getOrDefault(false)
    }

    @SuppressLint("WrongConstant", "PrivateApi")
    fun expandNotifications(context: Context): Boolean {
        if (AstmoraAccessibilityService.performAction("notifications")) {
            return true
        }
        return runCatching {
            val sbService = context.getSystemService("statusbar") ?: return false
            val clazz = Class.forName("android.app.StatusBarManager")
            val method = clazz.getMethod("expandNotificationsPanel")
            method.invoke(sbService)
            true
        }.getOrDefault(false)
    }

    fun lockScreen(): Boolean = AstmoraAccessibilityService.performAction("lock")

    fun openAccessibilitySettings(context: Context): Boolean {
        val intent = Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return runCatching {
            context.startActivity(intent)
            true
        }.getOrDefault(false)
    }
}
