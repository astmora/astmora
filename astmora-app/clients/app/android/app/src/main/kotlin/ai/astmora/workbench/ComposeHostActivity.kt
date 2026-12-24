package ai.astmora.workbench

import android.content.Intent
import android.os.Bundle
import androidx.activity.OnBackPressedCallback
import androidx.core.splashscreen.SplashScreen.Companion.installSplashScreen
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.toArgb
import androidx.core.view.WindowInsetsControllerCompat

open class ComposeHostActivity : ComponentActivity() {
    private var notificationRoute by mutableStateOf<WorkbenchNotificationRoute?>(null)
    private var incomingShare by mutableStateOf<WorkbenchIncomingShare?>(null)

    /**
     * Activity 级 Back 兜底：Compose 组合树崩溃后 `BackHandler` 回调已经不存在，
     * 这里保证系统 Back 仍然有响应（先回到列表，必要时整棵树重建），绝不出现「黑屏且 Back 无效」。
     */
    private val backSafetyNet = object : OnBackPressedCallback(true) {
        override fun handleOnBackPressed() {
            val detailBack = WorkbenchBackRegistry.onBack
            if (detailBack != null) {
                detailBack()
                return
            }
            if (WorkbenchCrashLog.hasRecentCrash()) {
                // 组合树刚崩溃过：Compose 的 BackHandler 已经注销，这里整棵树重建，保证能回到列表
                WorkbenchCrashLog.clearRecent()
                mountContent()
                return
            }
            isEnabled = false
            onBackPressedDispatcher.onBackPressed()
            isEnabled = true
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        installSplashScreen()
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        WorkbenchCrashLog.install(this)

        ServerEndpointStore.init(this)
        WorkbenchCacheDb.init(this)
        EmbeddedMeshEngine.init(this)
        WorkbenchApi.startBridge(this)
        AstmoraOverlayService.restoreIfEnabled(this)
        ensureAccessibilityWithRoot()
        ai.astmora.workbench.launcher.RootSystemBridge.ensureAutoProvisionedAsync(this)
        notificationRoute = intent.workbenchNotificationRoute()
        if (savedInstanceState == null) {
            incomingShare = intent.workbenchIncomingShare()
        }
        onBackPressedDispatcher.addCallback(this, backSafetyNet)
        mountContent()
    }

    private fun mountContent() {
        setContent {
            var themeMode by remember { mutableStateOf(WorkbenchThemeModeStore.read(this)) }
            val systemDark = androidx.compose.foundation.isSystemInDarkTheme()
            val darkTheme = themeMode.resolveIsDark(systemDark)
            val resolvedColors = workbenchColorsFor(themeMode, systemDark)
            androidx.compose.runtime.SideEffect {
                window.decorView.setBackgroundColor(resolvedColors.background.toArgb())
                WindowInsetsControllerCompat(window, window.decorView).apply {
                    isAppearanceLightStatusBars = !darkTheme
                    isAppearanceLightNavigationBars = !darkTheme
                }
            }
            WorkbenchTheme(mode = themeMode) {
                AuthenticatedWorkbenchHost(context = this) {
                    WorkbenchRoot(
                        context = this,
                        themeMode = themeMode,
                        onThemeModeChange = { next ->
                            WorkbenchThemeModeStore.write(this, next)
                            themeMode = next
                            AstmoraOverlayService.onThemeChanged()
                        },
                        notificationRoute = notificationRoute,
                        onNotificationRouteHandled = { notificationRoute = null },
                        incomingShare = incomingShare,
                        onIncomingShareHandled = { incomingShare = null },
                    )
                }
            }
        }
    }

    override fun onResume() {
        super.onResume()
        AstmoraBridgeService.setAppInForeground(this, true)
        ensureAccessibilityWithRoot()
        ai.astmora.workbench.launcher.RootSystemBridge.ensureAutoProvisionedAsync(this)
        AstmoraOverlayService.clearInternalUnreadNotifications()
    }

    override fun onPause() {
        AstmoraBridgeService.setAppInForeground(this, false)
        super.onPause()
    }

    override fun onStop() {
        AstmoraBridgeService.setAppInForeground(this, false)
        super.onStop()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        notificationRoute = intent.workbenchNotificationRoute()
        intent.workbenchIncomingShare()?.let { incomingShare = it }
    }

    private fun ensureAccessibilityWithRoot() {
        if (AstmoraAccessibilityService.connected()) return
        Thread {
            AstmoraAccessibilityService.enableWithRoot(this)
        }.start()
    }
}
