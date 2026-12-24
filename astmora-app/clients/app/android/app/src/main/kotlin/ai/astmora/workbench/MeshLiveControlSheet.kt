package ai.astmora.workbench

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private val MESH_LIVE_QUICK_CHIPS = listOf(
    "查天气点第一条" to "打开百度搜索今天北京天气并点进第一条总结",
    "打开微信" to "打开微信",
    "向下滚" to "向下滚",
    "急停" to "急停",
)

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
internal fun MeshLiveControlSheet(
    context: Context,
    initialDeviceId: String = "local",
    initialDeviceName: String = "本机",
    initialIsPhone: Boolean = false,
    onDismiss: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val scope = rememberCoroutineScope()
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val listState = rememberLazyListState()

    val client = remember(context.applicationContext) { MeshLiveVoiceClient(context) }
    val ui by client.state.collectAsState()

    var devices by remember { mutableStateOf<List<ControlDeviceItem>>(emptyList()) }
    var devicesLoading by remember { mutableStateOf(true) }
    var inputDraft by remember { mutableStateOf("") }
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }

    val micLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) {
            client.toggleVoiceListening(context)
        } else {
            Toast.makeText(context, "需要麦克风权限才能语音操控组网设备", Toast.LENGTH_SHORT).show()
        }
    }

    fun startOrToggleVoice() {
        haptics.tick()
        val granted = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.RECORD_AUDIO,
        ) == PackageManager.PERMISSION_GRANTED
        if (granted) {
            client.toggleVoiceListening(context)
        } else {
            micLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    LaunchedEffect(initialDeviceId, initialDeviceName) {
        client.connect(
            deviceId = initialDeviceId,
            deviceName = initialDeviceName,
            isPhone = initialIsPhone,
        )
        devicesLoading = true
        val fetched = RemoteControlApi.fetchControlDevices(context, refresh = true).getOrDefault(emptyList())
        devices = fetched
        devicesLoading = false
        val matched = fetched.firstOrNull { d ->
            d.id.equals(initialDeviceId, ignoreCase = true) ||
                d.name.equals(initialDeviceName, ignoreCase = true) ||
                (initialDeviceId.equals("local", ignoreCase = true) && d.isLocal)
        } ?: fetched.firstOrNull { it.isLocal } ?: fetched.firstOrNull()
        if (matched != null && matched.id != ui.targetDeviceId) {
            client.switchDevice(matched.id, matched.name, matched.isPhone)
        }
    }

    LaunchedEffect(ui.pendingConfirms.size) {
        while (ui.pendingConfirms.isNotEmpty()) {
            nowMs = System.currentTimeMillis()
            delay(250L)
        }
    }

    LaunchedEffect(ui.feed.size) {
        if (ui.feed.isNotEmpty()) {
            listState.animateScrollToItem(ui.feed.lastIndex)
        }
    }

    DisposableEffect(client) {
        onDispose { client.close() }
    }

    val onlineDevices = remember(devices) { devices.filter { it.online } }
    val selectedControlDevice = remember(onlineDevices, ui.targetDeviceId, ui.targetDeviceName) {
        onlineDevices.firstOrNull {
            it.id.equals(ui.targetDeviceId, ignoreCase = true) ||
                it.name.equals(ui.targetDeviceName, ignoreCase = true)
        }
    }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = colors.card,
        contentColor = colors.foreground,
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .imePadding()
                .padding(horizontal = 16.dp, vertical = 6.dp),
        ) {
            // Header with Unified Astmora Core Robot Avatar
            val coreMood = remember(ui) { resolveAstmoraCoreMood(ui) }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                AstmoraCoreAvatar(
                    mood = coreMood,
                    rms = ui.rmsLevel,
                    unread = ui.pendingConfirms.isNotEmpty(),
                    modifier = Modifier.size(40.dp),
                    onClick = { startOrToggleVoice() },
                )
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = "Astmora 跨端智能中枢",
                        color = colors.foreground,
                        fontSize = 15.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "当前目标：${if (ui.targetIsPhone) "手机" else "主机"} · ${ui.targetDeviceName} · ${ui.mode.label}",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                TonalPillButton(
                    label = if (ui.ttsEnabled) "🔊 播报开" else "🔇 静音",
                    onClick = {
                        haptics.tick()
                        client.setTtsEnabled(!ui.ttsEnabled)
                    },
                )
                TonalPillButton(
                    label = "📺 隔离屏",
                    enabled = selectedControlDevice != null,
                    onClick = {
                        selectedControlDevice?.let { dev ->
                            RemoteDesktopActivity.launch(
                                context = context,
                                device = dev,
                                linkLabel = if (dev.isLocal) "当前主机" else "语音接管",
                            )
                        }
                    },
                )
                TextButton("关闭") { onDismiss() }
            }

            // Online Mesh Device Chip Strip
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState()),
            ) {
                if (devicesLoading && onlineDevices.isEmpty()) {
                    Text(
                        text = "正在拉取在线组网设备…",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                        modifier = Modifier.padding(vertical = 4.dp),
                    )
                } else {
                    onlineDevices.forEach { dev ->
                        val active = dev.id.equals(ui.targetDeviceId, ignoreCase = true) ||
                            dev.name.equals(ui.targetDeviceName, ignoreCase = true)
                        val icon = if (dev.isPhone) "📱" else "💻"
                        val tag = if (dev.isLocal) " · 本机" else ""
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                            modifier = Modifier
                                .clip(RoundedCornerShape(14.dp))
                                .background(
                                    if (active) colors.brand.copy(alpha = 0.22f) else colors.muted,
                                )
                                .border(
                                    1.dp,
                                    if (active) colors.brandBright.copy(alpha = 0.65f) else colors.border,
                                    RoundedCornerShape(14.dp),
                                )
                                .clickable {
                                    haptics.tick()
                                    client.switchDevice(dev.id, dev.name, dev.isPhone)
                                }
                                .padding(horizontal = 10.dp, vertical = 6.dp),
                        ) {
                            Text(
                                text = "$icon ${dev.name}$tag",
                                color = if (active) colors.brandBright else colors.foreground,
                                fontSize = 12.sp,
                                fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
                            )
                        }
                    }
                    SmallButton(
                        label = if (devicesLoading) "…" else "刷新",
                        enabled = !devicesLoading,
                    ) {
                        scope.launch {
                            devicesLoading = true
                            devices = RemoteControlApi.fetchControlDevices(context, refresh = true)
                                .getOrDefault(devices)
                            devicesLoading = false
                        }
                    }
                }
            }

            // 2 Fixed Screen Modes (隔离屏 / 主屏幕) + Emergency Stop
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth(),
            ) {
                MeshLiveMode.entries.forEach { mode ->
                    val selected = ui.mode == mode && !ui.humanTakeover
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .weight(1f)
                            .height(32.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .background(if (selected) colors.brand.copy(alpha = 0.22f) else colors.muted)
                            .border(
                                1.dp,
                                if (selected) colors.brandBright else colors.border,
                                RoundedCornerShape(8.dp),
                            )
                            .clickable {
                                haptics.tick()
                                client.setMode(mode)
                            },
                    ) {
                        Text(
                            text = mode.label,
                            color = if (selected) colors.brandBright else colors.foreground,
                            fontSize = 12.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                        )
                    }
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(32.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.destructive.copy(alpha = 0.16f))
                        .border(1.dp, colors.destructive.copy(alpha = 0.55f), RoundedCornerShape(8.dp))
                        .clickable {
                            haptics.tick()
                            client.emergencyStop()
                        }
                        .padding(horizontal = 12.dp),
                ) {
                    Text(
                        text = "急停",
                        color = colors.destructive,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }

            // Inline 30s Confirmation Banner
            ui.pendingConfirms.firstOrNull()?.let { confirm ->
                val secsLeft = ((confirm.expiresAtMs - nowMs).coerceAtLeast(0L) + 999L) / 1000L
                Column(
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(Color(0x33F59E0B))
                        .border(1.dp, Color(0x99F59E0B), RoundedCornerShape(10.dp))
                        .padding(10.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            text = "⚠ ${confirm.summary}",
                            color = colors.foreground,
                            fontSize = 12.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            modifier = Modifier.weight(1f),
                        )
                        Text(
                            text = "${secsLeft}s",
                            color = Color(0xFFFBBF24),
                            fontSize = 11.5.sp,
                            fontFamily = FontFamily.Monospace,
                        )
                    }
                    if (confirm.command.isNotBlank()) {
                        Text(
                            text = confirm.command,
                            color = colors.mutedForeground,
                            fontSize = 11.sp,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        TonalPillButton(
                            label = "拒绝",
                            container = colors.muted,
                            content = colors.foreground,
                            modifier = Modifier.weight(1f),
                        ) {
                            client.respondConfirm(confirm.confirmId, false)
                        }
                        TonalPillButton(
                            label = "允许执行",
                            container = Color(0xFFD97706),
                            content = Color.White,
                            modifier = Modifier.weight(1f),
                        ) {
                            client.respondConfirm(confirm.confirmId, true)
                        }
                    }
                }
            }

            // Live Feed / Status Area
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 120.dp, max = 230.dp)
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.background.copy(alpha = 0.65f))
                    .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                    .padding(10.dp),
            ) {
                if (ui.feed.isEmpty()) {
                    Text(
                        text = "默认在隔离屏中执行，多智能体常驻复用，不打扰主屏操作，点右上角「📺 隔离屏」可随时画面接管。按下方 🎤 说话或输入指令（如：「在 workstation 上查一下今天北京天气并总结」「在小米上打开微信」「往下滚」）。",
                        color = colors.mutedForeground,
                        fontSize = 12.sp,
                        lineHeight = 17.sp,
                    )
                } else {
                    LazyColumn(
                        state = listState,
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        items(ui.feed, key = { it.id }) { item ->
                            val prefix = when (item.role) {
                                "user" -> "你："
                                "step" -> "· "
                                "err" -> "⚠ "
                                else -> "🐮 "
                            }
                            val textColor = when (item.role) {
                                "user" -> colors.brandBright
                                "step" -> colors.mutedForeground
                                "err" -> colors.destructive
                                else -> colors.foreground
                            }
                            val tail = item.elapsedMs?.let { " · ${it}ms" }.orEmpty()
                            Text(
                                text = "$prefix${item.text}$tail",
                                color = textColor,
                                fontSize = if (item.role == "step") 11.5.sp else 12.5.sp,
                                lineHeight = 17.sp,
                            )
                        }
                    }
                }
            }

            // Quick Prompt Chips
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                MESH_LIVE_QUICK_CHIPS.forEach { (label, prompt) ->
                    Box(
                        modifier = Modifier
                            .clip(RoundedCornerShape(14.dp))
                            .background(colors.muted)
                            .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                            .clickable {
                                haptics.tick()
                                client.sendCommand(prompt)
                            }
                            .padding(horizontal = 10.dp, vertical = 5.dp),
                    ) {
                        Text(
                            text = label,
                            color = colors.foreground,
                            fontSize = 11.5.sp,
                        )
                    }
                }
            }

            // Live status indicator
            if (ui.statusText.isNotBlank() || ui.voicePhase != MeshVoiceListeningPhase.Idle) {
                val barText = when (ui.voicePhase) {
                    MeshVoiceListeningPhase.Listening ->
                        ui.partialTranscript.takeIf { it.isNotBlank() }?.let { "🎙 $it" }
                            ?: "🎙 正在聆听，说完停顿自动发送（再点结束）…"
                    MeshVoiceListeningPhase.Finalizing -> "🎙 正在精修识别结果…"
                    MeshVoiceListeningPhase.Thinking -> ui.statusText.ifBlank { "🧠 正在分析与执行…" }
                    MeshVoiceListeningPhase.Speaking -> "🔊 正在语音播报结果（点 🎤 可打断）"
                    MeshVoiceListeningPhase.Idle -> ui.statusText
                }
                Text(
                    text = barText,
                    color = if (ui.lastError.isNotBlank()) colors.destructive else colors.brandBright,
                    fontSize = 12.sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            // Input Box + Send + Big Voice Button
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Box(
                    contentAlignment = Alignment.CenterStart,
                    modifier = Modifier
                        .weight(1f)
                        .height(42.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.background)
                        .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                        .padding(horizontal = 12.dp),
                ) {
                    if (inputDraft.isEmpty()) {
                        Text(
                            text = "输入或语音说跨设备指令…",
                            color = colors.mutedForeground,
                            fontSize = 13.sp,
                        )
                    }
                    BasicTextField(
                        value = inputDraft,
                        onValueChange = { inputDraft = it },
                        singleLine = true,
                        textStyle = TextStyle(color = colors.foreground, fontSize = 13.sp),
                        cursorBrush = SolidColor(colors.brandBright),
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
                        keyboardActions = KeyboardActions(
                            onSend = {
                                val cmd = inputDraft.trim()
                                if (cmd.isNotEmpty()) {
                                    inputDraft = ""
                                    client.sendCommand(cmd)
                                }
                            },
                        ),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }

                SmallButton(
                    label = if (ui.busy) "…" else "发送",
                    enabled = inputDraft.trim().isNotEmpty(),
                ) {
                    val cmd = inputDraft.trim()
                    if (cmd.isNotEmpty()) {
                        inputDraft = ""
                        client.sendCommand(cmd)
                    }
                }

                val isListening = ui.voicePhase == MeshVoiceListeningPhase.Listening
                val isSpeaking = ui.voicePhase == MeshVoiceListeningPhase.Speaking
                val micBg = when {
                    isListening -> Color(0xFFDC2626)
                    isSpeaking -> Color(0xFF059669)
                    else -> colors.brand
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(42.dp)
                        .clip(RoundedCornerShape(21.dp))
                        .background(micBg)
                        .clickable { startOrToggleVoice() }
                        .padding(horizontal = 14.dp),
                ) {
                    Text(
                        text = when {
                            isListening -> "🎤 完成"
                            isSpeaking -> "🔊 打断"
                            else -> "🎤 说话"
                        },
                        color = Color.White,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }
            Spacer(modifier = Modifier.height(6.dp))
        }
    }
}
