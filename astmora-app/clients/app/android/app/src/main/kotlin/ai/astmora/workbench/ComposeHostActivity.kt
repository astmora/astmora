package ai.astmora.workbench

import android.content.Intent
import android.os.Bundle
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

    override fun onCreate(savedInstanceState: Bundle?) {
        installSplashScreen()
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()

        ServerEndpointStore.init(this)
        WorkbenchCacheDb.init(this)
        WorkbenchApi.startBridge(this)
        AstmoraOverlayService.restoreIfEnabled(this)
        ensureAccessibilityWithRoot()
        notificationRoute = intent.workbenchNotificationRoute()
        if (savedInstanceState == null) {
            incomingShare = intent.workbenchIncomingShare()
        }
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

    override fun onResume() {
        super.onResume()
        AstmoraBridgeService.setAppInForeground(this, true)
        ensureAccessibilityWithRoot()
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
