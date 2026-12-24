package ai.astmora.workbench.launcher

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class AstmoraDutyTelemetryTest {
    @Test
    fun executingPhoneAgentTakesHighestPriority() {
        val status = resolveRobotAliveStatus(
            voicePhase = RobotVoicePhase.Idle,
            activeToolNote = "",
            phoneAgentState = PhoneAgentRunState(
                running = true,
                goal = "打开微信发消息",
                progressPercent = 65,
                statusText = "正在点击发送按钮",
            ),
            duty = HubDutySnapshot(pendingApprovalCount = 2, unreadNoticeCount = 3),
            batteryPercent = 80,
            isCharging = true,
            hourOfDay = 23,
        )
        assertEquals(RobotAlivePosture.Executing, status.posture)
        assertTrue(status.headline.contains("65%"))
        assertEquals("正在点击发送按钮", status.monologue)
        assertEquals(5, status.attentionCount)
    }

    @Test
    fun pendingApprovalBeatsNoticeAndCharging() {
        val status = resolveRobotAliveStatus(
            voicePhase = RobotVoicePhase.Idle,
            activeToolNote = "",
            phoneAgentState = PhoneAgentRunState(),
            duty = HubDutySnapshot(
                serverConfigured = true,
                serverReachable = true,
                pendingApprovalCount = 1,
                latestApprovalSummary = "请求执行远程重启命令",
                unreadNoticeCount = 4,
                phoneUnreadCount = 2,
            ),
            batteryPercent = 90,
            isCharging = true,
            hourOfDay = 14,
        )
        assertEquals(RobotAlivePosture.ApprovalPending, status.posture)
        assertEquals("请求执行远程重启命令", status.monologue)
        assertEquals(7, status.attentionCount)
    }

    @Test
    fun unreadNoticeShowsRealNoticeTitleAndDetail() {
        val status = resolveRobotAliveStatus(
            voicePhase = RobotVoicePhase.Idle,
            activeToolNote = "",
            phoneAgentState = PhoneAgentRunState(),
            duty = HubDutySnapshot(
                serverConfigured = true,
                serverReachable = true,
                unreadNoticeCount = 2,
                latestNoticeTitle = "定时巡检已完成",
                latestNoticeDetail = "3 台 Mesh 节点健康状态正常",
            ),
            batteryPercent = 72,
            isCharging = false,
            hourOfDay = 10,
        )
        assertEquals(RobotAlivePosture.NoticeAlert, status.posture)
        assertEquals("定时巡检已完成", status.headline)
        assertEquals("3 台 Mesh 节点健康状态正常", status.monologue)
    }

    @Test
    fun chargingAndLateNightPosturesSwitchCleanly() {
        val charging = resolveRobotAliveStatus(
            voicePhase = RobotVoicePhase.Idle,
            activeToolNote = "",
            phoneAgentState = PhoneAgentRunState(),
            duty = HubDutySnapshot(
                serverReachable = true,
                onlineMeshCount = 2,
                unreadNoticeCount = 3,
                latestNoticeTitle = "定时巡检完成",
            ),
            batteryPercent = 64,
            isCharging = true,
            hourOfDay = 23,
        )
        assertEquals(RobotAlivePosture.Charging, charging.posture)
        assertTrue(charging.headline.contains("64%"))
        assertTrue(charging.headline.contains("2 台设备在线"))
        assertTrue(charging.monologue.contains("定时巡检完成"))

        val lateNight = resolveRobotAliveStatus(
            voicePhase = RobotVoicePhase.Idle,
            activeToolNote = "",
            phoneAgentState = PhoneAgentRunState(),
            duty = HubDutySnapshot(phoneUnreadCount = 3),
            batteryPercent = 50,
            isCharging = false,
            hourOfDay = 1,
        )
        assertEquals(RobotAlivePosture.LateNight, lateNight.posture)
        assertTrue(lateNight.headline.contains("3 条未读"))
    }

    @Test
    fun guardingOnlineAndOfflineStandbyReflectRealCounts() {
        val online = resolveRobotAliveStatus(
            voicePhase = RobotVoicePhase.Idle,
            activeToolNote = "",
            phoneAgentState = PhoneAgentRunState(),
            duty = HubDutySnapshot(
                serverConfigured = true,
                serverReachable = true,
                onlineMeshCount = 2,
                onlineDeviceNames = listOf("MacBook Pro", "Linux Host"),
                enabledPluginCount = 5,
                todayDialogueCount = 12,
            ),
            batteryPercent = 88,
            isCharging = false,
            hourOfDay = 16,
        )
        assertEquals(RobotAlivePosture.GuardingOnline, online.posture)
        assertTrue(online.headline.contains("2 台设备在线"))
        assertTrue(online.headline.contains("5 项插件就绪"))
        assertTrue(online.monologue.contains("MacBook Pro"))

        val offline = resolveRobotAliveStatus(
            voicePhase = RobotVoicePhase.Idle,
            activeToolNote = "",
            phoneAgentState = PhoneAgentRunState(),
            duty = HubDutySnapshot(serverConfigured = false, serverReachable = false),
            batteryPercent = 41,
            isCharging = false,
            hourOfDay = 15,
        )
        assertEquals(RobotAlivePosture.StandbyLocal, offline.posture)
        assertTrue(offline.headline.contains("41%"))
    }
}
