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
}
