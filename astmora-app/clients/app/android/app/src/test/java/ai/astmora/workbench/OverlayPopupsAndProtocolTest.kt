package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class OverlayPopupsAndProtocolTest {
    @Test
    fun buildUploadCandidateUrlsPrependsGatewayPort3000BeforeDirectPort8000() {
        val candidates = OverlayAgentClient.buildUploadCandidateUrls(
            listOf("http://10.0.0.110:8000/", "https://astmora.example.com")
        )
        assertEquals(
            listOf(
                "http://10.0.0.110:3000",
                "http://10.0.0.110:8000",
                "https://astmora.example.com",
            ),
            candidates,
        )
    }

    @Test
    fun findOpenOverlayWindowIdSkipsClosedWindowsAndPicksActiveOverlayBranch() {
        val json = """
            {
              "id": "personal-assistant",
              "windows": [
                {"id": "user:personal-assistant", "title": "主会话", "closed_at": null},
                {"id": "user:old-closed", "title": "悬浮副驾驶", "closed_at": "2026-11-24T00:00:00Z"},
                {"id": "user:live-overlay-1", "title": "悬浮副驾驶", "closed_at": null}
              ]
            }
        """.trimIndent()
        assertEquals("user:live-overlay-1", OverlayAgentClient.findOpenOverlayWindowId(json))

        val nativeSessionResp = """
            {
              "ok": true,
              "session": {"id": "chat:overlay-99", "title": "悬浮副驾驶", "status": "idle"},
              "sessions": [
                {"id": "main", "title": "主会话", "status": "idle"},
                {"id": "chat:overlay-99", "title": "悬浮副驾驶", "status": "idle"}
              ]
            }
        """.trimIndent()
        assertEquals("chat:overlay-99", OverlayAgentClient.findOpenOverlayWindowId(nativeSessionResp))
    }

    @Test
    fun parseReplySuggestionsStripsBulletsNumbersAndQuotes() {
        val raw = """
            1. 「好的，我马上看下」
            - "收到，稍后回复你"
            3、没问题，辛苦了！
        """.trimIndent()
        assertEquals(
            listOf("好的，我马上看下", "收到，稍后回复你", "没问题，辛苦了！"),
            OverlayAgentClient.parseReplySuggestions(raw),
        )
    }

    @Test
    fun parseNumberedBlocksExtractsStreamingArTranslationSegments() {
        val raw = """
            [1] 设置与隐私
            [2] 开启无障碍悬浮服务
            支持在任意应用中极速取词
            【3】立即体验
        """.trimIndent()
        val parsed = OverlayMarkdownRenderer.parseNumberedBlocks(raw, 4)
        assertEquals(3, parsed.size)
        assertEquals("设置与隐私", parsed[1])
        assertEquals("开启无障碍悬浮服务\n支持在任意应用中极速取词", parsed[2])
        assertEquals("立即体验", parsed[3])
    }

    @Test
    fun stripMarkdownRemovesFormattingNoiseCleanlyForClipboardCopy() {
        val raw = """
            ### 核心结论
            - 使用 **ML Kit** 端侧识字，延迟 `< 180ms`
            > 详情见 [Astmora 文档](https://example.com)
            ```bash
            adb devices
            ```
        """.trimIndent()
        val plain = OverlayMarkdownRenderer.stripMarkdown(raw)
        assertFalse(plain.contains("**"))
        assertFalse(plain.contains("```"))
        assertFalse(plain.contains("###"))
        assertTrue(plain.contains("核心结论"))
        assertTrue(plain.contains("• 使用 ML Kit 端侧识字，延迟 < 180ms"))
        assertTrue(plain.contains("▎ 详情见 Astmora 文档"))
        assertTrue(plain.contains("adb devices"))
    }

    @Test
    fun wordBurstTokenizeJoinAndRangeFillBehaveNaturallyAcrossMixedLanguages() {
        val tokens = OverlaySelectionSheet.tokenizeWords("Open Astmora 2.0 极速翻译")
        assertTrue(tokens.size >= 4)
        val picked = BooleanArray(tokens.size)
        picked[0] = true
        picked[tokens.size - 1] = true
        assertTrue(OverlaySelectionSheet.fillContiguousRange(picked))
        assertTrue(picked.all { it })

        val joinedEn = OverlaySelectionSheet.joinSelectedWords(
            listOf("Hello", "world", "翻译", "结果"),
            booleanArrayOf(true, true, true, true),
        )
        assertEquals("Hello world翻译结果", joinedEn)
    }

    @Test
    fun floatingBallNeverTakesOverSystemNotificationBarAlerts() {
        assertFalse(AstmoraNotificationListenerService.isSystemCapsuleEnabled(null))
    }
}
