package ai.astmora.workbench.launcher

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.view.WindowManager
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.core.content.ContextCompat
import androidx.core.view.WindowInsetsControllerCompat
import ai.astmora.workbench.EmbeddedMeshEngine
import ai.astmora.workbench.MeshLiveVoiceClient
import ai.astmora.workbench.ServerEndpointStore
import ai.astmora.workbench.WorkbenchTheme
import ai.astmora.workbench.WorkbenchThemeModeStore
import ai.astmora.workbench.resolveAstmoraCoreMood
import kotlinx.coroutines.launch

/**
 * Translucent Jetpack Compose overlay host summoned from the floating Astmora Core orb
 * over ANY third-party app so users always get the exact same flagship Intelligence Hub experience everywhere.
 */
class AstmoraHubOverlayActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        ServerEndpointStore.init(this)
        EmbeddedMeshEngine.init(this)

        WindowInsetsControllerCompat(window, window.decorView).apply {
            isAppearanceLightStatusBars = false
            isAppearanceLightNavigationBars = false
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            runCatching {
                window.addFlags(WindowManager.LayoutParams.FLAG_BLUR_BEHIND)
                window.attributes = window.attributes.apply { blurBehindRadius = 48 }
            }
        }

        val initialAutoVoice = intent?.getBooleanExtra("auto_voice", false) ?: false

        setContent {
            val themeMode = remember { WorkbenchThemeModeStore.read(this) }
            WorkbenchTheme(mode = themeMode) {
                val context = this
                val scope = rememberCoroutineScope()
                val liveClient = remember { MeshLiveVoiceClient(context) }
                val ui by liveClient.state.collectAsState()
                val localAgentState by OnDevicePhoneAgent.state.collectAsState()
                val mood = remember(ui, localAgentState) { resolveAstmoraCoreMood(ui, localAgentState) }
                var installedApps by remember { mutableStateOf<List<LauncherAppEntry>>(emptyList()) }
                var autoVoice by remember { mutableStateOf(initialAutoVoice) }
                val glass = remember(mood) {
                    buildLauncherGlassPalette(
                        backdropStyle = LauncherBackdropStyle.Balanced,
                        moodAccent = Color(mood.accentArgb),
                        wallpaperAccentArgb = null,
                        previewMode = false,
                    )
                }

                LaunchedEffect(Unit) {
                    installedApps = LauncherAppRepository.loadInstalledApps(context)
                    if (ServerEndpointStore.activeHostSpace(context) != null) {
                        liveClient.connect(deviceId = "local", deviceName = "本机", isPhone = true)
                    }
                }
                DisposableEffect(liveClient) {
                    onDispose { liveClient.close() }
                }

                val micLauncher = rememberLauncherForActivityResult(
                    contract = ActivityResultContracts.RequestPermission(),
                ) { granted ->
                    if (granted) {
                        liveClient.toggleVoiceListening(context)
                    } else {
                        Toast.makeText(context, "需要麦克风权限才能语音操控智能中枢", Toast.LENGTH_SHORT).show()
                    }
                }

                fun toggleVoice() {
                    val granted = ContextCompat.checkSelfPermission(
                        context,
                        Manifest.permission.RECORD_AUDIO,
                    ) == PackageManager.PERMISSION_GRANTED
                    if (granted) {
                        liveClient.toggleVoiceListening(context)
                    } else {
                        micLauncher.launch(Manifest.permission.RECORD_AUDIO)
                    }
                }

                fun dispatchCommand(raw: String): Boolean {
                    val cmd = raw.trim()
                    if (cmd.isEmpty()) return false
                    if (cmd == "急停" || cmd == "停止" || cmd == "别动" || cmd == "停下") {
                        OnDevicePhoneAgent.stop(context)
                        liveClient.emergencyStop()
                        liveClient.recordLocalAction(cmd, "已紧急停止任务", true)
                        return true
                    }
                    val localAction = LauncherLocalCommandRouter.parseLocalAction(cmd, installedApps)
                    if (localAction != null) {
                        scope.launch {
                            val outcome = LauncherLocalCommandRouter.execute(context, localAction)
                            liveClient.recordLocalAction(cmd, outcome.message, outcome.ok)
                            if (outcome.ok) finish()
                        }
                        return true
                    }
                    val llmCfg = OnDeviceLlmStore.read(context)
                    if (llmCfg.configured) {
                        liveClient.recordLocalAction(
                            cmd,
                            if (llmCfg.preferVirtualScreen) "智能中枢已接管，正在后台隔离屏执行…" else "智能中枢已接管，正在本机执行…",
                            true,
                        )
                        OnDevicePhoneAgent.startGoal(context, cmd, installedApps)
                        finish()
                        return true
                    }
                    liveClient.sendCommand(cmd)
                    return true
                }

                LaunchedEffect(installedApps) {
                    liveClient.localCommandInterceptor = { spoken -> dispatchCommand(spoken) }
                }

                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .background(Color.Black.copy(alpha = 0.28f)),
                ) {
                    LauncherAiAssistantSheet(
                        context = context,
                        ui = ui,
                        mood = mood,
                        phoneAgentState = localAgentState,
                        glass = glass,
                        autoStartVoice = autoVoice,
                        onVoiceConsumed = { autoVoice = false },
                        onDismiss = { finish() },
                        onToggleVoice = { toggleVoice() },
                        onSubmitCommand = { cmd -> dispatchCommand(cmd) },
                        onClearHistory = { liveClient.clearFeed() },
                        onStopAgent = {
                            OnDevicePhoneAgent.stop(context, "已手动停止")
                            liveClient.emergencyStop()
                        },
                        onBringVirtualToFront = {
                            OnDevicePhoneAgent.bringVirtualToForeground(context)
                            finish()
                        },
                        onRespondAgentConfirm = { allow -> OnDevicePhoneAgent.respondConfirm(allow) },
                        onRespondServerConfirm = { id, allow -> liveClient.respondConfirm(id, allow) },
                        onReconnectServer = { liveClient.refreshEndpointsAndReconnect(force = true) },
                    )
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
    }
}
