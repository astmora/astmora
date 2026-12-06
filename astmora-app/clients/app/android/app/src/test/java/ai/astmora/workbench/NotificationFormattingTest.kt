package ai.astmora.workbench

import androidx.compose.ui.graphics.luminance
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NotificationFormattingTest {

    @Test
    fun displayAgentTitleStripsLegacyReplyAndProactiveClutter() {
        assertEquals("私人助理", AstmoraBridgeService.displayAgentTitle("personal-assistant", ""))
        assertEquals("私人助理", AstmoraBridgeService.displayAgentTitle("personal-assistant", "私人助理主动关心"))
        assertEquals("私人助理", AstmoraBridgeService.displayAgentTitle("personal-assistant", "回复 私人助理主动关心"))
        assertEquals("私人助理", AstmoraBridgeService.displayAgentTitle("personal-assistant", "Astmora 回复"))
        assertEquals("私人助理", AstmoraBridgeService.displayAgentTitle("personal-assistant", "Astmora 消息"))
        assertEquals("手机管理员", AstmoraBridgeService.displayAgentTitle("phone-operator", "Astmora"))
        assertEquals("智能中枢", AstmoraBridgeService.displayAgentTitle("intelligence-hub", ""))
        assertEquals("私人管家", AstmoraBridgeService.displayAgentTitle("personal-assistant", "回复 私人管家"))
    }

    @Test
    fun sanitizeNotificationTextStripsMarkdownAndRecordIds() {
        val raw = """
            ### 收尾确认
            **① 收尾文件已落地并核对** — `global/domain/meituan-takeout-closeout-2026-11-22.md` (record_id `d4f878e2...`)
            - 已核对 [详情链接](https://example.com)
            
            
            
            ~~旧备注~~
        """.trimIndent()

        val clean = AstmoraBridgeService.sanitizeNotificationText(raw)
        assertFalse("should strip bold markers: $clean", clean.contains("**"))
        assertFalse("should strip backticks: $clean", clean.contains("`"))
        assertFalse("should strip record_id parenthetical: $clean", clean.contains("record_id"))
        assertFalse("should strip heading hashes: $clean", clean.contains("###"))
        assertFalse("should strip raw URL: $clean", clean.contains("https://example.com"))
        assertTrue("should keep readable label: $clean", clean.contains("已核对 详情链接"))
        assertTrue("should keep bullet nicely formatted: $clean", clean.contains("· 已核对"))
        assertTrue("should keep core Chinese prose: $clean", clean.contains("① 收尾文件已落地并核对"))
    }

    @Test
    fun onlyProactiveAssistantEntriesTriggerCatchUpNotifications() {
        assertTrue(AstmoraBridgeService.isProactiveAssistantEntry("assistant", "proactive:care"))
        assertTrue(AstmoraBridgeService.isProactiveAssistantEntry("assistant", "proactive:work"))
        assertFalse(AstmoraBridgeService.isProactiveAssistantEntry("assistant", ""))
        assertFalse(AstmoraBridgeService.isProactiveAssistantEntry("assistant", "error"))
        assertFalse(AstmoraBridgeService.isProactiveAssistantEntry("user", "proactive:care"))
    }

    @Test
    fun deduplicatesIdenticalNotificationWithinWindow() {
        AstmoraBridgeService.clearRecentNotificationDedupForTest()
        assertFalse(AstmoraBridgeService.shouldSuppressDuplicateNotification("personal-assistant", "晚安，早点休息。", 1_000L))
        assertTrue(AstmoraBridgeService.shouldSuppressDuplicateNotification("personal-assistant", "晚安，早点休息。", 5_000L))
        assertFalse(AstmoraBridgeService.shouldSuppressDuplicateNotification("personal-assistant", "晚安，早点休息。", 100_000L))
    }

    @Test
    fun backgroundReplyNotifiesForHumanTurnsButSkipsInternalInboxCoordination() {
        assertTrue(AstmoraBridgeService.isUserChatSession("main"))
        assertTrue(AstmoraBridgeService.isUserChatSession("chat:overlay-1"))
        assertTrue(AstmoraBridgeService.isUserChatSession("fork:task-1"))
        assertTrue(AstmoraBridgeService.isUserChatSession("user:personal-assistant"))
        assertTrue(AstmoraBridgeService.isUserChatSession("user:programmer"))
        assertFalse(AstmoraBridgeService.isUserChatSession("auto:coordinator"))
        assertFalse(AstmoraBridgeService.isUserChatSession("research:abc"))

        // Direct human chat reply -> notify when app is in background
        assertTrue(AstmoraBridgeService.shouldNotifyBackgroundReplyTurn("", "", "明天几点开会？"))
        // Queued human chat message drained after busy turn -> notify
        assertTrue(
            AstmoraBridgeService.shouldNotifyBackgroundReplyTurn(
                "",
                "inbox",
                "收件箱 1 封。按队列顺序处理。\n1. 来自 user 帮我看看天气"
            )
        )
        // Proactive outreach -> notify
        assertTrue(AstmoraBridgeService.shouldNotifyBackgroundReplyTurn("proactive:work", "inbox", "来自 auto:coordinator"))
        // Busy-queue instant ack -> skip (wait for real answer)
        assertFalse(AstmoraBridgeService.shouldNotifyBackgroundReplyTurn("inbox", "", "帮我看看天气"))
        // Agent-to-agent internal inbox coordination (e.g. auto:coordinator -> phone-operator) -> skip
        assertFalse(
            AstmoraBridgeService.shouldNotifyBackgroundReplyTurn(
                "",
                "inbox",
                "收件箱 1 封。按队列顺序处理。\n1. 来自 auto:coordinator 帮我在美团看看外卖"
            )
        )
        assertFalse(AstmoraBridgeService.shouldNotifyBackgroundReplyTurn("", "coordinator", "定时巡检"))
    }

    @Test
    fun accessibilityServiceListHelpersPreserveOtherServicesAndBounceSelf() {
        val target = "ai.astmora/ai.astmora.workbench.AstmoraAccessibilityService"
        val compact = "ai.astmora/.AstmoraAccessibilityService"
        val legacyAlias = "ai.astmora/com.google.android.accessibility.selecttospeak.SelectToSpeakService"
        val other = "com.example.other/.OtherService"

        assertEquals(
            other,
            AstmoraAccessibilityService.removeSelfServices("$target:$other:$legacyAlias", target, compact, legacyAlias),
        )
        assertEquals(
            "",
            AstmoraAccessibilityService.removeSelfServices(target, target, compact, legacyAlias),
        )
        assertEquals(
            "$other:$target",
            AstmoraAccessibilityService.preferSelfService("$legacyAlias:$other", target, compact, legacyAlias),
        )
        assertEquals(
            target,
            AstmoraAccessibilityService.preferSelfService("", target, compact, legacyAlias),
        )
    }

    @Test
    fun allWorkbenchThemesMaintainReadableOnBrandContrast() {
        for (mode in WorkbenchThemeMode.entries) {
            for (systemDark in listOf(false, true)) {
                val c = workbenchColorsFor(mode, systemDark)
                val brandLum = c.brand.luminance()
                val onBrandLum = c.onBrand.luminance()
                val contrast = (maxOf(brandLum, onBrandLum) + 0.05f) / (minOf(brandLum, onBrandLum) + 0.05f)
                assertTrue(
                    "Theme $mode (systemDark=$systemDark) brand/onBrand contrast too low: $contrast",
                    contrast >= 3.0f,
                )
            }
        }
    }
}
