package ai.astmora.workbench.launcher

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import android.widget.Toast
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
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
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import ai.astmora.control.AndroidControlExecutor
import ai.astmora.control.ControlShellBootstrapper
import ai.astmora.workbench.AstmoraAccessibilityService
import ai.astmora.workbench.MainActivity
import ai.astmora.workbench.MeshLiveUiState
import ai.astmora.workbench.MeshVoiceListeningPhase
import ai.astmora.workbench.R
import ai.astmora.workbench.AstmoraCoreAvatar
import ai.astmora.workbench.AstmoraCoreMood
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private val ASSISTANT_SUGGESTIONS = listOf(
    "打开微信" to "打开微信",
    "定明早8点闹钟" to "定明早8点闹钟",
    "打开勿扰模式" to "打开勿扰模式",
    "切换深色模式" to "打开深色模式",
    "查附近咖啡" to "打开高德地图搜索附近的咖啡店",
)

/**
 * Flagship Half-Screen AI Assistant Sheet (inspired by Super XiaoAi / Honor YOYO / OPPO Breeno).
 * Hidden when idle so the Home screen stays pristine; opens smoothly from the bottom AI capsule
 * and auto-collapses into the Top Dynamic Execution Capsule the moment multi-step phone control begins.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun LauncherAiAssistantSheet(
    context: Context,
    ui: MeshLiveUiState,
    mood: AstmoraCoreMood,
    phoneAgentState: PhoneAgentRunState,
    glass: LauncherGlassPalette,
    autoStartVoice: Boolean,
    initialShowConfig: Boolean = false,
    onVoiceConsumed: () -> Unit,
    onDismiss: () -> Unit,
    onToggleVoice: () -> Unit,
    onSubmitCommand: (String) -> Unit,
    onClearHistory: () -> Unit,
    onStopAgent: () -> Unit,
    onBringVirtualToFront: () -> Unit,
    onRespondAgentConfirm: (Boolean) -> Unit,
    onRespondServerConfirm: (String, Boolean) -> Unit,
    onReconnectServer: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    var draft by remember { mutableStateOf("") }
    var showConfig by remember(initialShowConfig) { mutableStateOf(initialShowConfig) }
    var llmCfg by remember { mutableStateOf(OnDeviceLlmStore.read(context)) }
    var editBaseUrl by remember(llmCfg) { mutableStateOf(llmCfg.baseUrl) }
    var editModel by remember(llmCfg) { mutableStateOf(llmCfg.model) }
    var editApiKey by remember(llmCfg) { mutableStateOf(llmCfg.apiKey) }
    var editVision by remember(llmCfg) { mutableStateOf(llmCfg.visionEnabled) }
    var editVirtual by remember(llmCfg) { mutableStateOf(llmCfg.preferVirtualScreen) }
    var shellAlive by remember { mutableStateOf(ControlShellBootstrapper.isShellRunningCached()) }
    var a11yReady by remember { mutableStateOf(AstmoraAccessibilityService.connected()) }
    var overlayReady by remember { mutableStateOf(PhoneAgentCapsuleOverlay.canDraw(context)) }
    var rootDetected by remember { mutableStateOf(RootSystemBridge.isSuPresent()) }
    var rootGranted by remember { mutableStateOf(false) }
    var rootProvisionBusy by remember { mutableStateOf(false) }
    var rootProvisionNote by remember { mutableStateOf("") }

    LaunchedEffect(autoStartVoice) {
        if (autoStartVoice) {
            onVoiceConsumed()
            onToggleVoice()
        }
    }

    LaunchedEffect(showConfig) {
        if (showConfig) {
            llmCfg = OnDeviceLlmStore.read(context)
            a11yReady = AstmoraAccessibilityService.connected()
            overlayReady = PhoneAgentCapsuleOverlay.canDraw(context)
            rootDetected = RootSystemBridge.isSuPresent()
            shellAlive = withContext(Dispatchers.IO) { AndroidControlExecutor.isShellAlive() }
            // Always probe `su -c id` on IO so KernelSU kernel-hooked su works even when stat() hides the binary
            rootGranted = RootSystemBridge.probeRootGranted()
            if (rootGranted) rootDetected = true
        }
    }

    val engineBadge = when {
        phoneAgentState.running -> "正在操作手机 · 第 ${phoneAgentState.stepIndex} 步"
        llmCfg.configured -> "本机独立控屏 · ${llmCfg.model.take(18)}"
        ui.wsConnected -> "已连 Astmora · ${ui.targetDeviceName}"
        else -> "本机原子指令就绪 · 可配模型解锁全自动"
    }

    val sheetShape = RoundedCornerShape(topStart = 32.dp, topEnd = 32.dp)
    val density = LocalDensity.current
    val dismissPx = with(density) { 96.dp.toPx() }
    val sheetDragY = remember { Animatable(0f) }
    val isActiveAura = phoneAgentState.running || ui.voicePhase == MeshVoiceListeningPhase.Listening
    val auroraGlow = rememberSubtleAuroraBrush(accent = glass.accent, active = isActiveAura)

    Box(
        contentAlignment = Alignment.BottomCenter,
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0x5A000000))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) { onDismiss() },
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 590.dp)
                .graphicsLayer {
                    translationY = sheetDragY.value.coerceAtLeast(0f)
                }
                .clip(sheetShape)
                .background(
                    Brush.verticalGradient(
                        listOf(
                            Color(0xF5121722),
                            Color(0xFA0B0E15),
                        ),
                    ),
                )
                .border(0.6.dp, Color(0x28FFFFFF), sheetShape)
                .clickable(enabled = false) {},
        ) {
            // Soft atmospheric Apple-Intelligence top luminance bloom (no harsh wireframe outline!)
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(110.dp)
                    .background(
                        Brush.verticalGradient(
                            listOf(
                                (if (isActiveAura) Color(0xFF60A5FA) else Color(0xFF94A3B8)).copy(
                                    alpha = if (isActiveAura) 0.16f else 0.08f,
                                ),
                                Color.Transparent,
                            ),
                        ),
                    ),
            )

            Column(
                verticalArrangement = Arrangement.spacedBy(14.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .navigationBarsPadding()
                    .imePadding()
                    .padding(horizontal = 20.dp, vertical = 14.dp),
            ) {
                // Top finger-tracked luminous drag handle
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .pointerInput(dismissPx) {
                            detectVerticalDragGestures(
                                onVerticalDrag = { _, dy ->
                                    val next = (sheetDragY.value + dy).coerceAtLeast(0f)
                                    scope.launch { sheetDragY.snapTo(next) }
                                },
                                onDragEnd = {
                                    if (sheetDragY.value >= dismissPx) {
                                        onDismiss()
                                    } else {
                                        scope.launch {
                                            sheetDragY.animateTo(0f, spring(dampingRatio = 0.82f, stiffness = 460f))
                                        }
                                    }
                                },
                                onDragCancel = {
                                    scope.launch {
                                        sheetDragY.animateTo(0f, spring(dampingRatio = 0.82f, stiffness = 460f))
                                    }
                                },
                            )
                        }
                        .padding(vertical = 4.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Box(
                        modifier = Modifier
                            .width(40.dp)
                            .height(4.dp)
                            .clip(CircleShape)
                            .background(if (isActiveAura) auroraGlow else Brush.horizontalGradient(listOf(Color(0x45FFFFFF), Color(0x45FFFFFF)))),
                    )
                }

            // Header Row: Astmora Core Robot Avatar + Status + Engine Config Gear + Close
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(48.dp)
                        .background(
                            Brush.radialGradient(
                                listOf(glass.accent.copy(alpha = 0.34f), Color.Transparent),
                            ),
                            CircleShape,
                        ),
                ) {
                    AstmoraCoreAvatar(
                        mood = mood,
                        rms = ui.rmsLevel,
                        unread = phoneAgentState.pendingConfirmSummary != null || ui.pendingConfirms.isNotEmpty(),
                        modifier = Modifier.size(44.dp),
                        onClick = { onToggleVoice() },
                    )
                }
                Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        text = if (showConfig) "智能中枢引擎与模型" else "Astmora 智能中枢",
                        color = Color.White,
                        fontSize = 16.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = engineBadge,
                        color = if (llmCfg.configured || ui.wsConnected) glass.accent else Color(0xB0CBD5E1),
                        fontSize = 11.5.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                GlassIconButton(
                    iconRes = R.drawable.ic_lucide_settings,
                    contentDescription = "本机模型与控屏权限",
                    size = 36.dp,
                    iconSize = 17.dp,
                    accent = if (showConfig) glass.accent else null,
                ) { showConfig = !showConfig }
                GlassIconButton(
                    iconRes = R.drawable.ic_lucide_chevron_down,
                    contentDescription = "收起",
                    size = 36.dp,
                    iconSize = 18.dp,
                ) { onDismiss() }
            }

            if (showConfig) {
                // Inline On-Device Phone Control Setup (Zero external PC required!)
                Column(
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f, fill = false)
                        .verticalScroll(rememberScrollState()),
                ) {
                    // Root Superpower One-Tap Bootstrap Card
                    if (rootDetected || rootGranted) {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(16.dp))
                                .background(Color(0x2210B981))
                                .border(0.8.dp, Color(0x6634D399), RoundedCornerShape(16.dp))
                                .padding(12.dp),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Text(
                                    text = if (rootGranted && a11yReady && shellAlive && overlayReady) {
                                        "Root 超级模式 · 已全自动就绪"
                                    } else if (rootGranted) {
                                        "Root 超级模式 · 已授权"
                                    } else {
                                        "已检测到 Root 环境"
                                    },
                                    color = Color(0xFFA7F3D0),
                                    fontSize = 12.5.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    modifier = Modifier.weight(1f),
                                )
                                Text(
                                    text = "启动/更新自愈",
                                    color = Color(0xAA6EE7B7),
                                    fontSize = 11.sp,
                                )
                            }
                            Text(
                                text = "启动与覆盖安装后已自动保活无障碍、悬浮胶囊、系统开关与 UID 2000 后台虚拟屏，无需手动开启。",
                                color = Color(0xCCE2E8F0),
                                fontSize = 11.5.sp,
                                lineHeight = 16.sp,
                            )
                            if (rootProvisionNote.isNotBlank()) {
                                Text(
                                    text = rootProvisionNote,
                                    color = Color(0xFFE2E8F0),
                                    fontSize = 11.sp,
                                )
                            }
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .weight(1.25f)
                                        .height(36.dp)
                                        .clip(RoundedCornerShape(11.dp))
                                        .background(Color(0xFF10B981))
                                        .clickable(enabled = !rootProvisionBusy) {
                                            scope.launch {
                                                rootProvisionBusy = true
                                                rootProvisionNote = "正在通过 Root 自动授权并拉起虚拟屏引擎…"
                                                val report = RootSystemBridge.provisionFullAiDesktop(
                                                    context = context,
                                                    pinDefaultHome = false,
                                                )
                                                rootGranted = report.rootGranted
                                                rootProvisionNote = report.summary
                                                a11yReady = AstmoraAccessibilityService.connected() || report.accessibilityEnabled
                                                overlayReady = PhoneAgentCapsuleOverlay.canDraw(context) || report.overlayGranted
                                                shellAlive = report.shellEngineReady || withContext(Dispatchers.IO) { AndroidControlExecutor.isShellAlive() }
                                                rootProvisionBusy = false
                                                Toast.makeText(context, report.summary, Toast.LENGTH_SHORT).show()
                                            }
                                        },
                                ) {
                                    Text(
                                        text = if (rootProvisionBusy) "自检修复中…" else "立即自检修复",
                                        color = Color(0xFF042F2E),
                                        fontSize = 12.sp,
                                        fontWeight = FontWeight.Bold,
                                    )
                                }
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .weight(1f)
                                        .height(36.dp)
                                        .clip(RoundedCornerShape(11.dp))
                                        .background(Color(0x28FFFFFF))
                                        .clickable(enabled = !rootProvisionBusy) {
                                            scope.launch {
                                                rootProvisionBusy = true
                                                val report = RootSystemBridge.provisionFullAiDesktop(
                                                    context = context,
                                                    pinDefaultHome = true,
                                                )
                                                rootGranted = report.rootGranted
                                                rootProvisionNote = report.summary
                                                a11yReady = AstmoraAccessibilityService.connected() || report.accessibilityEnabled
                                                overlayReady = PhoneAgentCapsuleOverlay.canDraw(context) || report.overlayGranted
                                                shellAlive = report.shellEngineReady || withContext(Dispatchers.IO) { AndroidControlExecutor.isShellAlive() }
                                                rootProvisionBusy = false
                                                Toast.makeText(context, report.summary, Toast.LENGTH_SHORT).show()
                                            }
                                        },
                                ) {
                                    Text(
                                        text = "锁定为默认桌面",
                                        color = Color.White,
                                        fontSize = 11.5.sp,
                                        fontWeight = FontWeight.Medium,
                                    )
                                }
                            }
                        }
                    }

                    // Readiness status chips
                    Text("手机控屏能力状态", color = Color(0xCCFFFFFF), fontSize = 12.sp, fontWeight = FontWeight.Medium)
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        StatusChip(
                            label = if (a11yReady) "无障碍 · 已就绪" else "无障碍 · 点此开启",
                            ready = a11yReady,
                        ) { AstmoraLauncherController.openAccessibilitySettings(context) }

                        StatusChip(
                            label = if (shellAlive) "虚拟屏引擎 · UID 2000" else "虚拟屏引擎 · 点此拉起",
                            ready = shellAlive,
                        ) {
                            scope.launch {
                                val res = withContext(Dispatchers.IO) {
                                    ControlShellBootstrapper.ensureStartedBlocking(context, true, 4000L)
                                }
                                shellAlive = withContext(Dispatchers.IO) { AndroidControlExecutor.isShellAlive() }
                                val msg = res.optString("message", res.optString("error", "已尝试拉起"))
                                Toast.makeText(context, msg, Toast.LENGTH_SHORT).show()
                            }
                        }

                        StatusChip(
                            label = if (overlayReady) "顶部灵动胶囊 · 已就绪" else "悬浮窗 · 点此授权",
                            ready = overlayReady,
                        ) {
                            runCatching {
                                context.startActivity(
                                    Intent(
                                        Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                                        Uri.fromParts("package", context.packageName, null),
                                    ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                                )
                            }
                        }
                    }

                    Text("本机直连大模型（免电脑独立操作手机）", color = Color(0xCCFFFFFF), fontSize = 12.sp, fontWeight = FontWeight.Medium)
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                    ) {
                        OnDeviceLlmStore.PRESETS.forEach { preset ->
                            val selected = editBaseUrl.equals(preset.baseUrl, ignoreCase = true)
                            Box(
                                modifier = Modifier
                                    .clip(RoundedCornerShape(11.dp))
                                    .background(if (selected) glass.accent.copy(alpha = 0.28f) else Color(0x18FFFFFF))
                                    .border(
                                        0.75.dp,
                                        if (selected) glass.accent else Color(0x28FFFFFF),
                                        RoundedCornerShape(11.dp),
                                    )
                                    .clickable {
                                        editBaseUrl = preset.baseUrl
                                        editModel = preset.model
                                        editVision = preset.vision
                                    }
                                    .padding(horizontal = 11.dp, vertical = 6.dp),
                            ) {
                                Text(preset.label, color = Color.White, fontSize = 11.5.sp)
                            }
                        }
                    }

                    ConfigTextField(
                        label = "API 地址（OpenAI 兼容）",
                        value = editBaseUrl,
                        placeholder = "https://api.deepseek.com/v1",
                        accent = glass.accent,
                        onValueChange = { editBaseUrl = it },
                    )
                    ConfigTextField(
                        label = "模型名称",
                        value = editModel,
                        placeholder = "deepseek-chat / doubao-1-5-vision-pro...",
                        accent = glass.accent,
                        onValueChange = { editModel = it },
                    )
                    ConfigTextField(
                        label = "API Key",
                        value = editApiKey,
                        placeholder = "sk-...",
                        accent = glass.accent,
                        secret = true,
                        onValueChange = { editApiKey = it },
                    )

                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                        TogglePill(
                            label = if (editVision) "极速+盲区看图" else "极速+盲区OCR",
                            active = true,
                            accent = glass.accent,
                            modifier = Modifier.weight(1f),
                        ) { editVision = !editVision }
                        TogglePill(
                            label = if (editVirtual) "优先后台虚拟屏" else "直接操作主屏",
                            active = editVirtual,
                            accent = glass.accent,
                            modifier = Modifier.weight(1f),
                        ) { editVirtual = !editVirtual }
                    }

                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .height(40.dp)
                                .clip(RoundedCornerShape(13.dp))
                                .background(Color(0x22FFFFFF))
                                .clickable {
                                    onReconnectServer()
                                    runCatching {
                                        context.startActivity(
                                            Intent(context, MainActivity::class.java)
                                                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                                        )
                                    }
                                    onDismiss()
                                },
                        ) {
                            Text("打开工作台 / 主机", color = Color.White, fontSize = 12.sp)
                        }
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .weight(1f)
                                .height(40.dp)
                                .clip(RoundedCornerShape(13.dp))
                                .background(glass.accent)
                                .clickable {
                                    val updated = OnDeviceLlmConfig(
                                        baseUrl = editBaseUrl,
                                        apiKey = editApiKey,
                                        model = editModel,
                                        visionEnabled = editVision,
                                        preferVirtualScreen = editVirtual,
                                    )
                                    OnDeviceLlmStore.write(context, updated)
                                    llmCfg = updated
                                    showConfig = false
                                    Toast.makeText(
                                        context,
                                        if (updated.configured) "已保存本机控屏模型" else "已更新配置",
                                        Toast.LENGTH_SHORT,
                                    ).show()
                                },
                        ) {
                            Text("保存配置", color = Color.White, fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold)
                        }
                    }
                }
            } else {
                // Active On-Device Confirmation Card
                phoneAgentState.pendingConfirmSummary?.let { summary ->
                    ConfirmBanner(
                        summary = summary,
                        onReject = { onRespondAgentConfirm(false) },
                        onApprove = { onRespondAgentConfirm(true) },
                    )
                }

                // Active Server Confirmation Card
                ui.pendingConfirms.firstOrNull()?.let { confirm ->
                    ConfirmBanner(
                        summary = confirm.summary,
                        onReject = { onRespondServerConfirm(confirm.confirmId, false) },
                        onApprove = { onRespondServerConfirm(confirm.confirmId, true) },
                    )
                }

                // Active Running Phone Agent / Structured Atlas Progress Card
                val hasVirtualSession = phoneAgentState.displayId > 0 || phoneAgentState.virtualPkg.isNotEmpty()
                if (phoneAgentState.running || hasVirtualSession) {
                    val progressFrac = (phoneAgentState.progressPercent.coerceIn(0, 100)) / 100f
                    Column(
                        verticalArrangement = Arrangement.spacedBy(9.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(18.dp))
                            .background(Color(0x1EFFFFFF))
                            .border(0.7.dp, glass.accent.copy(alpha = 0.55f), RoundedCornerShape(18.dp))
                            .padding(horizontal = 14.dp, vertical = 12.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = when {
                                        phoneAgentState.running && hasVirtualSession ->
                                            "后台虚拟屏执行中 · ${phoneAgentState.progressPercent}%"
                                        phoneAgentState.running ->
                                            "任务执行进度 · ${phoneAgentState.progressPercent}%"
                                        else ->
                                            "后台虚拟屏待查看 · ${phoneAgentState.virtualLabel.ifBlank { phoneAgentState.virtualPkg }}"
                                    },
                                    color = Color.White,
                                    fontSize = 12.5.sp,
                                    fontWeight = FontWeight.SemiBold,
                                )
                                Text(
                                    text = phoneAgentState.statusText,
                                    color = Color(0xD8E2E8F0),
                                    fontSize = 11.5.sp,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            if (hasVirtualSession) {
                                GlassActionPill(label = "切到前台", accent = glass.accent) {
                                    onBringVirtualToFront()
                                    onDismiss()
                                }
                            }
                            if (phoneAgentState.running) {
                                GlassActionPill(label = "停止", accent = Color(0xFFEF4444)) { onStopAgent() }
                            }
                        }
                        if (phoneAgentState.running) {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .height(5.dp)
                                    .clip(CircleShape)
                                    .background(Color(0x24FFFFFF)),
                            ) {
                                Box(
                                    modifier = Modifier
                                        .fillMaxWidth(progressFrac.coerceIn(0.08f, 1f))
                                        .height(5.dp)
                                        .clip(CircleShape)
                                        .background(
                                            Brush.horizontalGradient(
                                                listOf(Color(0xFFF8FAFC), Color(0xFF38BDF8), Color(0xFF818CF8)),
                                            ),
                                        ),
                                )
                            }
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                listOf("规划", "启动", "操控", "校验").forEachIndexed { idx, label ->
                                    val done = phoneAgentState.phaseIndex > idx
                                    val active = phoneAgentState.phaseIndex == idx
                                    Text(
                                        text = when {
                                            done -> "✓ $label"
                                            active -> "● $label"
                                            else -> "○ $label"
                                        },
                                        color = when {
                                            done -> Color(0xFF6EE7B7)
                                            active -> Color(0xFF7DD3FC)
                                            else -> Color(0x66FFFFFF)
                                        },
                                        fontSize = 11.sp,
                                        fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
                                    )
                                }
                            }
                        }
                    }
                }

                // Live Conversation / Step Log
                val hasLogs = ui.feed.isNotEmpty() || phoneAgentState.stepLog.isNotEmpty()
                if (hasLogs) {
                    Column(
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(max = 210.dp)
                            .clip(RoundedCornerShape(18.dp))
                            .background(Color(0x3605080D))
                            .border(0.7.dp, Color(0x20FFFFFF), RoundedCornerShape(18.dp))
                            .verticalScroll(rememberScrollState())
                            .padding(horizontal = 13.dp, vertical = 10.dp),
                    ) {
                        Row(modifier = Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                            Text("执行记录", color = Color(0x88CBD5E1), fontSize = 11.sp, modifier = Modifier.weight(1f))
                            Text(
                                text = "清空",
                                color = Color(0xAACBD5E1),
                                fontSize = 11.sp,
                                modifier = Modifier.clickable { onClearHistory() }.padding(horizontal = 4.dp),
                            )
                        }
                        phoneAgentState.stepLog.takeLast(5).forEach { line ->
                            Text(
                                text = line,
                                color = if (line.startsWith("✗")) Color(0xFFFCA5A5) else Color(0xEBFFFFFF),
                                fontSize = 12.sp,
                            )
                        }
                        ui.feed.takeLast(5).forEach { item ->
                            val color = when (item.role) {
                                "user" -> glass.accent
                                "err" -> Color(0xFFFCA5A5)
                                "step" -> Color(0xB8CBD5E1)
                                else -> Color(0xF0FFFFFF)
                            }
                            Text(
                                text = if (item.role == "user") "你：${item.text}" else item.text,
                                color = color,
                                fontSize = 12.sp,
                            )
                        }
                    }
                } else {
                    // Airy Borderless Suggestion Pills
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        ASSISTANT_SUGGESTIONS.forEach { (label, prompt) ->
                            SpringPressableBox(pressedScale = 0.94f, onClick = { onSubmitCommand(prompt) }) {
                                Box(
                                    modifier = Modifier
                                        .clip(CircleShape)
                                        .background(Color(0x16FFFFFF))
                                        .padding(horizontal = 14.dp, vertical = 8.dp),
                                ) {
                                    Text(label, color = Color(0xEBFFFFFF), fontSize = 12.5.sp, fontWeight = FontWeight.Normal)
                                }
                            }
                        }
                    }
                }

                // Voice Listening Live Transcript Preview
                if (ui.voicePhase == MeshVoiceListeningPhase.Listening || ui.voicePhase == MeshVoiceListeningPhase.Finalizing) {
                    Text(
                        text = ui.partialTranscript.takeIf { it.isNotBlank() }?.let { "正在聆听：$it" }
                            ?: "正在聆听，说完自动执行…",
                        color = Color(0xFF93C5FD),
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }

                // Flagship Unified Input Bar (Soft fill, smooth luminous orb voice button, zero harsh outline)
                val isListening = ui.voicePhase == MeshVoiceListeningPhase.Listening
                val micBrush = if (isListening) {
                    Brush.linearGradient(listOf(Color(0xFFEF4444), Color(0xFFF97316)))
                } else {
                    Brush.linearGradient(listOf(Color(0xFF60A5FA), Color(0xFF818CF8)))
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(52.dp)
                        .clip(CircleShape)
                        .background(Color(0x18FFFFFF))
                        .border(
                            0.6.dp,
                            if (isListening) Color(0x88EF4444) else Color(0x22FFFFFF),
                            CircleShape,
                        )
                        .padding(horizontal = 7.dp),
                ) {
                    SpringPressableBox(pressedScale = 0.90f, onClick = { onToggleVoice() }) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(38.dp)
                                .clip(CircleShape)
                                .background(micBrush),
                        ) {
                            Icon(
                                painter = painterResource(
                                    if (isListening) R.drawable.ic_lucide_circle_stop else R.drawable.ic_lucide_mic,
                                ),
                                contentDescription = if (isListening) "结束录音" else "语音输入",
                                tint = Color.White,
                                modifier = Modifier.size(18.dp),
                            )
                        }
                    }

                    Box(contentAlignment = Alignment.CenterStart, modifier = Modifier.weight(1f)) {
                        if (draft.isEmpty()) {
                            Text(
                                text = "对 Astmora 下达指令，或语音直接控屏",
                                color = Color(0x78FFFFFF),
                                fontSize = 13.5.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        BasicTextField(
                            value = draft,
                            onValueChange = { draft = it },
                            singleLine = true,
                            textStyle = TextStyle(color = Color.White, fontSize = 14.sp),
                            cursorBrush = SolidColor(Color(0xFF93C5FD)),
                            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
                            keyboardActions = KeyboardActions(
                                onSend = {
                                    val cmd = draft.trim()
                                    if (cmd.isNotEmpty()) {
                                        draft = ""
                                        onSubmitCommand(cmd)
                                    }
                                },
                            ),
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }

                    val canSend = draft.isNotBlank()
                    SpringPressableBox(
                        pressedScale = 0.90f,
                        onClick = {
                            if (canSend) {
                                val cmd = draft.trim()
                                draft = ""
                                onSubmitCommand(cmd)
                            }
                        },
                    ) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(38.dp)
                                .clip(CircleShape)
                                .background(if (canSend) Color.White else Color(0x16FFFFFF)),
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_arrow_up),
                                contentDescription = "发送",
                                tint = if (canSend) Color(0xFF0F172A) else Color(0x66FFFFFF),
                                modifier = Modifier.size(17.dp),
                            )
                        }
                    }
                }
            }
        }
        }
    }
}

@Composable
private fun ConfirmBanner(
    summary: String,
    onReject: () -> Unit,
    onApprove: () -> Unit,
) {
    Column(
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(16.dp))
            .background(Color(0x38F59E0B))
            .border(0.85.dp, Color(0xBBFBBF24), RoundedCornerShape(16.dp))
            .padding(12.dp),
    ) {
        Text(
            text = summary,
            color = Color.White,
            fontSize = 12.5.sp,
            fontWeight = FontWeight.SemiBold,
        )
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .weight(1f)
                    .height(34.dp)
                    .clip(RoundedCornerShape(11.dp))
                    .background(Color(0x2EFFFFFF))
                    .clickable(onClick = onReject),
            ) { Text("拒绝", color = Color.White, fontSize = 12.sp) }
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .weight(1f)
                    .height(34.dp)
                    .clip(RoundedCornerShape(11.dp))
                    .background(Color(0xFFD97706))
                    .clickable(onClick = onApprove),
            ) { Text("允许执行", color = Color.White, fontSize = 12.sp, fontWeight = FontWeight.SemiBold) }
        }
    }
}

@Composable
private fun StatusChip(label: String, ready: Boolean, onClick: () -> Unit) {
    val bg = if (ready) Color(0x2810B981) else Color(0x2AF59E0B)
    val border = if (ready) Color(0x7734D399) else Color(0x77FBBF24)
    val textColor = if (ready) Color(0xFFA7F3D0) else Color(0xFFFDE68A)
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(12.dp))
            .background(bg)
            .border(0.75.dp, border, RoundedCornerShape(12.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 6.dp),
    ) {
        Text(text = label, color = textColor, fontSize = 11.5.sp, fontWeight = FontWeight.Medium)
    }
}

@Composable
private fun ConfigTextField(
    label: String,
    value: String,
    placeholder: String,
    accent: Color,
    secret: Boolean = false,
    onValueChange: (String) -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(4.dp), modifier = Modifier.fillMaxWidth()) {
        Text(text = label, color = Color(0xA8CBD5E1), fontSize = 11.sp)
        Box(
            contentAlignment = Alignment.CenterStart,
            modifier = Modifier
                .fillMaxWidth()
                .height(40.dp)
                .clip(RoundedCornerShape(12.dp))
                .background(Color(0x24FFFFFF))
                .border(0.75.dp, Color(0x28FFFFFF), RoundedCornerShape(12.dp))
                .padding(horizontal = 12.dp),
        ) {
            if (value.isEmpty()) {
                Text(text = placeholder, color = Color(0x66FFFFFF), fontSize = 12.5.sp, maxLines = 1)
            }
            BasicTextField(
                value = value,
                onValueChange = onValueChange,
                singleLine = true,
                visualTransformation = if (secret) PasswordVisualTransformation() else androidx.compose.ui.text.input.VisualTransformation.None,
                textStyle = TextStyle(color = Color.White, fontSize = 12.5.sp),
                cursorBrush = SolidColor(accent),
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

@Composable
private fun TogglePill(
    label: String,
    active: Boolean,
    accent: Color,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val shape = RoundedCornerShape(12.dp)
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .height(34.dp)
            .clip(shape)
            .background(if (active) accent.copy(alpha = 0.24f) else Color(0x16FFFFFF))
            .border(0.75.dp, if (active) accent else Color(0x26FFFFFF), shape)
            .clickable(onClick = onClick),
    ) {
        Text(
            text = label,
            color = if (active) Color.White else Color(0xB8FFFFFF),
            fontSize = 11.5.sp,
            fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
        )
    }
}
