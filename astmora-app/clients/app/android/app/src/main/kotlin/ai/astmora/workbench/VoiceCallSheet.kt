package ai.astmora.workbench

import android.content.Context
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties

private const val VOICE_PREFS_NAME = "astmora_voice_call_prefs"
private const val KEY_PREFERRED_VOICE = "preferred_voice"
private const val KEY_PREFERRED_MODE = "preferred_mode"

private fun readPreferredVoice(context: Context): String {
    return runCatching {
        context.getSharedPreferences(VOICE_PREFS_NAME, Context.MODE_PRIVATE)
            .getString(KEY_PREFERRED_VOICE, "")
            .orEmpty()
            .trim()
    }.getOrDefault("")
}

private fun savePreferredVoice(context: Context, voice: String) {
    runCatching {
        context.getSharedPreferences(VOICE_PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY_PREFERRED_VOICE, voice)
            .apply()
    }
}

private fun readPreferredMode(context: Context): HubVoiceCallMode {
    val raw = runCatching {
        context.getSharedPreferences(VOICE_PREFS_NAME, Context.MODE_PRIVATE)
            .getString(KEY_PREFERRED_MODE, "handsfree")
            .orEmpty()
    }.getOrDefault("handsfree")
    return if (raw == "manual") HubVoiceCallMode.Manual else HubVoiceCallMode.HandsFree
}

private fun savePreferredMode(context: Context, mode: HubVoiceCallMode) {
    runCatching {
        context.getSharedPreferences(VOICE_PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY_PREFERRED_MODE, if (mode == HubVoiceCallMode.Manual) "manual" else "handsfree")
            .apply()
    }
}

@Composable
internal fun VoiceCallSheet(
    agentId: String,
    agentName: String,
    sessionId: String,
    callId: String = "",
    openingLine: String = "",
    onDismiss: () -> Unit,
    onTurnCompleted: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val haptics = rememberWorkbenchHaptics()
    val listState = rememberLazyListState()
    val scope = rememberCoroutineScope()

    val storedVoice = remember { readPreferredVoice(context) }
    val storedMode = remember { readPreferredMode(context) }
    val robotProfile by AstmoraRobotProfileStore.profile.collectAsState()
    val effectiveAgentName = if (agentId == INTELLIGENCE_HUB_AGENT_ID || agentName == "傻妞" || agentName == "智能中枢") {
        robotProfile.persona.shortBadge
    } else {
        agentName
    }
    val initialVoiceName = storedVoice.ifBlank { robotProfile.ttsVoice.ifBlank { "Dylan" } }

    var snap by remember {
        mutableStateOf(
            HubVoiceCallSnapshot(
                mode = storedMode,
                voice = initialVoiceName,
            ),
        )
    }
    var audioStatus by remember { mutableStateOf<AudioStatusSnapshot?>(null) }
    var voices by remember { mutableStateOf<List<AudioVoiceOption>>(emptyList()) }
    var voiceprintStatus by remember { mutableStateOf<VoiceprintStatusSnapshot?>(null) }
    var showVoiceprintPanel by remember { mutableStateOf(false) }
    var vpBusyLabel by remember { mutableStateOf("") }
    var vpFeedback by remember { mutableStateOf("") }
    var textDraft by remember { mutableStateOf("") }

    val client = remember(agentId, sessionId, callId) {
        HubVoiceCallClient(
            context = context,
            agentId = agentId.ifBlank { INTELLIGENCE_HUB_AGENT_ID },
            sessionId = sessionId.ifBlank { "main" },
            initialVoice = initialVoiceName,
            language = "zh",
            initialMode = storedMode,
            continuousVad = true,
            callId = callId,
            openingLine = openingLine,
            onSnapshot = { next -> snap = next },
            onTurnCompleted = onTurnCompleted,
        )
    }

    DisposableEffect(client) {
        client.start()
        onDispose { client.close() }
    }

    LaunchedEffect(Unit) {
        runCatching { WorkbenchApi.fetchAudioStatus(probe = true) }
            .onSuccess { audioStatus = it }
        runCatching { WorkbenchApi.fetchAudioVoices() }
            .onSuccess { (defaultVoice, list) ->
                voices = list
                if (storedVoice.isBlank() && defaultVoice.isNotBlank()) {
                    client.setVoice(defaultVoice)
                }
            }
        runCatching { WorkbenchApi.fetchVoiceprintStatus() }
            .onSuccess { voiceprintStatus = it }
    }

    LaunchedEffect(snap.transcript.size, snap.transcript.lastOrNull()?.text?.length, snap.partialUserText) {
        val count = snap.transcript.size + if (snap.partialUserText.isNotBlank()) 1 else 0
        if (count > 0) {
            runCatching { listState.animateScrollToItem(count - 1) }
        }
    }

    val rawEnergy = when (snap.state) {
        HubVoiceCallState.Speaking -> maxOf(0.18f, snap.assistantLevel)
        HubVoiceCallState.Listening -> maxOf(0.16f, snap.userLevel)
        HubVoiceCallState.Thinking, HubVoiceCallState.Transcribing -> 0.22f
        else -> 0.05f
    }
    val smoothEnergy by animateFloatAsState(
        targetValue = rawEnergy,
        animationSpec = spring(stiffness = Spring.StiffnessMediumLow, dampingRatio = Spring.DampingRatioNoBouncy),
        label = "voice-orb-energy",
    )

    val statusText = when {
        !snap.connected -> "正在建立语音通道…"
        snap.state == HubVoiceCallState.Listening ->
            if (snap.mode == HubVoiceCallMode.Manual) "正在聆听，点击机器人结束发送" else "正在聆听…"
        snap.state == HubVoiceCallState.Transcribing -> "正在精准转写…"
        snap.state == HubVoiceCallState.Thinking -> snap.activeToolLabel.ifBlank { "${effectiveAgentName}正在思考…" }
        snap.state == HubVoiceCallState.Speaking -> "正在语音回复 · 开口或点击可随时打断"
        snap.state == HubVoiceCallState.Interrupted -> "已打断，请继续说"
        snap.state == HubVoiceCallState.Closed -> "语音通话已断开"
        snap.micMuted -> "麦克风已静音"
        !snap.micActive -> "麦克风未就绪，可使用下方文字对话"
        snap.mode == HubVoiceCallMode.Manual -> "点击机器人或下方按钮开始说话"
        else -> "免提监听中，直接开口对话"
    }

    val coreMood = when (snap.state) {
        HubVoiceCallState.Listening -> AstmoraCoreMood.Listening
        HubVoiceCallState.Speaking -> AstmoraCoreMood.Speaking
        HubVoiceCallState.Thinking, HubVoiceCallState.Transcribing -> AstmoraCoreMood.Thinking
        HubVoiceCallState.Closed -> AstmoraCoreMood.Stopped
        else -> AstmoraCoreMood.Standby
    }

    val asrReady = audioStatus?.asrAvailable ?: snap.asrConfigured
    val ttsReady = audioStatus?.ttsAvailable ?: snap.ttsConfigured

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            dismissOnBackPress = true,
            dismissOnClickOutside = false,
        ),
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .background(colors.background)
                .statusBarsPadding()
                .navigationBarsPadding()
                .imePadding(),
        ) {
            // Top bar: title + live ASR/TTS dots + mode segmented toggle
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 18.dp, vertical = 14.dp),
            ) {
                AstmoraCoreAvatar(
                    mood = coreMood,
                    rms = smoothEnergy,
                    modifier = Modifier.size(width = 34.dp, height = 42.dp),
                )
                Spacer(modifier = Modifier.width(8.dp))
                Column(modifier = Modifier.weight(1f)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            text = "$effectiveAgentName · 语音对话",
                            color = colors.foreground,
                            fontSize = 15.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        if (snap.aecActive) {
                            Spacer(modifier = Modifier.width(6.dp))
                            Text(
                                text = "AEC",
                                color = colors.brandBright,
                                fontSize = 10.sp,
                                fontWeight = FontWeight.Medium,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(6.dp))
                                    .background(colors.brand.copy(alpha = 0.14f))
                                    .padding(horizontal = 5.dp, vertical = 1.dp),
                            )
                        }
                    }
                    Spacer(modifier = Modifier.height(2.dp))
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        StatusDotLabel(
                            ok = asrReady,
                            label = "ASR ${audioStatus?.asrModel?.ifBlank { "就绪" } ?: if (asrReady) "就绪" else "未连"}" +
                                if (audioStatus?.asrVad?.isNotBlank() == true) " · Silero" else "",
                        )
                        StatusDotLabel(
                            ok = ttsReady,
                            label = "TTS ${audioStatus?.ttsModel?.ifBlank { "就绪" } ?: if (ttsReady) "就绪" else "未连"}" +
                                if (audioStatus?.ttsStreaming == true) " · 流式" else "",
                        )
                    }
                }

                // Mode toggle (免提 / 按键)
                Row(
                    modifier = Modifier
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.muted)
                        .padding(2.dp),
                ) {
                    ModeChip(
                        label = "免提",
                        selected = snap.mode == HubVoiceCallMode.HandsFree,
                        onClick = {
                            haptics.tick()
                            savePreferredMode(context, HubVoiceCallMode.HandsFree)
                            client.setMode(HubVoiceCallMode.HandsFree)
                        },
                    )
                    ModeChip(
                        label = "按键",
                        selected = snap.mode == HubVoiceCallMode.Manual,
                        onClick = {
                            haptics.tick()
                            savePreferredMode(context, HubVoiceCallMode.Manual)
                            client.setMode(HubVoiceCallMode.Manual)
                        },
                    )
                }
            }

            // Selectable voice chips + Voiceprint chip row
            val vpEnrolled = voiceprintStatus?.enrolled == true
            val vpActive = vpEnrolled && snap.voiceprintEnabled
            if (voices.isNotEmpty() || voiceprintStatus?.available == true) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState())
                        .padding(horizontal = 18.dp, vertical = 2.dp),
                ) {
                    if (voiceprintStatus?.available == true || audioStatus?.voiceprintAvailable == true) {
                        val vpLabel = when {
                            vpActive -> "声纹保护中"
                            vpEnrolled -> "声纹已暂停"
                            else -> "录入声纹"
                        }
                        val vpBg = when {
                            showVoiceprintPanel -> colors.brand
                            vpActive -> Color(0xFF10B981).copy(alpha = 0.16f)
                            else -> colors.muted
                        }
                        val vpFg = when {
                            showVoiceprintPanel -> colors.onBrand
                            vpActive -> Color(0xFF10B981)
                            else -> colors.foreground
                        }
                        Text(
                            text = vpLabel,
                            color = vpFg,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                            maxLines = 1,
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(vpBg)
                                .border(
                                    1.dp,
                                    if (vpActive && !showVoiceprintPanel) Color(0xFF10B981).copy(alpha = 0.45f) else Color.Transparent,
                                    RoundedCornerShape(999.dp),
                                )
                                .bouncyClickable(pressedScale = 0.94f) {
                                    haptics.tick()
                                    showVoiceprintPanel = !showVoiceprintPanel
                                    vpFeedback = ""
                                }
                                .padding(horizontal = 10.dp, vertical = 5.dp),
                        )
                    }
                    voices.forEach { v ->
                        val selected = v.id.equals(snap.voice, ignoreCase = true)
                        Text(
                            text = v.name,
                            color = if (selected) colors.onBrand else colors.mutedForeground,
                            fontSize = 11.sp,
                            fontWeight = if (selected) FontWeight.Medium else FontWeight.Normal,
                            maxLines = 1,
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(if (selected) colors.brand else colors.muted)
                                .bouncyClickable(pressedScale = 0.94f) {
                                    haptics.tick()
                                    savePreferredVoice(context, v.id)
                                    client.setVoice(v.id)
                                }
                                .padding(horizontal = 10.dp, vertical = 5.dp),
                        )
                    }
                }
            }

            if (showVoiceprintPanel) {
                val ownerProfile = voiceprintStatus?.profiles?.firstOrNull()
                val sampleCount = ownerProfile?.samplesCount ?: 0
                val totalSecs = ownerProfile?.totalSpeechSecs ?: 0.0
                Column(
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 18.dp, vertical = 6.dp)
                        .clip(RoundedCornerShape(14.dp))
                        .background(colors.card)
                        .border(1.dp, colors.border, RoundedCornerShape(14.dp))
                        .padding(12.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = if (sampleCount > 0) "主人声纹已录入（${sampleCount} 段 · %.1f 秒）".format(totalSecs) else "尚未录入主人声纹",
                                color = colors.foreground,
                                fontSize = 13.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                text = "开启后自动过滤旁人/电视声音，仅响应主人本人",
                                color = colors.mutedForeground,
                                fontSize = 11.sp,
                            )
                        }
                        if (sampleCount > 0) {
                            Text(
                                text = if (snap.voiceprintEnabled) "已开启" else "已关闭",
                                color = if (snap.voiceprintEnabled) colors.onBrand else colors.mutedForeground,
                                fontSize = 11.sp,
                                fontWeight = FontWeight.Medium,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(999.dp))
                                    .background(if (snap.voiceprintEnabled) Color(0xFF10B981) else colors.muted)
                                    .bouncyClickable(pressedScale = 0.94f) {
                                        val next = !snap.voiceprintEnabled
                                        haptics.tick()
                                        client.setVoiceprintEnabled(next)
                                        scope.launch {
                                            WorkbenchApi.updateVoiceprintSettings(enabled = next)
                                                .onSuccess { (en, thr) ->
                                                    voiceprintStatus = (voiceprintStatus ?: VoiceprintStatusSnapshot())
                                                        .copy(enabled = en, threshold = thr)
                                                }
                                        }
                                    }
                                    .padding(horizontal = 10.dp, vertical = 5.dp),
                            )
                        }
                    }

                    Text(
                        text = "请点击录入并自然朗读：「你好智能中枢，我是你的主人，今天帮我处理一下待办事项」",
                        color = colors.mutedForeground,
                        fontSize = 11.sp,
                        lineHeight = 16.sp,
                    )

                    Row(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            text = if (vpBusyLabel.isNotBlank()) vpBusyLabel else if (sampleCount == 0) "录入声纹 (3.5秒)" else "补充样本 (${sampleCount}/3)",
                            color = colors.onBrand,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                            textAlign = TextAlign.Center,
                            modifier = Modifier
                                .weight(1f)
                                .clip(RoundedCornerShape(10.dp))
                                .background(if (vpBusyLabel.isBlank() && snap.micActive) colors.brand else colors.brand.copy(alpha = 0.45f))
                                .bouncyClickable(enabled = vpBusyLabel.isBlank() && snap.micActive, pressedScale = 0.95f) {
                                    haptics.tick()
                                    vpBusyLabel = "正在录音 3.5 秒…"
                                    vpFeedback = ""
                                    scope.launch {
                                        val wav = withContext(Dispatchers.IO) {
                                            client.captureVoiceprintWavBlocking(3500)
                                        }
                                        vpBusyLabel = "正在提取声纹…"
                                        WorkbenchApi.enrollVoiceprintWav(wav, append = sampleCount > 0)
                                            .onSuccess { st ->
                                                voiceprintStatus = st
                                                client.setVoiceprintEnabled(st.enabled)
                                                val cnt = st.profiles.firstOrNull()?.samplesCount ?: 1
                                                vpFeedback = "录入成功（共 $cnt 段），建议录 2~3 段不同语调更稳"
                                            }
                                            .onFailure { err ->
                                                vpFeedback = err.message ?: "录入失败，请靠近麦克风清晰朗读"
                                            }
                                        vpBusyLabel = ""
                                    }
                                }
                                .padding(vertical = 8.dp),
                        )

                        if (sampleCount > 0) {
                            Text(
                                text = "测试识别",
                                color = colors.foreground,
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Medium,
                                textAlign = TextAlign.Center,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(colors.muted)
                                    .bouncyClickable(enabled = vpBusyLabel.isBlank() && snap.micActive, pressedScale = 0.95f) {
                                        haptics.tick()
                                        vpBusyLabel = "请说话 3 秒…"
                                        vpFeedback = ""
                                        scope.launch {
                                            val wav = withContext(Dispatchers.IO) {
                                                client.captureVoiceprintWavBlocking(3000)
                                            }
                                            vpBusyLabel = "正在比对…"
                                            WorkbenchApi.verifyVoiceprintWav(
                                                wav,
                                                threshold = voiceprintStatus?.threshold ?: 0.58,
                                            ).onSuccess { r ->
                                                vpFeedback = if (r.matched) {
                                                    "✓ 识别为主人本人（相似度 %.2f）".format(r.score)
                                                } else {
                                                    "✕ 非主人声纹（相似度 %.2f < %.2f）".format(r.score, r.threshold)
                                                }
                                            }.onFailure { err ->
                                                vpFeedback = err.message ?: "校验失败"
                                            }
                                            vpBusyLabel = ""
                                        }
                                    }
                                    .padding(horizontal = 12.dp, vertical = 8.dp),
                            )
                            Text(
                                text = "清除",
                                color = colors.destructive,
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Medium,
                                textAlign = TextAlign.Center,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(colors.destructive.copy(alpha = 0.1f))
                                    .bouncyClickable(enabled = vpBusyLabel.isBlank(), pressedScale = 0.95f) {
                                        haptics.tick()
                                        scope.launch {
                                            WorkbenchApi.deleteVoiceprint("owner")
                                                .onSuccess { st ->
                                                    voiceprintStatus = st
                                                    vpFeedback = "已清除主人声纹"
                                                }
                                        }
                                    }
                                    .padding(horizontal = 10.dp, vertical = 8.dp),
                            )
                        }
                    }

                    if (vpFeedback.isNotBlank()) {
                        Text(
                            text = vpFeedback,
                            color = if (vpFeedback.startsWith("✕") || vpFeedback.contains("失败")) colors.destructive else Color(0xFF10B981),
                            fontSize = 11.sp,
                        )
                    }
                }
            }

            if (snap.voiceprintNotice.isNotBlank()) {
                Text(
                    text = snap.voiceprintNotice,
                    color = Color(0xFFF59E0B),
                    fontSize = 11.sp,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 18.dp, vertical = 4.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(Color(0xFFF59E0B).copy(alpha = 0.12f))
                        .padding(horizontal = 12.dp, vertical = 6.dp),
                )
            }

            if (snap.error.isNotBlank()) {
                Text(
                    text = snap.error,
                    color = colors.destructive,
                    fontSize = 12.sp,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 18.dp, vertical = 6.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(colors.destructive.copy(alpha = 0.1f))
                        .padding(horizontal = 12.dp, vertical = 8.dp),
                )
            }

            // Central Living Hoodie Robot voice stage (unified boy/girl persona)
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(0.95f),
            ) {
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(width = 176.dp, height = 204.dp)
                            .bouncyClickable(pressedScale = 0.94f) {
                                haptics.tick()
                                when (snap.state) {
                                    HubVoiceCallState.Speaking, HubVoiceCallState.Thinking -> client.bargeIn()
                                    HubVoiceCallState.Listening -> client.stopManualTalk(cancel = false)
                                    else -> if (snap.micActive && !snap.micMuted) client.startManualTalk()
                                }
                            },
                    ) {
                        AstmoraCoreAvatar(
                            mood = coreMood,
                            rms = smoothEnergy,
                            animate = true,
                            modifier = Modifier.fillMaxSize(),
                        )
                    }

                    Spacer(modifier = Modifier.height(10.dp))
                    Text(
                        text = statusText,
                        color = colors.foreground,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.Medium,
                        textAlign = TextAlign.Center,
                        modifier = Modifier.padding(horizontal = 24.dp),
                    )
                    if (snap.activeTargetDeviceName.isNotBlank()) {
                        Spacer(modifier = Modifier.height(6.dp))
                        Text(
                            text = "焦点设备：${snap.activeTargetDeviceName}",
                            color = colors.mutedForeground,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(colors.muted)
                                .padding(horizontal = 10.dp, vertical = 3.dp),
                        )
                    }
                    if (snap.activeToolLabel.isNotBlank()) {
                        Spacer(modifier = Modifier.height(6.dp))
                        Text(
                            text = snap.activeToolLabel,
                            color = colors.brandBright,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(colors.brand.copy(alpha = 0.12f))
                                .padding(horizontal = 10.dp, vertical = 4.dp),
                        )
                    }
                }
            }

            // Cross-device high-risk Confirm Pill mirrored from active target device
            if (snap.pendingConfirms.isNotEmpty()) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp, vertical = 6.dp),
                ) {
                    snap.pendingConfirms.forEach { cfm ->
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(14.dp))
                                .background(Color(0xFFF59E0B).copy(alpha = 0.12f))
                                .border(1.dp, Color(0xFFF59E0B).copy(alpha = 0.45f), RoundedCornerShape(14.dp))
                                .padding(horizontal = 12.dp, vertical = 10.dp),
                        ) {
                            Text(
                                text = "跨设备高危确认 · ${cfm.deviceId.ifBlank { snap.activeTargetDeviceName.ifBlank { "目标设备" } }}",
                                color = Color(0xFFD97706),
                                fontSize = 11.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Spacer(modifier = Modifier.height(3.dp))
                            Text(
                                text = cfm.summary,
                                color = colors.foreground,
                                fontSize = 12.sp,
                            )
                            if (cfm.command.isNotBlank()) {
                                Spacer(modifier = Modifier.height(2.dp))
                                Text(
                                    text = cfm.command,
                                    color = colors.mutedForeground,
                                    fontSize = 11.sp,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            Spacer(modifier = Modifier.height(8.dp))
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Text(
                                    text = "取消",
                                    color = colors.foreground,
                                    fontSize = 12.sp,
                                    fontWeight = FontWeight.Medium,
                                    textAlign = TextAlign.Center,
                                    modifier = Modifier
                                        .weight(1f)
                                        .clip(RoundedCornerShape(10.dp))
                                        .background(colors.muted)
                                        .bouncyClickable(pressedScale = 0.95f) {
                                            haptics.tick()
                                            client.resolveConfirm(cfm.confirmId, allow = false, reason = "手机语音通话取消")
                                        }
                                        .padding(vertical = 7.dp),
                                )
                                Text(
                                    text = "确认执行",
                                    color = Color.White,
                                    fontSize = 12.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    textAlign = TextAlign.Center,
                                    modifier = Modifier
                                        .weight(1f)
                                        .clip(RoundedCornerShape(10.dp))
                                        .background(Color(0xFFD97706))
                                        .bouncyClickable(pressedScale = 0.95f) {
                                            haptics.tick()
                                            client.resolveConfirm(cfm.confirmId, allow = true, reason = "手机语音通话确认")
                                        }
                                        .padding(vertical = 7.dp),
                                )
                            }
                        }
                    }
                }
            }

            // Live captions stream
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(0.75f)
                    .padding(horizontal = 16.dp)
                    .clip(RoundedCornerShape(16.dp))
                    .background(colors.card)
                    .border(1.dp, colors.border, RoundedCornerShape(16.dp)),
            ) {
                if (snap.transcript.isEmpty() && snap.partialUserText.isBlank()) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .fillMaxSize()
                            .padding(16.dp),
                    ) {
                        Text(
                            text = "实时字幕与智能中枢回复会显示在这里，并自动同步到主对话记录。",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                            textAlign = TextAlign.Center,
                        )
                    }
                } else {
                    LazyColumn(
                        state = listState,
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier
                            .fillMaxSize()
                            .padding(12.dp),
                    ) {
                        items(snap.transcript, key = { it.id }) { item ->
                            val isUser = item.role == "user"
                            Row(
                                horizontalArrangement = if (isUser) Arrangement.End else Arrangement.Start,
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Text(
                                    text = item.text,
                                    color = if (isUser) colors.onBrand else colors.foreground,
                                    fontSize = 13.sp,
                                    lineHeight = 19.sp,
                                    modifier = Modifier
                                        .widthIn(max = 280.dp)
                                        .clip(RoundedCornerShape(14.dp))
                                        .background(if (isUser) colors.brand else colors.background)
                                        .then(
                                            if (isUser) Modifier
                                            else Modifier.border(1.dp, colors.border, RoundedCornerShape(14.dp)),
                                        )
                                        .padding(horizontal = 12.dp, vertical = 8.dp),
                                )
                            }
                        }
                        if (snap.partialUserText.isNotBlank()) {
                            item(key = "partial-user") {
                                Row(
                                    horizontalArrangement = Arrangement.End,
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Text(
                                        text = "${snap.partialUserText}…",
                                        color = colors.brandBright,
                                        fontSize = 13.sp,
                                        modifier = Modifier
                                            .widthIn(max = 280.dp)
                                            .clip(RoundedCornerShape(14.dp))
                                            .background(colors.brand.copy(alpha = 0.12f))
                                            .border(1.dp, colors.brand.copy(alpha = 0.35f), RoundedCornerShape(14.dp))
                                            .padding(horizontal = 12.dp, vertical = 8.dp),
                                    )
                                }
                            }
                        }
                    }
                }
            }

            // Optional quick text input bar
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 10.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(colors.card)
                    .border(1.dp, colors.border, RoundedCornerShape(999.dp))
                    .padding(start = 14.dp, end = 6.dp, top = 6.dp, bottom = 6.dp),
            ) {
                Box(modifier = Modifier.weight(1f)) {
                    if (textDraft.isEmpty()) {
                        Text(
                            text = "也可直接打字提问，中枢会语音播报回复…",
                            color = colors.mutedForeground,
                            fontSize = 12.sp,
                        )
                    }
                    BasicTextField(
                        value = textDraft,
                        onValueChange = { textDraft = it },
                        singleLine = true,
                        textStyle = TextStyle(color = colors.foreground, fontSize = 13.sp),
                        cursorBrush = SolidColor(colors.brandBright),
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
                        keyboardActions = KeyboardActions(
                            onSend = {
                                val t = textDraft.trim()
                                if (t.isNotEmpty() && snap.connected) {
                                    client.sendText(t)
                                    textDraft = ""
                                }
                            },
                        ),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(28.dp)
                        .clip(CircleShape)
                        .background(
                            if (textDraft.isNotBlank() && snap.connected) colors.brand else colors.muted,
                        )
                        .bouncyClickable(enabled = textDraft.isNotBlank() && snap.connected, pressedScale = 0.88f) {
                            val t = textDraft.trim()
                            if (t.isNotEmpty()) {
                                haptics.tick()
                                client.sendText(t)
                                textDraft = ""
                            }
                        },
                ) {
                    Text(
                        text = "↑",
                        color = if (textDraft.isNotBlank() && snap.connected) colors.onBrand else colors.mutedForeground,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.Bold,
                    )
                }
            }

            // Bottom call dock
            Row(
                horizontalArrangement = Arrangement.spacedBy(16.dp, Alignment.CenterHorizontally),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp, vertical = 14.dp),
            ) {
                // Mic mute
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(50.dp)
                        .clip(CircleShape)
                        .background(if (snap.micMuted) colors.statusWarning.copy(alpha = 0.18f) else colors.muted)
                        .bouncyClickable(enabled = snap.micActive, pressedScale = 0.90f) {
                            haptics.tick()
                            client.setMicMuted(!snap.micMuted)
                        },
                ) {
                    Icon(
                        painter = painterResource(if (snap.micMuted) R.drawable.ic_lucide_mic_off else R.drawable.ic_lucide_mic),
                        contentDescription = if (snap.micMuted) "取消静音" else "静音麦克风",
                        tint = if (snap.micMuted) colors.statusWarning else colors.foreground,
                        modifier = Modifier.size(22.dp),
                    )
                }

                // Primary action button (Interrupt / Speak / Commit)
                val primaryLabel = when {
                    snap.state == HubVoiceCallState.Speaking || snap.state == HubVoiceCallState.Thinking -> "打断"
                    snap.state == HubVoiceCallState.Listening -> "立刻发送"
                    snap.mode == HubVoiceCallMode.Manual -> "点击说话"
                    else -> "主动开口"
                }
                val primaryHighlighted = snap.state == HubVoiceCallState.Listening || snap.state == HubVoiceCallState.Speaking
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .height(50.dp)
                        .widthIn(min = 112.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(if (primaryHighlighted) colors.brand else colors.foreground)
                        .bouncyClickable(pressedScale = 0.93f) {
                            haptics.tick()
                            when (snap.state) {
                                HubVoiceCallState.Speaking, HubVoiceCallState.Thinking -> client.bargeIn()
                                HubVoiceCallState.Listening -> client.stopManualTalk(cancel = false)
                                else -> if (snap.micActive && !snap.micMuted) client.startManualTalk()
                            }
                        }
                        .padding(horizontal = 22.dp),
                ) {
                    Text(
                        text = primaryLabel,
                        color = if (primaryHighlighted) colors.onBrand else colors.background,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }

                // Speaker / TTS toggle
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(50.dp)
                        .clip(CircleShape)
                        .background(if (!snap.ttsEnabled) colors.statusWarning.copy(alpha = 0.18f) else colors.muted)
                        .bouncyClickable(pressedScale = 0.90f) {
                            haptics.tick()
                            client.setTtsEnabled(!snap.ttsEnabled)
                        },
                ) {
                    Icon(
                        painter = painterResource(if (snap.ttsEnabled) R.drawable.ic_lucide_volume_2 else R.drawable.ic_lucide_volume_x),
                        contentDescription = if (snap.ttsEnabled) "关闭播报" else "开启播报",
                        tint = if (!snap.ttsEnabled) colors.statusWarning else colors.foreground,
                        modifier = Modifier.size(22.dp),
                    )
                }

                // Hang up
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(50.dp)
                        .clip(CircleShape)
                        .background(Color(0xFFDC2626))
                        .bouncyClickable(pressedScale = 0.90f) {
                            haptics.tick()
                            onDismiss()
                        },
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_phone_off),
                        contentDescription = "结束通话",
                        tint = Color.White,
                        modifier = Modifier.size(22.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun StatusDotLabel(ok: Boolean, label: String) {
    val colors = LocalWorkbenchColors.current
    Row(verticalAlignment = Alignment.CenterVertically) {
        Box(
            modifier = Modifier
                .size(6.dp)
                .clip(CircleShape)
                .background(if (ok) Color(0xFF10B981) else Color(0xFFF59E0B)),
        )
        Spacer(modifier = Modifier.width(4.dp))
        Text(
            text = label,
            color = colors.mutedForeground,
            fontSize = 11.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun ModeChip(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Text(
        text = label,
        color = if (selected) colors.foreground else colors.mutedForeground,
        fontSize = 11.sp,
        fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
        modifier = Modifier
            .clip(RoundedCornerShape(8.dp))
            .background(if (selected) colors.background else Color.Transparent)
            .bouncyClickable(pressedScale = 0.94f, onClick = onClick)
            .padding(horizontal = 9.dp, vertical = 5.dp),
    )
}
