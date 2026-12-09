package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class WorkbenchProcessTest {
    @Test
    fun collectProcessRunsGroupsMultiRoundTurnsMergesThinkingAndStripsReplies() {
        val t1Step = TraceStep(
            id = "call-1",
            title = "读取",
            summary = "server/Cargo.toml",
            body = "read_file\n{\"path\":\"server/Cargo.toml\"}\n[package]",
        )
        val t2Tool = TraceStep(
            id = "call-2",
            title = "执行",
            summary = "cargo test",
            body = "system_terminal\n{\"command\":\"cargo test\"}\nok",
        )
        val transcript = listOf(
            ThreadLine(
                id = "u1",
                side = MessageSide.Mine,
                text = "帮我查一下 **Cargo.toml** 版本",
                at = "2026-11-21T10:00:00Z",
            ),
            ThreadLine(
                id = "a1",
                side = MessageSide.Theirs,
                text = "版本在 [package] 下。",
                at = "2026-11-21T10:00:04Z",
                steps = listOf(t1Step),
            ),
            ThreadLine(
                id = "u2",
                side = MessageSide.Mine,
                text = "再跑一次测试",
                at = "2026-11-21T10:01:00Z",
            ),
            ThreadLine(
                id = "a2",
                side = MessageSide.Theirs,
                text = "全部通过了。",
                at = "2026-11-21T10:01:10Z",
                steps = listOf(t2Tool),
            ),
        )
        val completed = listOf(
            TraceStep(id = "think-0", title = "思考已完成", summary = "先跑一次测试", body = "先跑一次测试"),
            t2Tool,
            TraceStep(id = "reply-1", title = "正在回复", summary = "全部通过了", body = "全部通过了。"),
        )

        val finishedRuns = collectProcessRuns(
            transcript = transcript,
            completedSteps = completed,
            liveSteps = emptyList(),
            sending = false,
            pending = "",
        )
        assertEquals(2, finishedRuns.size)
        assertEquals("帮我查一下 Cargo.toml 版本", finishedRuns[0].cue)
        assertEquals("2026-11-21T10:00:04Z", finishedRuns[0].at)
        assertEquals(listOf("读取"), finishedRuns[0].steps.map { it.title })

        assertEquals("再跑一次测试", finishedRuns[1].cue)
        assertEquals(listOf("思考已完成", "执行"), finishedRuns[1].steps.map { it.title })
        assertFalse(finishedRuns[1].live)

        val activeRuns = collectProcessRuns(
            transcript = transcript,
            completedSteps = completed,
            liveSteps = listOf(
                TraceStep(id = "live-think", title = "正在思考", summary = "检查日志", body = "检查日志"),
                TraceStep(id = "live-reply", title = "正在回复", summary = "马上好", body = "马上好"),
            ),
            sending = true,
            pending = "查看 **Android** 构建状态",
        )
        assertEquals(3, activeRuns.size)
        assertTrue(activeRuns[2].live)
        assertEquals("查看 Android 构建状态", activeRuns[2].cue)
        assertEquals(listOf("思考已完成"), activeRuns[2].steps.map { it.title })
    }

    @Test
    fun activityCommandsForStepTranslatesChineseAndPreservesMobileTools() {
        assertEquals(
            listOf("read server/Cargo.toml"),
            activityCommandsForStep(TraceStep("1", "已读取", "server/Cargo.toml", "ok")),
        )
        assertEquals(
            listOf("cargo test"),
            activityCommandsForStep(TraceStep("2", "执行", "cargo test", "ok")),
        )
        assertEquals(
            listOf("read Cargo.toml", "write README.md"),
            activityCommandsForStep(TraceStep("3", "读取 Cargo.toml → 写入 README.md", "", "ok")),
        )
        assertEquals(
            listOf("截屏识别"),
            activityCommandsForStep(TraceStep("4", "截屏识别", "", "ok")),
        )
    }

    @Test
    fun receiptPiecesRendersEditDiffMultiNodeRunAndUnifiedDiff() {
        val editBody = """
            system_edit_file
            {"path":"app/src/Main.kt","old_string":"val a = 1\nval b = 2","new_string":"val a = 1\nval b = 42"}
            Edited app/src/Main.kt
        """.trimIndent()
        val editPieces = receiptPieces(editBody)
        assertEquals(2, editPieces.size)
        val diff = editPieces[0] as ReceiptPiece.Diff
        assertEquals("app/src/Main.kt", diff.path)
        assertEquals(DiffLineType.Context, diff.lines[0].type)
        assertEquals(DiffLineType.Remove, diff.lines[1].type)
        assertEquals(DiffLineType.Add, diff.lines[2].type)
        assertTrue(diff.lines[1].segments.any { it.changed && it.text == "2" })
        assertTrue(diff.lines[2].segments.any { it.changed && it.text == "42" })

        val multiRunBody = """
            system_run
            {"nodes":[{"id":"n1","name":"system_terminal","arguments":{"command":"echo hi"}},{"id":"n2","name":"system_write_file","arguments":{"path":"notes.md","content":"hello"}}]}
            n1
            system_terminal
            hi
            n2
            system_write_file
            Wrote notes.md
        """.trimIndent()
        val multiPieces = receiptPieces(multiRunBody)
        assertTrue(multiPieces.any { it is ReceiptPiece.Text && it.text == "$ echo hi" })
        assertTrue(multiPieces.any { it is ReceiptPiece.Text && it.text == "hi" })
        assertTrue(multiPieces.any { it is ReceiptPiece.Code && it.path == "notes.md" && it.code == "hello" })

        val unifiedBody = """
            diff --git a/foo.txt b/foo.txt
            index 123..456 100644
            --- a/foo.txt
            +++ b/foo.txt
            @@ -1,2 +1,2 @@
             keep
            -oldToken
            +newToken
        """.trimIndent()
        val unifiedPieces = receiptPieces(unifiedBody)
        assertEquals(1, unifiedPieces.size)
        val gitDiff = unifiedPieces[0] as ReceiptPiece.Diff
        assertEquals("foo.txt", gitDiff.path)
        assertEquals(4, gitDiff.lines.size)
        assertTrue(gitDiff.lines.any { it.type == DiffLineType.Add && diffLineCode(it) == "newToken" })
    }

    @Test
    fun formatElapsedTenthsFromTimestampsMatchesWebPrecision() {
        assertEquals("0.0s", formatElapsedTenths(startedAtMs = 1_000L, nowMs = 1_000L))
        assertEquals("0.0s", formatElapsedTenths(startedAtMs = 2_000L, nowMs = 1_500L))
        assertEquals("2.3s", formatElapsedTenths(startedAtMs = 1_000L, nowMs = 3_340L))
        assertEquals("2.4s", formatElapsedTenths(startedAtMs = 1_000L, nowMs = 3_350L))
        assertEquals("1m 0.0s", formatElapsedTenths(startedAtMs = 0L, nowMs = 59_950L))
        assertEquals("1m 2.3s", formatElapsedTenths(startedAtMs = 0L, nowMs = 62_300L))
    }

    @Test
    fun pixelWaveChevronDelaysAndAlphaWaveMatchWebSpec() {
        assertEquals(
            listOf(90, 180, 270, 0, 90, 180, 90, 180, 270),
            PIXEL_WAVE_CHEVRON_DELAYS_MS.toList(),
        )
        // Center-left dot (delay 0ms) reaches full brightness inside 18%..42% and dims after 62%.
        assertEquals(1f, pixelWaveDotAlpha(cycleProgress = 0.25f, delayMs = 0), 0.001f)
        assertEquals(0.16f, pixelWaveDotAlpha(cycleProgress = 0.80f, delayMs = 0), 0.001f)
        // Trailing corner dot (delay 270ms) lags behind the leading center-left dot.
        assertTrue(pixelWaveDotAlpha(cycleProgress = 0.20f, delayMs = 0) > pixelWaveDotAlpha(cycleProgress = 0.20f, delayMs = 270))
    }

    @Test
    fun liveTurnStatusAndAvatarActivityAlignWithWebSemantics() {
        assertEquals(AvatarActivity.Idle, inferAvatarActivity(running = false, composing = true))
        assertEquals(AvatarActivity.Composing, inferAvatarActivity(running = true, composing = true, latestToolName = "read_file"))
        assertEquals(AvatarActivity.Working, inferAvatarActivity(running = true, latestToolName = "web_search"))
        assertEquals(AvatarActivity.Thinking, inferAvatarActivity(running = true, actionText = "正在思考", thinking = true))

        val initialThinking = resolveLiveTurnStatus(steps = emptyList(), composing = false)
        assertEquals("正在思考", initialThinking.headline)
        assertEquals("", initialThinking.detail)
        assertEquals(AvatarActivity.Thinking, initialThinking.activity)

        val runningTools = listOf(
            TraceStep(
                id = "s1",
                title = "搜索",
                summary = "web_search",
                body = "web_search\n{\"query\":\"compose nested scroll\"}",
                toolName = "web_search",
            ),
            TraceStep(
                id = "t1",
                title = "读取",
                summary = "WorkbenchRoot.kt",
                body = "read_file\n{\"path\":\"WorkbenchRoot.kt\"}",
                toolName = "read_file",
            ),
        )
        val workingStatus = resolveLiveTurnStatus(steps = runningTools, composing = false)
        assertEquals("正在进行 1 次搜索 · 使用 1 个工具", workingStatus.headline)
        assertTrue(workingStatus.detail.contains("read_file"))
        assertTrue(workingStatus.detailMonospace)
        assertEquals(AvatarActivity.Working, workingStatus.activity)

        val composingStatus = resolveLiveTurnStatus(steps = runningTools, composing = true)
        assertEquals("回复中", composingStatus.headline)
        assertEquals("已完成 1 次搜索 · 1 个工具", composingStatus.detail)
        assertEquals(AvatarActivity.Composing, composingStatus.activity)

        assertEquals("已完成 2 次搜索", formatCompletedToolSummary(searchCount = 2, toolCount = 0))
        assertEquals("已使用 3 个工具", formatCompletedToolSummary(searchCount = 0, toolCount = 3))
        assertEquals("", formatCompletedToolSummary(searchCount = 0, toolCount = 0))
    }

    @Test
    fun processDrawerSwipeProgressScrimOpenStateAndImeDismissHelpers() {
        assertEquals(0f, computeProcessDrawerProgress(currentPage = 0, currentPageOffsetFraction = 0f), 0.0001f)
        assertEquals(0.35f, computeProcessDrawerProgress(currentPage = 0, currentPageOffsetFraction = 0.35f), 0.0001f)
        assertEquals(0.75f, computeProcessDrawerProgress(currentPage = 1, currentPageOffsetFraction = -0.25f), 0.0001f)
        assertEquals(1f, computeProcessDrawerProgress(currentPage = 1, currentPageOffsetFraction = 0f), 0.0001f)
        assertEquals(0f, computeProcessDrawerProgress(currentPage = 0, currentPageOffsetFraction = -0.2f), 0.0001f)
        assertEquals(1f, computeProcessDrawerProgress(currentPage = 1, currentPageOffsetFraction = 0.2f), 0.0001f)

        assertEquals(0f, computeProcessDrawerScrimAlpha(0f), 0.0001f)
        assertEquals(0.12f, computeProcessDrawerScrimAlpha(0.5f), 0.0001f)
        assertEquals(0.24f, computeProcessDrawerScrimAlpha(1f), 0.0001f)
        assertEquals(0f, computeProcessDrawerScrimAlpha(-0.5f), 0.0001f)
        assertEquals(0.24f, computeProcessDrawerScrimAlpha(1.8f), 0.0001f)

        assertFalse(isProcessDrawerInteractiveOpen(currentPage = 0, targetPage = 0))
        assertTrue(isProcessDrawerInteractiveOpen(currentPage = 0, targetPage = 1))
        assertTrue(isProcessDrawerInteractiveOpen(currentPage = 1, targetPage = 1))
        assertTrue(isProcessDrawerInteractiveOpen(currentPage = 1, targetPage = 0))

        assertFalse(shouldDismissImeForProcessSwipe(isScrolling = false, currentPage = 0, offsetFraction = 0.2f))
        assertFalse(shouldDismissImeForProcessSwipe(isScrolling = true, currentPage = 0, offsetFraction = 0.02f))
        assertFalse(shouldDismissImeForProcessSwipe(isScrolling = true, currentPage = 1, offsetFraction = -0.2f))
        assertTrue(shouldDismissImeForProcessSwipe(isScrolling = true, currentPage = 0, offsetFraction = 0.05f))
    }

    @Test
    fun buildProcessFeedLayoutOrdersNewestFirstAndSpotlightsLatestWithoutDuplication() {
        val empty = buildProcessFeedLayout(emptyList())
        assertEquals(null, empty.latest)
        assertTrue(empty.historyRuns.isEmpty())
        assertEquals(0, empty.hiddenHistoryRuns)

        val step1 = TraceStep(id = "s1", title = "读取", summary = "a.kt", body = "A")
        val step2 = TraceStep(id = "s2", title = "编辑", summary = "b.kt", body = "B")
        val step3 = TraceStep(id = "s3", title = "执行", summary = "gradle test", body = "C")

        val singleStepLayout = buildProcessFeedLayout(
            listOf(ProcessRun(id = "r1", at = "t1", cue = "first", steps = listOf(step1), live = false)),
        )
        assertEquals(step1, singleStepLayout.latest?.step)
        assertEquals(1, singleStepLayout.latest?.stepNumber)
        assertEquals(1, singleStepLayout.latest?.totalStepsInRun)
        assertTrue(singleStepLayout.historyRuns.isEmpty())

        val singleRunLayout = buildProcessFeedLayout(
            listOf(ProcessRun(id = "r1", at = "t1", cue = "first", steps = listOf(step1, step2, step3), live = true)),
        )
        assertEquals(step3, singleRunLayout.latest?.step)
        assertEquals(3, singleRunLayout.latest?.stepNumber)
        assertEquals(3, singleRunLayout.latest?.totalStepsInRun)
        assertEquals(true, singleRunLayout.latest?.isLive)
        assertEquals(1, singleRunLayout.historyRuns.size)
        assertEquals("r1:history", singleRunLayout.historyRuns[0].id)
        assertEquals(listOf(step2, step1), singleRunLayout.historyRuns[0].steps)
        assertFalse(singleRunLayout.historyRuns[0].live)

        val oldA = TraceStep(id = "oa", title = "读取", summary = "oldA", body = "OA")
        val oldB = TraceStep(id = "ob", title = "执行", summary = "oldB", body = "OB")
        val olderRun = ProcessRun(id = "r0", at = "t0", cue = "zero", steps = listOf(oldA, oldB), live = false)
        val midRun = ProcessRun(id = "r1", at = "t1", cue = "one", steps = listOf(step1), live = false)
        val newestRun = ProcessRun(id = "r2", at = "t2", cue = "two", steps = listOf(step2, step3), live = true)

        val paged = buildProcessFeedLayout(
            runs = listOf(olderRun, midRun, newestRun),
            runWindow = 2,
        )
        assertEquals(step3, paged.latest?.step)
        assertEquals(2, paged.historyRuns.size)
        assertEquals("r2:history", paged.historyRuns[0].id)
        assertEquals(listOf(step2), paged.historyRuns[0].steps)
        assertEquals("r1", paged.historyRuns[1].id)
        assertEquals(listOf(step1), paged.historyRuns[1].steps)
        assertEquals(1, paged.hiddenHistoryRuns)

        assertEquals(188, resolveSpotlightBodyHeightDp(760f))
        assertEquals(124, resolveSpotlightBodyHeightDp(320f))
    }
}
