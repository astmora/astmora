package ai.astmora.workbench

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class WorkbenchMarkdownAndCacheTest {
    @Test
    fun parseMarkdownBlocksRecognizesAllStructuredElements() {
        val sample = """
            ## 发布检查清单

            - [x] 通过单元测试
            - [ ] 检查灰度版本

            > 注意：只读取最新提交。

            | 模块 | 状态 |
            | --- | --- |
            | Server | Ready |

            ```kotlin
            fun greet(name: String) = "hi"
            ```

            ---

            ![架构图](https://example.com/arch.png)
        """.trimIndent()

        val blocks = parseMarkdownBlocks(sample)
        assertEquals(7, blocks.size)

        assertEquals(RichBlockKind.Text, blocks[0].kind)
        assertEquals(2, blocks[0].headingLevel)
        assertEquals("发布检查清单", blocks[0].text)

        assertEquals(RichBlockKind.List, blocks[1].kind)
        assertTrue(blocks[1].text.contains("[x] 通过单元测试"))

        assertEquals(RichBlockKind.Quote, blocks[2].kind)
        assertEquals("注意：只读取最新提交。", blocks[2].text)

        assertEquals(RichBlockKind.Table, blocks[3].kind)
        assertTrue(blocks[3].text.contains("Server"))

        assertEquals(RichBlockKind.Code, blocks[4].kind)
        assertEquals("kotlin", blocks[4].language)
        assertTrue(blocks[4].text.contains("fun greet"))

        assertEquals(RichBlockKind.Rule, blocks[5].kind)

        assertEquals(RichBlockKind.Image, blocks[6].kind)
        assertEquals("架构图", blocks[6].alt)
        assertEquals("https://example.com/arch.png", blocks[6].text)
    }

    @Test
    fun highlightCodeSyntaxStylesKeywordsTypesFunctionsStringsNumbersDiffAndYaml() {
        val kotlinSample = """
            // compute answer
            fun answer(limit: Int = 42): String {
                val label = "done"
                return label
            }
        """.trimIndent()
        val highlighted = highlightCodeSyntax(kotlinSample, language = "kotlin", dark = true)
        assertEquals(kotlinSample, highlighted.text)
        assertTrue(highlighted.spanStyles.any { it.item.fontWeight == FontWeight.Medium })
        assertTrue(highlighted.spanStyles.any { it.item.color == Color(0xFFA5D6FF) })
        assertTrue(highlighted.spanStyles.any { it.item.color == Color(0xFF79C0FF) })
        // Types (Int, String) and function declaration/call (answer)
        assertTrue(highlighted.spanStyles.any { it.item.color == Color(0xFFFFA657) })
        assertTrue(highlighted.spanStyles.any { it.item.color == Color(0xFFD2A8FF) })

        val jsonSample = """{"version": "1.0.20261122.10", "ok": true}"""
        val highlightedJson = highlightCodeSyntax(jsonSample, language = "json", dark = true)
        assertEquals(jsonSample, highlightedJson.text)
        assertTrue(highlightedJson.spanStyles.any { it.item.color == Color(0xFF7EE787) })

        val diffSample = "@@ -1,2 +1,2 @@\n-oldLine\n+newLine"
        val highlightedDiff = highlightCodeSyntax(diffSample, language = "diff", dark = true)
        assertEquals(diffSample, highlightedDiff.text)
        assertTrue(highlightedDiff.spanStyles.any { it.item.color == Color(0xFF7EE787) })
        assertTrue(highlightedDiff.spanStyles.any { it.item.color == Color(0xFFFF7B72) })
    }

    @Test
    fun inlineRichMarkdownBuildsClickableLinksAndInlineFormatting() {
        val text = "查看 **Astmora** [文档](https://example.com/docs) 与 https://example.com/status，再运行 `build`。"
        val annotated = inlineRichMarkdown(
            text = text,
            color = Color.White,
            codeColor = Color.Green,
        )
        assertTrue(annotated.text.contains("Astmora"))
        assertTrue(annotated.text.contains("文档"))
        assertFalse(annotated.text.contains("https://example.com/docs"))
        assertTrue(annotated.text.contains("https://example.com/status"))

        val links = annotated.getLinkAnnotations(0, annotated.length)
            .mapNotNull { it.item as? LinkAnnotation.Url }
            .map { it.url }
        assertEquals(
            listOf("https://example.com/docs", "https://example.com/status"),
            links,
        )
        assertTrue(annotated.spanStyles.any { it.item.fontWeight == FontWeight.Bold })
        assertTrue(annotated.spanStyles.any { it.item.color == Color.Green })
    }

    @Test
    fun inlineRichMarkdownPreservesCodeHighlightWithNonTransparentPillBgAndParsesFileLinks() {
        var clickedCleanPath = ""
        var clickedRelPath: String? = null
        val sample = "已修复 **物理封死（[`terminal.rs`](file:///home/alex/workspace/projects/astmora/server/src/runtime/system/terminal.rs#L12-L30)）** 与 `adb` 隔离 ==重点检查==。"
        val codeAccent = Color(0xFF79C0FF)
        val pillBg = Color(0xFF232831)
        val annotated = inlineRichMarkdown(
            text = sample,
            color = Color(0xFFECEEF2),
            codeColor = codeAccent,
            codeBg = pillBg,
            boldColor = Color.White,
            onFileLinkClick = { clean, rel ->
                clickedCleanPath = clean
                clickedRelPath = rel
            },
        )
        // Must NEVER leak raw file:/// URL into visible text
        assertFalse(annotated.text.contains("file://"))
        assertFalse(annotated.text.contains("/home/alex/workspace"))
        assertTrue(annotated.text.contains("terminal.rs:12-30"))
        assertFalse(annotated.text.contains("=="))
        assertFalse(annotated.text.contains("**"))

        // Inline `adb` MUST still receive codeAccent even when codeBg != Transparent!
        assertTrue(
            annotated.spanStyles.any {
                it.item.color == codeAccent && it.item.background == pillBg
            },
        )

        val clickableLinks = annotated.getLinkAnnotations(0, annotated.length)
            .mapNotNull { it.item as? LinkAnnotation.Clickable }
        assertEquals(1, clickableLinks.size)
        clickableLinks.first().linkInteractionListener?.onClick(clickableLinks.first())
        assertEquals(
            "/home/alex/workspace/projects/astmora/server/src/runtime/system/terminal.rs",
            clickedCleanPath,
        )
        assertEquals(
            "projects/astmora/server/src/runtime/system/terminal.rs",
            clickedRelPath,
        )
    }

    @Test
    fun inlineRichMarkdownHandlesBoldWithAsterisksAndNestedItalicWithoutCodeFallthrough() {
        val sample = "支持 **7 * 24 小时 *全天候* 守护 `*.kt`** 渲染"
        val annotated = inlineRichMarkdown(
            text = sample,
            color = Color.LightGray,
            codeColor = Color.Cyan,
            codeBg = Color.DarkGray,
        )
        assertFalse(annotated.text.contains("**"))
        assertTrue(annotated.text.contains("7 * 24 小时"))
        assertTrue(annotated.text.contains("全天候"))
        assertTrue(annotated.text.contains("*.kt"))
        assertTrue(annotated.spanStyles.any { it.item.fontWeight == FontWeight.Bold })
        assertTrue(annotated.spanStyles.any { it.item.fontStyle == FontStyle.Italic })
    }

    @Test
    fun parseMarkdownBlocksSupportsFourBacktickFencesAlertsAndMultilineLists() {
        val sample = """
            > [!IMPORTANT]
            > 严禁触碰实体主屏 `display 0`。

            1. 第一项主标题
               继续说明第二行

            2. 第二项主标题

            ````markdown
            嵌套代码块示例：
            ```kotlin
            val ok = true
            ```
            ````
        """.trimIndent()

        val blocks = parseMarkdownBlocks(sample)
        assertEquals(3, blocks.size)

        assertEquals(RichBlockKind.Quote, blocks[0].kind)
        assertEquals("IMPORTANT", blocks[0].alertKind)
        assertEquals("严禁触碰实体主屏 `display 0`。", blocks[0].text)

        assertEquals(RichBlockKind.List, blocks[1].kind)
        assertTrue(blocks[1].text.contains("1. 第一项主标题"))
        assertTrue(blocks[1].text.contains("2. 第二项主标题"))

        assertEquals(RichBlockKind.Code, blocks[2].kind)
        assertEquals("markdown", blocks[2].language)
        assertTrue(blocks[2].text.contains("```kotlin"))
    }

    @Test
    fun plainTextStripsFileLinksAndMarkdownNoiseForCleanPreviews() {
        val raw = "已升级 [origin.rs](file:///home/alex/workspace/projects/astmora/server/src/runtime/origin.rs) 与 **陪伴引擎** ==7/7 全绿=="
        val cleaned = plainText(raw)
        assertFalse(cleaned.contains("file://"))
        assertFalse(cleaned.contains("/home/alex"))
        assertFalse(cleaned.contains("**"))
        assertFalse(cleaned.contains("=="))
        assertTrue(cleaned.contains("origin.rs"))
        assertTrue(cleaned.contains("陪伴引擎"))
        assertTrue(cleaned.contains("7/7 全绿"))
    }

    @Test
    fun cacheJsonCodecsRoundTripAgentsPreviewsAndJournalSafely() {
        val agents = listOf(
            AgentSummary(
                id = "coder",
                name = "Coder",
                nickname = "代码主程",
                role = "Engineer",
                status = "idle",
                model = "gpt-5.4",
                reasoningEffort = "high",
                coordinatorEnabled = true,
                updatedAt = "2026-11-22T03:00:00Z",
                windows = listOf("main", "work:1"),
                windowClients = mapOf("main" to "android"),
                windowAcpAgents = mapOf("main" to "codex"),
                windowAcpModes = mapOf("main" to "auto"),
                windowAcpModels = mapOf("main" to "gpt-5.4"),
                windowTitles = mapOf("work:1" to "Build"),
                windowStatuses = mapOf("work:1" to "idle"),
            ),
        )
        val encodedAgents = encodeAgentsCacheJson(agents)
        val decodedAgents = decodeAgentsCacheJson(encodedAgents)
        assertEquals(agents, decodedAgents)
        assertTrue(decodeAgentsCacheJson("not-json").isEmpty())

        val previews = mapOf(
            "coder" to RosterPreview(text = "构建完成", at = "2026-11-22T03:01:00Z"),
        )
        assertEquals(previews, decodePreviewsCacheJson(encodePreviewsCacheJson(previews)))
        assertTrue(decodePreviewsCacheJson("").isEmpty())

        val page = JournalPage(
            messages = listOf(
                ChatMessage(
                    id = "m1",
                    mine = false,
                    text = "全部通过",
                    at = "2026-11-22T03:02:00Z",
                    kind = "assistant",
                    detail = "finished",
                    stop = "proactive:work",
                    ok = true,
                    deviceName = "OPPO",
                    deviceKind = "android",
                ),
                ChatMessage(
                    id = "m2",
                    mine = false,
                    text = "tool failed",
                    at = "2026-11-22T03:03:00Z",
                    kind = "tool",
                    detail = "执行 shell",
                    stop = "shell",
                    ok = false,
                ),
            ),
            hasMore = true,
        )
        val decodedJournal = decodeJournalCacheJson(encodeJournalCacheJson(page))
        assertNotNull(decodedJournal)
        assertEquals(page, decodedJournal)
        assertNull(decodeJournalCacheJson("{bad"))
    }

    @Test
    fun coreAssistantAgentClassificationIdentifiesHubCoordinatorAndSpecialists() {
        val hub = AgentSummary(
            id = "intelligence-hub",
            name = "智能中枢",
            role = "协调",
            status = "idle",
            model = "gpt-5.4",
            reasoningEffort = "high",
            coordinatorEnabled = false,
            updatedAt = "",
            windows = emptyList(),
        )
        val assistant = hub.copy(id = "personal-assistant", name = "私人助理", role = "助理")
        val coordinatedCoder = hub.copy(id = "coder", name = "程序员", role = "工程", coordinatorEnabled = true)
        val specialist = hub.copy(id = "shop-coder", name = "商城程序员", role = "程序员", coordinatorEnabled = false)

        assertTrue(isCoreAssistantAgent(hub))
        assertTrue(isCoreAssistantAgent(assistant))
        assertTrue(isCoreAssistantAgent(coordinatedCoder))
        assertFalse(isCoreAssistantAgent(specialist))
    }

    @Test
    fun searchMessagesForKeywordFindsCaseInsensitiveSnippetsAndSkipsToolsAndInternalWakes() {
        val messages = listOf(
            ChatMessage(id = "t1", mine = false, text = "tool secret token", at = "2026-11-22T01:00:00Z", kind = "tool"),
            ChatMessage(
                id = "w1",
                mine = true,
                text = "收件箱 1 封。按队列顺序处理。\n1. 来自 auto:coordinator secret wake",
                at = "2026-11-22T01:00:30Z",
                kind = "user",
                stop = "inbox",
            ),
            ChatMessage(
                id = "w2",
                mine = true,
                text = "<observation>\n唤醒缘由：secret pulse",
                at = "2026-11-22T01:00:45Z",
                kind = "user",
                stop = "pulse",
            ),
            ChatMessage(id = "u1", mine = true, text = "检查 Deployment 清单", at = "2026-11-22T01:01:00Z", kind = "user"),
            ChatMessage(id = "a1", mine = false, text = "已确认 **Production** 环境正常", at = "2026-11-22T01:02:00Z", kind = "assistant"),
        )
        assertNull(searchMessagesForKeyword("coder", "user:coder", messages, "secret"))

        val hit = searchMessagesForKeyword("coder", "user:coder", messages, "deployment")
        assertNotNull(hit)
        assertEquals("coder", hit!!.agentId)
        assertEquals("user:coder", hit.sessionId)
        assertTrue(hit.snippet.contains("Deployment"))

        val assistantHit = searchMessagesForKeyword("coder", "user:coder", messages, "production")
        assertNotNull(assistantHit)
        assertTrue(assistantHit!!.snippet.contains("Production"))
        assertFalse(assistantHit.snippet.contains("**"))
    }

    @Test
    fun radialSemiArcGeometrySymmetricallyMapsTopToBottomAndClassifiesRings() {
        // Right-docked (openLeft = true): Slot 0 is Top-Left (sin < 0, cos < 0), Slot 5 is Bottom-Left (sin > 0, cos < 0)
        val rightTopDeg = OverlayRadialArcView.computeArcSlotAngleDeg(true, 0f, 6, OverlayRadialArcView.OUTER_SPAN_DEG)
        val rightBottomDeg = OverlayRadialArcView.computeArcSlotAngleDeg(true, 5f, 6, OverlayRadialArcView.OUTER_SPAN_DEG)
        assertTrue(kotlin.math.cos(Math.toRadians(rightTopDeg.toDouble())) < -0.2)
        assertTrue(kotlin.math.sin(Math.toRadians(rightTopDeg.toDouble())) < -0.8)
        assertTrue(kotlin.math.cos(Math.toRadians(rightBottomDeg.toDouble())) < -0.2)
        assertTrue(kotlin.math.sin(Math.toRadians(rightBottomDeg.toDouble())) > 0.8)

        // Left-docked (openLeft = false): Slot 0 is Top-Right (sin < 0, cos > 0), Slot 5 is Bottom-Right (sin > 0, cos > 0)
        val leftTopDeg = OverlayRadialArcView.computeArcSlotAngleDeg(false, 0f, 6, OverlayRadialArcView.OUTER_SPAN_DEG)
        val leftBottomDeg = OverlayRadialArcView.computeArcSlotAngleDeg(false, 5f, 6, OverlayRadialArcView.OUTER_SPAN_DEG)
        assertTrue(kotlin.math.cos(Math.toRadians(leftTopDeg.toDouble())) > 0.2)
        assertTrue(kotlin.math.sin(Math.toRadians(leftTopDeg.toDouble())) < -0.8)
        assertTrue(kotlin.math.cos(Math.toRadians(leftBottomDeg.toDouble())) > 0.2)
        assertTrue(kotlin.math.sin(Math.toRadians(leftBottomDeg.toDouble())) > 0.8)

        // Polar hit test on outer middle slot vs 5-slot inner ring (incl. move_ball) vs center hub
        assertEquals(5, OverlayRadialArcView.INNER_SLOT_COUNT)
        val centerHit = OverlayRadialArcView.classifyPolarHit(true, -10f, 4f, 30f, 74f, 134f, 180f, 6)
        assertEquals(OverlayRadialArcView.ZONE_CENTER, (centerHit ushr 16) and 0xFF)

        val innerMidHit = OverlayRadialArcView.classifyPolarHit(true, -74f, 0f, 30f, 74f, 134f, 180f, 6)
        assertEquals(OverlayRadialArcView.ZONE_INNER, (innerMidHit ushr 16) and 0xFF)
        assertEquals(2, innerMidHit and 0xFFFF)

        val innerBottomMoveHit = OverlayRadialArcView.classifyPolarHit(true, -35f, 66f, 30f, 74f, 134f, 180f, 6)
        assertEquals(OverlayRadialArcView.ZONE_INNER, (innerBottomMoveHit ushr 16) and 0xFF)
        assertEquals(4, innerBottomMoveHit and 0xFFFF)

        val outerTopHit = OverlayRadialArcView.classifyPolarHit(true, -42f, -125f, 30f, 74f, 134f, 180f, 6)
        assertEquals(OverlayRadialArcView.ZONE_OUTER, (outerTopHit ushr 16) and 0xFF)
        assertEquals(0, outerTopHit and 0xFFFF)

        assertEquals("半弧应用圈", OverlayPreferences.actionLabel(OverlayPreferences.ACTION_SIDEBAR))
        assertEquals("贴边半隐", OverlayPreferences.actionLabel(OverlayPreferences.ACTION_HIDE))
        assertEquals(OverlayPreferences.ACTION_RECENTS, OverlayPreferences.defaultActionFor(OverlayPreferences.KEY_TAP))
        assertEquals(OverlayPreferences.ACTION_SIDEBAR, OverlayPreferences.defaultActionFor(OverlayPreferences.KEY_DOUBLE_TAP))
    }

    @Test
    fun miniWindowLauncherBuildsColorOsZoomAndFreeformCommandsSafely() {
        assertTrue(OverlayMiniWindowLauncher.isOplusFamily("OPPO", "OPPO"))
        assertTrue(OverlayMiniWindowLauncher.isOplusFamily("OnePlus", "oneplus"))
        assertTrue(OverlayMiniWindowLauncher.isOplusFamily("realme", "RMX"))
        assertFalse(OverlayMiniWindowLauncher.isOplusFamily("Google", "Pixel"))

        val appProcCmd = OverlayMiniWindowLauncher.buildRootZoomAppProcessCommand(
            "/data/app/~~abc==/ai.astmora-123/base.apk",
            "com.tencent.mm",
            "com.tencent.mm.ui.LauncherUI",
            0,
        )
        assertTrue(appProcCmd.contains("CLASSPATH='/data/app/~~abc==/ai.astmora-123/base.apk'"))
        assertTrue(appProcCmd.contains("/system/bin/app_process /system/bin ai.astmora.workbench.OverlayMiniWindowLauncher"))
        assertTrue(appProcCmd.contains("'com.tencent.mm' 'com.tencent.mm.ui.LauncherUI' 0"))

        val amZoomCmd = OverlayMiniWindowLauncher.buildRootAmStartWindowingCommand(
            "ai.x.grok",
            "ai.x.grok.main.GrokActivity",
            OverlayMiniWindowLauncher.OPLUS_WINDOWING_MODE_ZOOM,
        )
        assertTrue(amZoomCmd.contains("--windowingMode 100"))
        assertTrue(amZoomCmd.contains("-n 'ai.x.grok/ai.x.grok.main.GrokActivity'"))

        val amFreeformCmd = OverlayMiniWindowLauncher.buildRootAmStartWindowingCommand(
            "ai.x.grok",
            "ai.x.grok.main.GrokActivity",
            OverlayMiniWindowLauncher.ANDROID_WINDOWING_MODE_FREEFORM,
        )
        assertTrue(amFreeformCmd.contains("--windowingMode 5"))

        assertEquals(0, OverlayMiniWindowLauncher.parseZoomReturnCode("noise\nASTMORA_ZOOM_RET=0\n"))
        assertEquals(2, OverlayMiniWindowLauncher.parseZoomReturnCode("ASTMORA_ZOOM_RET=2"))
        assertEquals(-91, OverlayMiniWindowLauncher.parseZoomReturnCode("ASTMORA_ZOOM_RET=-91"))
        assertEquals(Int.MIN_VALUE, OverlayMiniWindowLauncher.parseZoomReturnCode("no token"))
    }

    @Test
    fun inlineRichMarkdownAndPlainTextStayLinearOnAdversarialReDoSPayloads() {
        val payloads = listOf(
            // Unclosed streaming markdown file link (previously triggered 2^N ICU RegexMatcher ANR!)
            "[WorkbenchMarkdown.kt](file:///home/alex/workspace/projects/astmora/clients/app/android/app/src/main/kotlin/ai/astmora/workbench/WorkbenchMarkdown.kt ",
            // Many backticks inside an unclosed bracket
            "[" + (1..40).joinToString(" ") { "`tok$it`" } + " trailing text",
            // Unclosed bold with dozens of backtick spans
            "**" + (1..40).joinToString(" ") { "`code_$it`" } + " still streaming",
            // Unclosed italic / strike / highlight with backticks
            "*" + (1..40).joinToString(" ") { "`s$it`" } + " ~~" + (1..30).joinToString(" ") { "`x$it`" } + " ==" + (1..30).joinToString(" ") { "`h$it`" },
            // Nested open brackets and parens
            "[".repeat(80) + "](" + "a".repeat(200) + " " + "(".repeat(60) + "b".repeat(200),
        )
        val startNs = System.nanoTime()
        for (payload in payloads) {
            val annotated = inlineRichMarkdown(
                text = payload,
                color = Color.White,
                codeColor = Color.Cyan,
                codeBg = Color.DarkGray,
            )
            assertTrue(annotated.text.isNotEmpty())
            val plain = plainText(payload)
            assertTrue(plain.isNotEmpty())
        }
        val elapsedMs = (System.nanoTime() - startNs) / 1_000_000L
        assertTrue("Expected linear-time markdown parsing (<500ms), took ${elapsedMs}ms", elapsedMs < 500L)
    }

    @Test
    fun parseAgentProfileJsonReadsNicknameGoalTitlesAndAvoidsDuplicateHotMemoryCard() {
        val raw = """
            {
              "agent": {
                "id": "intelligence-hub",
                "name": "智能中枢",
                "nickname": "阿莫管家",
                "role": {"name": "编排官", "description": "统筹全局"},
                "status": "idle"
              },
              "sessions": [
                {"id": "main", "goal": null, "status": "active"},
                {"id": "chat-c30c0f37", "goal": "qa-title-check", "status": "active"}
              ],
              "hot_memory": "## ★ 核心置顶\n- **偏好**：直接执行",
              "memory": {"items": []}
            }
        """.trimIndent()
        val profile = parseAgentProfileJson(raw, "intelligence-hub")
        assertNotNull(profile)
        assertEquals("阿莫管家", profile!!.title)
        assertEquals("阿莫管家", profile.nickname)
        assertEquals("智能中枢", profile.name)
        assertTrue(profile.facts.any { it.label == "昵称" && it.value == "阿莫管家" })
        assertTrue(profile.facts.any { it.label == "原名" && it.value == "智能中枢" })
        assertEquals("qa-title-check", profile.windows.first { it.id == "chat-c30c0f37" }.title)
        assertTrue("Expected no duplicate synthesized card below MEMORY.md", profile.memories.isEmpty())
        assertEquals(1, profile.memoryCount)
    }
}
