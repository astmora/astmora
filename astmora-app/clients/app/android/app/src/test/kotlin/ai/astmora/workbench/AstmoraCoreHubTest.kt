package ai.astmora.workbench

import ai.astmora.workbench.launcher.AstmoraLauncherPreferences
import ai.astmora.workbench.launcher.AstmoraRobotVoiceEngine
import ai.astmora.workbench.launcher.LauncherFolderEntry
import ai.astmora.workbench.launcher.LauncherSkill
import ai.astmora.workbench.launcher.LauncherSkillsStore
import ai.astmora.workbench.launcher.OnDevicePhoneAgent
import ai.astmora.workbench.launcher.PhoneAgentRunState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class AstmoraCoreHubTest {
    @Test
    fun resolvesCoreMoodAcrossVoiceAgentAndConfirmStates() {
        assertEquals(AstmoraCoreMood.Standby, resolveAstmoraCoreMood(MeshLiveUiState()))
        assertEquals(
            AstmoraCoreMood.Drive,
            resolveAstmoraCoreMood(MeshLiveUiState(mode = MeshLiveMode.Drive)),
        )
        assertEquals(
            AstmoraCoreMood.Thinking,
            resolveAstmoraCoreMood(
                MeshLiveUiState(),
                PhoneAgentRunState(running = true, stepIndex = 2, progressPercent = 42),
            ),
        )
        assertEquals(
            AstmoraCoreMood.Confirm,
            resolveAstmoraCoreMood(
                MeshLiveUiState(),
                PhoneAgentRunState(running = true, pendingConfirmSummary = "确认支付 28 元"),
            ),
        )
        assertEquals(
            AstmoraCoreMood.Stopped,
            resolveAstmoraCoreMood(MeshLiveUiState(humanTakeover = true)),
        )
        assertEquals("智能中枢", OverlayPreferences.actionLabel(OverlayPreferences.ACTION_HUB))
    }

    @Test
    fun filtersAndSerializesHubSkillsAndQuickActions() {
        val sample = listOf(
            LauncherSkill(
                id = "custom_1",
                title = "早间日报",
                subtitle = "打开飞书汇报",
                command = "打开飞书发送今日日报",
                category = "自定义",
            ),
            LauncherSkill(
                id = "custom_2",
                title = "极速扫码",
                subtitle = "微信扫一扫",
                command = "打开微信扫一扫",
                category = "高频",
            ),
        )
        val encoded = LauncherSkillsStore.serializeSkillsJson(sample)
        val decoded = LauncherSkillsStore.parseSkillsJson(encoded)
        assertEquals(sample, decoded)

        assertEquals(listOf("custom_1"), LauncherSkillsStore.filterSkills(sample, "zjrb").map { it.id })
        assertEquals(listOf("custom_2"), LauncherSkillsStore.filterSkills(sample, "扫码").map { it.id })
        assertTrue(LauncherSkillsStore.filterQuickActions("手电筒").any { it.id == "act_torch_on" })
        assertTrue(LauncherSkillsStore.filterQuickActions("wr").any { it.id == "act_dnd_on" })
    }

    @Test
    fun computesStructuredAgentProgressAndPhases() {
        val p0 = OnDevicePhoneAgent.computeProgressPercent(0, 12, "秒开高德地图…")
        val p1 = OnDevicePhoneAgent.computeProgressPercent(1, 12, "极速识屏…")
        val p4 = OnDevicePhoneAgent.computeProgressPercent(4, 12, "思考第 4 步…")
        assertTrue(p0 in 18..30)
        assertTrue(p1 > p0)
        assertTrue(p4 > p1 && p4 <= 94)

        assertEquals(0, OnDevicePhoneAgent.computePhaseIndex(0, "正在规划…"))
        assertEquals(1, OnDevicePhoneAgent.computePhaseIndex(0, "秒开微信…"))
        assertEquals(2, OnDevicePhoneAgent.computePhaseIndex(2, "思考第 2 步…"))
        assertEquals(3, OnDevicePhoneAgent.computePhaseIndex(3, "校验结果"))
    }

    @Test
    fun managesHomeFoldersSerializationAdditionDedupeAndAutoDissolve() {
        val initial = listOf(
            LauncherFolderEntry("f1", "社交", listOf("com.tencent.mm", "com.tencent.mobileqq")),
            LauncherFolderEntry("f2", "工具", listOf("com.android.settings")),
        )
        val encoded = AstmoraLauncherPreferences.serializeFoldersJson(initial)
        val decoded = AstmoraLauncherPreferences.parseFoldersJson(encoded)
        assertEquals(initial, decoded)

        // Moving com.android.settings from f2 into f1 should remove it from f2 and dissolve empty f2
        val moved = AstmoraLauncherPreferences.addPackageToFolderList(initial, "f1", "com.android.settings")
        assertEquals(1, moved.size)
        assertEquals(
            listOf("com.tencent.mm", "com.tencent.mobileqq", "com.android.settings"),
            moved.first().packages,
        )

        // Removing the last remaining app dissolves the folder cleanly
        val afterRemove = AstmoraLauncherPreferences.removePackageFromFolderList(
            listOf(LauncherFolderEntry("f3", "单应用", listOf("com.a"))),
            "f3",
            "com.a",
        )
        assertTrue(afterRemove.isEmpty())
    }

    @Test
    fun routesLivingRobotOfflineChatSentencesAndPcmRms() {
        assertTrue(AstmoraRobotVoiceEngine.isPhoneControlGoal("打开高德地图搜索附近咖啡"))
        assertTrue(AstmoraRobotVoiceEngine.isPhoneControlGoal("帮我打开微信发消息"))
        assertEquals(false, AstmoraRobotVoiceEngine.isPhoneControlGoal("你好"))
        assertEquals(false, AstmoraRobotVoiceEngine.isPhoneControlGoal("量子纠缠是什么原理"))

        val batReply = AstmoraRobotVoiceEngine.resolveOfflineChatReply("还有多少电", 0L, 86, true)
        assertTrue(batReply != null && batReply.contains("86%") && batReply.contains("充电"))
        assertTrue(AstmoraRobotVoiceEngine.resolveOfflineChatReply("你好", 0L, 50, false) != null)
        assertEquals(null, AstmoraRobotVoiceEngine.resolveOfflineChatReply("明天股票会涨吗", 0L, 50, false))

        val buf = StringBuilder("第一句话已经说完了。第二句还没")
        val sentences = AstmoraRobotVoiceEngine.extractCompleteSentences(buf)
        assertEquals(listOf("第一句话已经说完了。"), sentences)
        assertEquals("第二句还没", buf.toString())

        val quietPcm = ByteArray(64)
        assertEquals(0.08f, AstmoraRobotVoiceEngine.computePcm16Rms(quietPcm, quietPcm.size), 0.01f)
        val loudPcm = ByteArray(64) { i -> if (i % 2 == 1) 0x40 else 0x00 }
        assertTrue(AstmoraRobotVoiceEngine.computePcm16Rms(loudPcm, loudPcm.size) > 0.5f)
    }
}
