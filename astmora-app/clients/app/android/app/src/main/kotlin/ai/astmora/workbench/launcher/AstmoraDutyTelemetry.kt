package ai.astmora.workbench.launcher

import android.content.Context
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import ai.astmora.workbench.RemoteControlApi
import ai.astmora.workbench.ServerEndpointStore
import ai.astmora.workbench.WorkbenchApi
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.withContext
import java.text.SimpleDateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale

internal enum class RobotAlivePosture(
    val badgeLabel: String,
    val visorTag: String,
    val accentArgb: Int,
) {
    Executing("执行中", "EXEC", 0xFF818CF8.toInt()),
    Listening("聆听中", "LISTEN", 0xFF60A5FA.toInt()),
    Speaking("回应中", "SPEAK", 0xFF2DD4BF.toInt()),
    Thinking("思考中", "THINK", 0xFF818CF8.toInt()),
    ApprovalPending("待确认", "CONFIRM", 0xFFF59E0B.toInt()),
    NoticeAlert("有新动态", "NOTICE", 0xFF38BDF8.toInt()),
    Charging("充能值守", "CHARGE", 0xFF34D399.toInt()),
    LateNight("静夜守护", "NIGHT", 0xFF818CF8.toInt()),
    GuardingOnline("中枢在线", "ONLINE", 0xFF38BDF8.toInt()),
    StandbyLocal("本机待命", "READY", 0xFF7DD3FC.toInt()),
}

internal data class HubDutySnapshot(
    val serverConfigured: Boolean = false,
    val serverReachable: Boolean = false,
    val onlineMeshCount: Int = 0,
    val onlineDeviceNames: List<String> = emptyList(),
    val enabledPluginCount: Int = 0,
    val unreadNoticeCount: Int = 0,
    val latestNoticeTitle: String = "",
    val latestNoticeDetail: String = "",
    val pendingApprovalCount: Int = 0,
    val latestApprovalSummary: String = "",
    val phoneUnreadCount: Int = 0,
    val todayDialogueCount: Int = 0,
    val lastUpdatedMs: Long = 0L,
    val loading: Boolean = false,
)

internal data class RobotAliveStatus(
    val posture: RobotAlivePosture,
    val headline: String,
    val monologue: String,
    val attentionCount: Int,
)

internal object AstmoraDutyPrefs {
    private const val PREFS = "astmora_hub_duty_prefs"
    private const val KEY_DAY = "dialogue_day"
    private const val KEY_COUNT = "dialogue_count"
    private const val KEY_EXPANDED = "duty_card_expanded"

    private fun todayKey(nowMs: Long = System.currentTimeMillis()): String =
        SimpleDateFormat("yyyyMMdd", Locale.US).format(Date(nowMs))

    fun todayDialogueCount(context: Context, nowMs: Long = System.currentTimeMillis()): Int {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val day = todayKey(nowMs)
        return if (prefs.getString(KEY_DAY, "") == day) {
            prefs.getInt(KEY_COUNT, 0).coerceAtLeast(0)
        } else {
            0
        }
    }

    fun recordDialogueTurn(context: Context, nowMs: Long = System.currentTimeMillis()): Int {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val day = todayKey(nowMs)
        val next = if (prefs.getString(KEY_DAY, "") == day) {
            prefs.getInt(KEY_COUNT, 0).coerceAtLeast(0) + 1
        } else {
            1
        }
        prefs.edit()
            .putString(KEY_DAY, day)
            .putInt(KEY_COUNT, next)
            .apply()
        return next
    }

    fun isDutyCardExpanded(context: Context): Boolean =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(KEY_EXPANDED, false)

    fun setDutyCardExpanded(context: Context, expanded: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .putBoolean(KEY_EXPANDED, expanded)
            .apply()
    }
}

/**
 * Pure situational state machine combining live phone state + real Astmora Hub telemetry
 * into a calm, restrained flagship robot posture & duty monologue (zero placeholder numbers).
 */
internal fun resolveRobotAliveStatus(
    voicePhase: RobotVoicePhase,
    activeToolNote: String,
    phoneAgentState: PhoneAgentRunState,
    duty: HubDutySnapshot,
    batteryPercent: Int,
    isCharging: Boolean,
    hourOfDay: Int,
): RobotAliveStatus {
    val attentionCount = (duty.pendingApprovalCount + duty.unreadNoticeCount + duty.phoneUnreadCount)
        .coerceAtLeast(0)

    if (phoneAgentState.running) {
        val detail = phoneAgentState.statusText.ifBlank { phoneAgentState.goal }.ifBlank { "执行本机自动化任务" }
        return RobotAliveStatus(
            posture = RobotAlivePosture.Executing,
            headline = "正在执行 · ${phoneAgentState.progressPercent.coerceIn(0, 100)}%",
            monologue = detail,
            attentionCount = attentionCount,
        )
    }

    if (activeToolNote.isNotBlank()) {
        return RobotAliveStatus(
            posture = RobotAlivePosture.Executing,
            headline = "工具协同中",
            monologue = activeToolNote,
            attentionCount = attentionCount,
        )
    }

    when (voicePhase) {
        RobotVoicePhase.Listening -> return RobotAliveStatus(
            posture = RobotAlivePosture.Listening,
            headline = "正在聆听你的指令",
            monologue = "语音通道已就绪，请直接说出想处理的事情。",
            attentionCount = attentionCount,
        )
        RobotVoicePhase.Speaking -> return RobotAliveStatus(
            posture = RobotAlivePosture.Speaking,
            headline = "正在语音回应",
            monologue = "可轻点机身或下方按钮随时打断。",
            attentionCount = attentionCount,
        )
        RobotVoicePhase.Thinking -> return RobotAliveStatus(
            posture = RobotAlivePosture.Thinking,
            headline = "智能中枢推理中",
            monologue = "正在组织回复与调用必要上下文…",
            attentionCount = attentionCount,
        )
        RobotVoicePhase.Idle -> Unit
    }

    if (duty.pendingApprovalCount > 0) {
        val summary = duty.latestApprovalSummary.ifBlank {
            "有 ${duty.pendingApprovalCount} 项智能体高风险操作等待确认"
        }
        return RobotAliveStatus(
            posture = RobotAlivePosture.ApprovalPending,
            headline = "${duty.pendingApprovalCount} 项操作待你确认",
            monologue = summary,
            attentionCount = attentionCount,
        )
    }

    if (isCharging) {
        val onlinePart = if (duty.onlineMeshCount > 0) " · ${duty.onlineMeshCount} 台设备在线" else ""
        val pctPart = if (batteryPercent >= 0) "$batteryPercent%" else "补电中"
        val monologue = when {
            duty.unreadNoticeCount > 0 && duty.latestNoticeTitle.isNotBlank() ->
                "充能值守中 · 最新动态：${duty.latestNoticeTitle}"
            duty.phoneUnreadCount > 0 ->
                "正在补充电量，手机有 ${duty.phoneUnreadCount} 条未读通知，点顶栏可进入桌搭看板。"
            else ->
                "电量稳步回升中，后台智能中枢保持低功耗静默值守。"
        }
        return RobotAliveStatus(
            posture = RobotAlivePosture.Charging,
            headline = "充电中 $pctPart$onlinePart",
            monologue = monologue,
            attentionCount = attentionCount,
        )
    }

    if (duty.unreadNoticeCount > 0) {
        val headline = duty.latestNoticeTitle.ifBlank { "收到 ${duty.unreadNoticeCount} 条中枢动态" }
        val detail = duty.latestNoticeDetail.ifBlank { "来自 Astmora 后台值守提醒，可打开工作台查看详情。" }
        return RobotAliveStatus(
            posture = RobotAlivePosture.NoticeAlert,
            headline = headline,
            monologue = detail,
            attentionCount = attentionCount,
        )
    }

    val isLateNight = hourOfDay >= 23 || hourOfDay <= 5
    if (isLateNight) {
        return RobotAliveStatus(
            posture = RobotAlivePosture.LateNight,
            headline = if (duty.phoneUnreadCount > 0) {
                "静夜守护 · ${duty.phoneUnreadCount} 条未读"
            } else {
                "静夜低噪守护中"
            },
            monologue = "夜深了，面罩已切换柔光低噪姿态，随时轻声响应。",
            attentionCount = attentionCount,
        )
    }

    if (duty.serverReachable) {
        val parts = buildList {
            if (duty.onlineMeshCount > 0) add("${duty.onlineMeshCount} 台设备在线")
            if (duty.enabledPluginCount > 0) add("${duty.enabledPluginCount} 项插件就绪")
            if (duty.phoneUnreadCount > 0) add("${duty.phoneUnreadCount} 条手机未读")
        }
        val headline = if (parts.isNotEmpty()) parts.joinToString(" · ") else "Astmora 主机已联通 · 实时值守"
        val monologue = when {
            duty.onlineDeviceNames.isNotEmpty() ->
                "已连接 ${duty.onlineDeviceNames.take(2).joinToString("、")}，可随时跨端调度或语音执行。"
            duty.phoneUnreadCount > 0 ->
                "当前有 ${duty.phoneUnreadCount} 条未读应用通知，智能中枢随时待命。"
            else ->
                "所有通道运行平稳，今日已完成 ${duty.todayDialogueCount} 轮交互。"
        }
        return RobotAliveStatus(
            posture = RobotAlivePosture.GuardingOnline,
            headline = headline,
            monologue = monologue,
            attentionCount = attentionCount,
        )
    }

    val localHeadline = buildList {
        if (duty.phoneUnreadCount > 0) add("${duty.phoneUnreadCount} 条手机未读")
        if (batteryPercent >= 0) add("电量 $batteryPercent%")
        if (isEmpty()) add("本机快路径就绪")
    }.joinToString(" · ")

    return RobotAliveStatus(
        posture = RobotAlivePosture.StandbyLocal,
        headline = localHeadline,
        monologue = if (duty.serverConfigured) {
            "Astmora 主机暂未联通，已自动保持本机控制与离线语音快路径。"
        } else {
            "本机语音控制已就绪，连接 Astmora 主机后可解锁跨端值守与多智能体协同。"
        },
        attentionCount = attentionCount,
    )
}

internal suspend fun fetchHubDutySnapshot(
    context: Context,
    phoneUnreadCount: Int,
    liveTurnCount: Int,
    refreshDevices: Boolean = false,
): HubDutySnapshot = withContext(Dispatchers.IO) {
    ServerEndpointStore.init(context)
    val base = ServerEndpointStore.activeBaseUrl(context).trim()
    val persistedTurns = AstmoraDutyPrefs.todayDialogueCount(context)
    val dialogueCount = maxOf(persistedTurns, liveTurnCount)

    if (base.isEmpty()) {
        return@withContext HubDutySnapshot(
            serverConfigured = false,
            serverReachable = false,
            phoneUnreadCount = phoneUnreadCount,
            todayDialogueCount = dialogueCount,
            lastUpdatedMs = System.currentTimeMillis(),
            loading = false,
        )
    }

    coroutineScope {
        val noticesDef = async { runCatching { WorkbenchApi.listServiceNotices(limit = 12) }.getOrNull() }
        val approvalsDef = async { runCatching { WorkbenchApi.listPendingApprovals() }.getOrNull() }
        val pluginsDef = async { runCatching { WorkbenchApi.listPlugins() }.getOrNull() }
        val devicesDef = async {
            runCatching { RemoteControlApi.fetchControlDevices(context, refresh = refreshDevices) }.getOrNull()
        }

        val noticesRes = noticesDef.await()
        val approvalsRes = approvalsDef.await()
        val pluginsRes = pluginsDef.await()
        val devicesRes = devicesDef.await()

        val reachable = listOf(noticesRes, approvalsRes, pluginsRes, devicesRes)
            .any { it?.isSuccess == true }

        val notices = noticesRes?.getOrNull()
        val unreadNotices = notices?.items?.filter { !it.read }.orEmpty()
        val latestNotice = unreadNotices.firstOrNull() ?: notices?.items?.firstOrNull()

        val approvals = approvalsRes?.getOrNull().orEmpty()
        val latestApproval = approvals.firstOrNull()

        val plugins = pluginsRes?.getOrNull()?.plugins.orEmpty()
        val enabledPlugins = plugins.count { it.enabled }

        val onlineDevices = devicesRes?.getOrNull().orEmpty().filter { it.online }

        HubDutySnapshot(
            serverConfigured = true,
            serverReachable = reachable,
            onlineMeshCount = onlineDevices.size,
            onlineDeviceNames = onlineDevices.map { it.name }.filter { it.isNotBlank() }.take(4),
            enabledPluginCount = enabledPlugins,
            unreadNoticeCount = notices?.unreadCount ?: unreadNotices.size,
            latestNoticeTitle = latestNotice?.title?.trim().orEmpty(),
            latestNoticeDetail = latestNotice?.detail?.trim().orEmpty(),
            pendingApprovalCount = approvals.size,
            latestApprovalSummary = latestApproval?.summary?.ifBlank { latestApproval.title }?.trim().orEmpty(),
            phoneUnreadCount = phoneUnreadCount,
            todayDialogueCount = dialogueCount,
            lastUpdatedMs = System.currentTimeMillis(),
            loading = false,
        )
    }
}

/**
 * Battery-conscious real duty telemetry hook: only refreshes while Page 0 or StandBy is visible.
 */
@Composable
internal fun rememberHubDutyState(
    context: Context,
    active: Boolean,
    phoneUnreadCount: Int,
    liveTurnCount: Int,
): Pair<HubDutySnapshot, () -> Unit> {
    var snapshot by remember {
        mutableStateOf(
            HubDutySnapshot(
                phoneUnreadCount = phoneUnreadCount,
                todayDialogueCount = maxOf(AstmoraDutyPrefs.todayDialogueCount(context), liveTurnCount),
            ),
        )
    }
    var refreshNonce by remember { mutableIntStateOf(0) }

    // Keep immediate phone-side counters fresh without waiting for network poll
    LaunchedEffect(phoneUnreadCount, liveTurnCount) {
        val count = maxOf(AstmoraDutyPrefs.todayDialogueCount(context), liveTurnCount)
        snapshot = snapshot.copy(
            phoneUnreadCount = phoneUnreadCount,
            todayDialogueCount = count,
        )
    }

    LaunchedEffect(active, refreshNonce) {
        if (!active) return@LaunchedEffect
        val manual = refreshNonce > 0
        snapshot = snapshot.copy(loading = true)
        snapshot = fetchHubDutySnapshot(
            context = context,
            phoneUnreadCount = phoneUnreadCount,
            liveTurnCount = liveTurnCount,
            refreshDevices = manual,
        )
        while (isActive) {
            delay(22_000L)
            snapshot = fetchHubDutySnapshot(
                context = context,
                phoneUnreadCount = phoneUnreadCount,
                liveTurnCount = liveTurnCount,
                refreshDevices = false,
            )
        }
    }

    return snapshot to { refreshNonce++ }
}

internal fun currentHourOfDay(nowMs: Long = System.currentTimeMillis()): Int {
    val cal = Calendar.getInstance()
    cal.timeInMillis = nowMs
    return cal.get(Calendar.HOUR_OF_DAY)
}
