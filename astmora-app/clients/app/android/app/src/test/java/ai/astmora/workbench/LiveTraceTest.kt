package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class LiveTraceTest {
    @Test
    fun `answer deltas append and freeze before tools`() {
        var steps = appendLiveTraceTextStep(
            steps = emptyList(),
            runningTitle = "正在思考",
            frozenTitle = "思考已完成",
            text = "先看",
        )
        steps = appendLiveTraceTextStep(steps, "正在思考", "思考已完成", "契约")
        steps = appendLiveTraceTextStep(steps, "正在回复", "回复片段", "我先")
        steps = appendLiveTraceTextStep(steps, "正在回复", "回复片段", "检查")
        steps = startLiveToolTraceSteps(
            steps = steps,
            calls = listOf(
                ChatStreamToolCall(
                    callId = "call-1",
                    name = "system_run",
                    detail = "读取看板",
                    arguments = "{\"path\":\"board.json\"}",
                ),
            ),
        )

        assertEquals(listOf("思考已完成", "回复片段", "读取看板"), steps.map { it.title })
        assertEquals("先看契约", steps[0].body)
        assertEquals("我先检查", steps[1].body)
        assertEquals("system_run\n{\"path\":\"board.json\"}", steps[2].body)
    }

    @Test
    fun `tool finish replaces the matching call with its receipt`() {
        val started = startLiveToolTraceSteps(
            steps = emptyList(),
            calls = listOf(
                ChatStreamToolCall(
                    callId = "call-1",
                    name = "system_run",
                    detail = "读取看板",
                    arguments = "{\"path\":\"board.json\"}",
                ),
            ),
        )
        val finished = finishLiveToolTraceStep(
            steps = started,
            callId = "call-1",
            name = "system_run",
            detail = "读取看板",
            output = "exit: 0\nversion=4",
            ok = true,
        )

        assertEquals(1, finished.size)
        assertEquals("读取看板", finished.single().title)
        assertEquals(
            "system_run\n{\"path\":\"board.json\"}\nexit: 0\nversion=4",
            finished.single().body,
        )
        assertFalse(finished.single().failed)
    }

    @Test
    fun `tool failure keeps the call and marks the step failed`() {
        val started = startLiveToolTraceSteps(
            steps = emptyList(),
            calls = listOf(
                ChatStreamToolCall(
                    callId = "call-2",
                    name = "system_run",
                    detail = "执行命令",
                    arguments = "{\"command\":\"false\"}",
                ),
            ),
        )
        val finished = finishLiveToolTraceStep(
            steps = started,
            callId = "call-2",
            name = "system_run",
            detail = "执行命令",
            output = "exit: 1",
            ok = false,
        )

        assertTrue(finished.single().failed)
    }
}

class LiveReplyTextTest {
    @Test
    fun `reply fragments stay separate for the live chat bubble`() {
        val steps = listOf(
            TraceStep("thinking", "思考已完成", "", "看板"),
            TraceStep("reply-1", "回复片段", "", "我先检查看板"),
            TraceStep("tool", "读取看板", "system_run", "system_run"),
            TraceStep("reply-2", "正在回复", "", "当前 version 是 4"),
        )

        assertEquals("我先检查看板\n\n当前 version 是 4", liveReplyText(steps))
    }
}

class DisplayedExecutionStepsTest {
    @Test
    fun `bottom sheet puts the newest execution step first`() {
        val steps = listOf(
            TraceStep("thinking", "思考已完成", "", "先看契约"),
            TraceStep("tool", "读取看板", "system_run", "system_run"),
            TraceStep("reply", "正在回复", "", "当前 version 是 4"),
        )

        assertEquals(
            listOf("正在回复", "读取看板", "思考已完成"),
            displayedExecutionSteps(steps, newestFirst = true).map { it.title },
        )
        assertEquals(
            listOf("思考已完成", "读取看板", "正在回复"),
            displayedExecutionSteps(steps, newestFirst = false).map { it.title },
        )
    }
}

class ExecutionPanelStepsTest {
    @Test
    fun `journal runs fill the panel after a reload and live receipts are not duplicated`() {
        val firstRun = listOf(
            TraceStep("tool-1", "读取看板", "system_run", "system_run\nexit: 0"),
        )
        val latestRun = listOf(
            TraceStep("tool-2", "检查版本", "system_run", "system_run\nexit: 0"),
        )
        val completed = listOf(
            TraceStep("thinking-0", "思考已完成", "", "先看契约"),
            TraceStep("tool-2", "检查版本", "system_run", "system_run\nexit: 0"),
        )

        assertEquals(
            listOf("读取看板", "思考已完成", "检查版本"),
            executionPanelSteps(listOf(firstRun, latestRun), completed).map { it.title },
        )
        assertEquals(
            emptyList<String>(),
            executionPanelSteps(emptyList(), emptyList()).map { it.title },
        )
    }
}

class SharedRunFrameTest {
    @Test
    fun `a shared socket answer makes android show a running reply`() {
        val run = listOf(
            WorkbenchRunFrame(
                agentId = "hub",
                session = "user:hub",
                seq = 1,
                part = 0,
                replay = false,
                event = ChatStreamEvent(event = "started", content = "user:hub"),
            ),
            WorkbenchRunFrame(
                agentId = "hub",
                session = "user:hub",
                seq = 2,
                part = 0,
                replay = false,
                event = ChatStreamEvent(event = "answer_delta", text = "正在"),
            ),
            WorkbenchRunFrame(
                agentId = "hub",
                session = "user:hub",
                seq = 2,
                part = 0,
                replay = true,
                event = ChatStreamEvent(event = "answer_delta", text = "正在"),
            ),
        ).fold(null as RemoteChatRun?) { current, frame -> foldSharedRun(current, frame) }

        val checked = run!!
        assertTrue(checked.sending)
        assertEquals("正在", checked.liveAnswer)
        assertTrue(checked.steps.any { it.title == "正在回复" })
    }
}

class LiveActivitySummaryTest {
    @Test
    fun `classifies search tools and summarizes live steps with redacted preview`() {
        assertTrue(isSearchToolName("web_search"))
        assertTrue(isSearchToolName("system_grep"))
        assertTrue(isSearchToolName("glob"))
        assertFalse(isSearchToolName("read_file"))
        assertFalse(isSearchToolName("search_and_replace"))

        val redacted = formatLiveToolPreview(
            rawName = "read_file",
            rawArguments = """{"target_file":"D:\\work\\app.rs","api_key":"sk-secret"}""",
        )
        assertTrue(redacted.startsWith("read_file "))
        assertFalse(redacted.contains("sk-secret"))
        assertTrue(redacted.contains("***"))

        var steps = listOf(TraceStep("think-0", "正在思考", "", "分析中"))
        steps = startLiveToolTraceSteps(
            steps = steps,
            calls = listOf(
                ChatStreamToolCall(
                    callId = "c1",
                    name = "grep",
                    detail = "搜索 agent_typing",
                    arguments = """{"pattern":"agent_typing"}""",
                ),
                ChatStreamToolCall(
                    callId = "c2",
                    name = "read_file",
                    detail = "读取 groups.rs",
                    arguments = """{"target_file":"server/src/groups.rs"}""",
                ),
            ),
        )

        val summary = summarizeLiveStepsActivity(steps)
        assertEquals(1, summary.searchCount)
        assertEquals(1, summary.toolCount)
        assertEquals("read_file", summary.latestToolName)
        assertTrue(summary.latestToolPreview.startsWith("read_file "))
        assertEquals(
            "正在进行 1 次搜索 · 使用 1 个工具",
            formatLiveToolHeadline(summary.searchCount, summary.toolCount, compact = true),
        )
    }
}


