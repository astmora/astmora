package ai.astmora.workbench.launcher

import android.app.Activity
import android.app.WallpaperColors
import android.app.WallpaperManager
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProviderInfo
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.WindowManager
import android.view.inputmethod.InputMethodManager
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import ai.astmora.control.ControlShellBootstrapper
import ai.astmora.workbench.EmbeddedMeshEngine
import ai.astmora.workbench.ServerEndpointStore
import ai.astmora.workbench.WorkbenchApi
import ai.astmora.workbench.WorkbenchCacheDb
import ai.astmora.workbench.WorkbenchCrashLog
import ai.astmora.workbench.WorkbenchTheme
import ai.astmora.workbench.WorkbenchThemeModeStore

/**
 * Pure Jetpack Compose optional AI System Launcher (`CATEGORY_HOME`).
 * Zero WebView on the Home screen for instant Home-button response and low RAM/battery usage.
 */
open class AstmoraHomeActivity : ComponentActivity() {
    private lateinit var widgetManager: LauncherWidgetManager

    private var homeSignalVersion by mutableIntStateOf(0)
    private var widgetRevision by mutableIntStateOf(0)
    private var previewMode by mutableStateOf(false)
    private var isResumedState by mutableStateOf(false)
    private var hasWindowFocusState by mutableStateOf(true)
    private var batteryPercent by mutableIntStateOf(-1)
    private var isCharging by mutableStateOf(false)
    private var wallpaperAccentArgb by mutableStateOf<Int?>(null)
    private var wallpaperDarkTextHint by mutableStateOf(false)

    private var pendingWidgetId: Int = AppWidgetManager.INVALID_APPWIDGET_ID
    private var pendingWidgetProvider: AppWidgetProviderInfo? = null
    private var batteryReceiverRegistered = false
    private var wallpaperListenerRegistered = false
    private var lastAppliedBlurPx: Int = -1
    private var lastKeepScreenOn: Boolean? = null
    private var lastWallpaperOffsetX: Float = -1f

    private val mainHandler = Handler(Looper.getMainLooper())

    private val wallpaperColorsListener = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
        WallpaperManager.OnColorsChangedListener { colors, which ->
            if ((which and WallpaperManager.FLAG_SYSTEM) != 0) {
                applyWallpaperColors(colors)
            }
        }
    } else {
        null
    }

    private val bindWidgetLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        val widgetId = pendingWidgetId
        val provider = pendingWidgetProvider
        if (result.resultCode == Activity.RESULT_OK && widgetId > 0) {
            val resolvedProvider = provider ?: widgetManager.getProviderInfo(widgetId)
            if (resolvedProvider != null && widgetManager.requiresConfiguration(resolvedProvider)) {
                val started = widgetManager.startConfigureActivity(this, widgetId)
                if (!started) {
                    commitBoundWidget(widgetId, resolvedProvider)
                }
            } else {
                commitBoundWidget(widgetId, resolvedProvider)
            }
        } else {
            cancelPendingWidget()
        }
    }

    private val batteryReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            when (intent?.action) {
                Intent.ACTION_POWER_CONNECTED -> {
                    isCharging = true
                    readInitialBattery(forceChargingHint = true)
                    syncKeepScreenOnFlag()
                }
                Intent.ACTION_POWER_DISCONNECTED -> {
                    isCharging = false
                    readInitialBattery(forceChargingHint = false)
                    syncKeepScreenOnFlag()
                }
                else -> updateBatteryFromIntent(intent)
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        WorkbenchCrashLog.install(this)
        ServerEndpointStore.init(this)
        WorkbenchCacheDb.init(this)
        EmbeddedMeshEngine.init(this)
        WorkbenchApi.startBridge(this)
        ControlShellBootstrapper.initListeners(this)
        ControlShellBootstrapper.tryAutoStartAsync(this, "home_create")
        RootSystemBridge.ensureAutoProvisionedAsync(this)

        widgetManager = LauncherWidgetManager(this)
        previewMode = intent.getBooleanExtra(AstmoraLauncherController.EXTRA_PREVIEW_MODE, false)
        maybeApplyBuiltInWallpaperFromIntent(intent)

        WindowInsetsControllerCompat(window, window.decorView).apply {
            isAppearanceLightStatusBars = false
            isAppearanceLightNavigationBars = false
        }

        readInitialBattery()
        readWallpaperColors()
        registerWallpaperColorsListener()
        syncKeepScreenOnFlag()

        setContent {
            val themeMode = remember { WorkbenchThemeModeStore.read(this) }
            WorkbenchTheme(mode = themeMode) {
                AstmoraHomeScreen(
                    context = this,
                    previewMode = previewMode,
                    homeSignalVersion = homeSignalVersion,
                    isResumed = isResumedState,
                    hasWindowFocus = hasWindowFocusState,
                    batteryPercent = batteryPercent,
                    isCharging = isCharging,
                    wallpaperAccentArgb = wallpaperAccentArgb,
                    wallpaperLightHint = wallpaperDarkTextHint,
                    widgetManager = widgetManager,
                    widgetRevision = widgetRevision,
                    onRequestAddWidget = { provider -> beginAddWidget(provider) },
                    onLauncherConfigChanged = { syncKeepScreenOnFlag() },
                    onBackdropBlurRequested = { blurPx -> applyHardwareWallpaperBlur(blurPx) },
                    onWallpaperOffsetChanged = { offsetX -> applyWallpaperParallaxOffset(offsetX) },
                    onDismissSoftKeyboard = { hideSoftKeyboard() },
                    onExitPreview = { finish() },
                )
            }
        }
    }

    override fun onStart() {
        super.onStart()
        widgetManager.startListening()
        widgetManager.pruneMissingWidgets(this)
        widgetRevision += 1
    }

    override fun onResume() {
        super.onResume()
        isResumedState = true
        registerBatteryReceiver()
        readInitialBattery()
        readWallpaperColors()
        syncKeepScreenOnFlag()
        ControlShellBootstrapper.tryAutoStartAsync(this, "home_resume")
        RootSystemBridge.ensureAutoProvisionedAsync(this)
    }

    override fun onPause() {
        isResumedState = false
        unregisterBatteryReceiver()
        super.onPause()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        hasWindowFocusState = hasFocus
    }

    override fun onStop() {
        widgetManager.stopListening()
        super.onStop()
    }

    override fun onDestroy() {
        unregisterWallpaperColorsListener()
        super.onDestroy()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        previewMode = intent.getBooleanExtra(AstmoraLauncherController.EXTRA_PREVIEW_MODE, false)
        maybeApplyBuiltInWallpaperFromIntent(intent)
        hideSoftKeyboard()
        homeSignalVersion += 1
    }

    private fun hideSoftKeyboard() {
        runCatching {
            currentFocus?.clearFocus()
            WindowInsetsControllerCompat(window, window.decorView).hide(WindowInsetsCompat.Type.ime())
            val imm = getSystemService(InputMethodManager::class.java)
            imm?.hideSoftInputFromWindow(window.decorView.windowToken, 0)
        }
    }

    private fun maybeApplyBuiltInWallpaperFromIntent(intent: Intent?) {
        val presetId = intent?.getStringExtra(AstmoraLauncherController.EXTRA_APPLY_WALLPAPER_PRESET)
        val applyFlag = intent?.getBooleanExtra(AstmoraLauncherController.EXTRA_APPLY_BUILTIN_WALLPAPER, false) == true
        if (!applyFlag && presetId.isNullOrBlank()) return
        intent?.removeExtra(AstmoraLauncherController.EXTRA_APPLY_BUILTIN_WALLPAPER)
        intent?.removeExtra(AstmoraLauncherController.EXTRA_APPLY_WALLPAPER_PRESET)
        val preset = BuiltInWallpaperPreset.fromId(presetId)
        Thread {
            val ok = AstmoraLauncherController.applyBuiltInWallpaper(this, preset)
            mainHandler.post {
                if (ok) {
                    readWallpaperColors()
                    Toast.makeText(this, "已应用 Astmora「${preset.title}」旗舰壁纸", Toast.LENGTH_SHORT).show()
                } else {
                    Toast.makeText(this, "应用壁纸失败，请在系统壁纸设置中手动选择", Toast.LENGTH_SHORT).show()
                }
            }
        }.start()
    }

    @Deprecated("Deprecated in Java")
    @Suppress("DEPRECATION")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == LauncherWidgetManager.REQUEST_CONFIGURE_WIDGET) {
            val widgetId = data?.getIntExtra(
                AppWidgetManager.EXTRA_APPWIDGET_ID,
                pendingWidgetId,
            ) ?: pendingWidgetId
            if (resultCode == Activity.RESULT_OK && widgetId > 0) {
                val provider = pendingWidgetProvider ?: widgetManager.getProviderInfo(widgetId)
                commitBoundWidget(widgetId, provider)
            } else {
                cancelPendingWidget()
            }
        }
    }

    private fun applyWallpaperParallaxOffset(offsetX: Float) {
        val clamped = offsetX.coerceIn(0f, 1f)
        if (kotlin.math.abs(clamped - lastWallpaperOffsetX) < 0.008f) return
        val token = window?.decorView?.windowToken ?: return
        lastWallpaperOffsetX = clamped
        runCatching {
            val wm = WallpaperManager.getInstance(this)
            wm.setWallpaperOffsetSteps(0.5f, 1f)
            wm.setWallpaperOffsets(token, clamped, 0.5f)
        }
    }

    private fun applyHardwareWallpaperBlur(blurRadiusPx: Int) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        val clamped = blurRadiusPx.coerceIn(0, 88)
        if (clamped == lastAppliedBlurPx) return
        lastAppliedBlurPx = clamped
        runCatching {
            val attrs = window.attributes
            if (clamped > 0) {
                window.addFlags(WindowManager.LayoutParams.FLAG_BLUR_BEHIND)
                attrs.blurBehindRadius = clamped
            } else {
                attrs.blurBehindRadius = 0
                window.clearFlags(WindowManager.LayoutParams.FLAG_BLUR_BEHIND)
            }
            window.attributes = attrs
        }
    }

    private fun readWallpaperColors() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O_MR1) return
        runCatching {
            val wm = WallpaperManager.getInstance(this)
            applyWallpaperColors(wm.getWallpaperColors(WallpaperManager.FLAG_SYSTEM))
        }
    }

    private fun applyWallpaperColors(colors: WallpaperColors?) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O_MR1 || colors == null) return
        val primary = colors.secondaryColor ?: colors.primaryColor
        wallpaperAccentArgb = primary.toArgb()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val hints = colors.colorHints
            wallpaperDarkTextHint = (hints and WallpaperColors.HINT_SUPPORTS_DARK_TEXT) != 0
        }
    }

    private fun registerWallpaperColorsListener() {
        if (wallpaperListenerRegistered || Build.VERSION.SDK_INT < Build.VERSION_CODES.O_MR1) return
        val listener = wallpaperColorsListener ?: return
        wallpaperListenerRegistered = runCatching {
            WallpaperManager.getInstance(this).addOnColorsChangedListener(listener, mainHandler)
            true
        }.getOrDefault(false)
    }

    private fun unregisterWallpaperColorsListener() {
        if (!wallpaperListenerRegistered || Build.VERSION.SDK_INT < Build.VERSION_CODES.O_MR1) return
        val listener = wallpaperColorsListener ?: return
        runCatching {
            WallpaperManager.getInstance(this).removeOnColorsChangedListener(listener)
        }
        wallpaperListenerRegistered = false
    }

    private fun beginAddWidget(provider: AppWidgetProviderInfo) {
        cancelPendingWidget()
        val widgetId = widgetManager.allocateWidgetId()
        if (widgetId <= 0) {
            Toast.makeText(this, "无法分配桌面小组件 ID", Toast.LENGTH_SHORT).show()
            return
        }
        pendingWidgetId = widgetId
        pendingWidgetProvider = provider
        if (widgetManager.bindIfAllowed(widgetId, provider)) {
            if (widgetManager.requiresConfiguration(provider)) {
                val started = widgetManager.startConfigureActivity(this, widgetId)
                if (!started) {
                    commitBoundWidget(widgetId, provider)
                }
            } else {
                commitBoundWidget(widgetId, provider)
            }
        } else {
            val bindIntent = widgetManager.buildBindIntent(widgetId, provider)
            val launched = runCatching {
                bindWidgetLauncher.launch(bindIntent)
                true
            }.getOrDefault(false)
            if (!launched) {
                cancelPendingWidget()
                Toast.makeText(this, "当前系统不支持绑定此小组件", Toast.LENGTH_SHORT).show()
            }
        }
    }

    private fun commitBoundWidget(widgetId: Int, provider: AppWidgetProviderInfo?) {
        val suggested = LauncherWidgetManager.suggestWidgetSize(provider?.minHeight ?: 160)
        AstmoraLauncherPreferences.addWidget(this, widgetId, suggested)
        pendingWidgetId = AppWidgetManager.INVALID_APPWIDGET_ID
        pendingWidgetProvider = null
        widgetRevision += 1
        Toast.makeText(this, "已添加小组件到桌面页", Toast.LENGTH_SHORT).show()
    }

    private fun cancelPendingWidget() {
        if (pendingWidgetId > 0) {
            widgetManager.deleteWidgetId(pendingWidgetId)
        }
        pendingWidgetId = AppWidgetManager.INVALID_APPWIDGET_ID
        pendingWidgetProvider = null
    }

    private fun readInitialBattery(forceChargingHint: Boolean? = null) {
        val sticky = runCatching {
            registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        }.getOrNull()
        updateBatteryFromIntent(sticky, forceChargingHint)
    }

    private fun registerBatteryReceiver() {
        if (batteryReceiverRegistered) return
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_BATTERY_CHANGED)
            addAction(Intent.ACTION_POWER_CONNECTED)
            addAction(Intent.ACTION_POWER_DISCONNECTED)
        }
        val ok = runCatching {
            ContextCompat.registerReceiver(
                this,
                batteryReceiver,
                filter,
                ContextCompat.RECEIVER_EXPORTED,
            )
            true
        }.getOrDefault(false)
        batteryReceiverRegistered = ok
    }

    private fun unregisterBatteryReceiver() {
        if (!batteryReceiverRegistered) return
        runCatching { unregisterReceiver(batteryReceiver) }
        batteryReceiverRegistered = false
    }

    private fun updateBatteryFromIntent(intent: Intent?, forceChargingHint: Boolean? = null) {
        val bm = runCatching { getSystemService(BatteryManager::class.java) }.getOrNull()
        if (intent != null) {
            val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
            val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 100)
            if (level >= 0 && scale > 0) {
                batteryPercent = ((level * 100) / scale).coerceIn(0, 100)
            }
            val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
            val plugged = intent.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0)
            val intentCharging = status == BatteryManager.BATTERY_STATUS_CHARGING ||
                status == BatteryManager.BATTERY_STATUS_FULL ||
                plugged != 0
            val managerCharging = runCatching { bm?.isCharging == true }.getOrDefault(false)
            isCharging = when (forceChargingHint) {
                true -> true
                false -> false
                null -> intentCharging || managerCharging
            }
        } else if (bm != null) {
            val cap = runCatching { bm.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY) }.getOrDefault(-1)
            if (cap in 0..100) batteryPercent = cap
            isCharging = forceChargingHint ?: runCatching { bm.isCharging }.getOrDefault(false)
        }
        syncKeepScreenOnFlag()
    }

    private fun syncKeepScreenOnFlag() {
        val cfg = AstmoraLauncherPreferences.read(this)
        val keepOn = cfg.keepScreenOnCharging && isCharging
        if (keepOn == lastKeepScreenOn) return
        lastKeepScreenOn = keepOn
        if (keepOn) {
            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        } else {
            window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
    }
}

/**
 * Internal-only preview host so users can always preview the AI Desktop even if they
 * explicitly disable the public CATEGORY_HOME entry (`AstmoraHomeActivity`).
 */
class AstmoraHomePreviewActivity : AstmoraHomeActivity()
