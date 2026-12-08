package ai.astmora.workbench

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * 工单 #4 / P0 回归：详情页的富文本解析链路对「长 detail + `##` 标题 + 代码块 + file:line + 表格」
 * 不得抛任何异常；[SafeMarkdownText] 的兜底保证即使抛了也不会整屏黑屏。
 */
class IssueDetailMarkdownResilienceTest {

    private val longDetail = buildString {
        appendLine("## 端别与用户场景")
        appendLine("")
        appendLine("- 设备：OPPO PKU110（Android 17 / SDK 37，1440×3168，density 560）")
        appendLine("- 应用：手机版 Astmora，`ai.astmora`（Kotlin + Compose，`astmora-app/clients/app/android`）")
        appendLine("")
        appendLine("## 复现步骤")
        appendLine("")
        appendLine("1. 打开问题看板")
        appendLine("2. 点击 `#3` 卡片进入详情")
        appendLine("3. 按系统 Back")
        appendLine("")
        appendLine("## 代码根因")
        appendLine("")
        appendLine("- `WorkbenchWorkspace.kt:1157-1160`：`BackHandler(enabled = selectedIssueId != null)`")
        appendLine("- `WorkbenchMarkdown.kt:1699-1712`：代码块 `horizontalScroll`")
        appendLine("- `astmora-app/server/src/issues/mod.rs:353-359`：`normalize_kind`")
        appendLine("")
        appendLine("```kotlin")
        appendLine("BackHandler(enabled = selectedIssueId != null) {")
        appendLine("    haptics.tick()")
        appendLine("    selectedIssueId = null")
        appendLine("}")
        appendLine("```")
        appendLine("")
        appendLine("```")
        appendLine("未闭合的围栏 ``` 也要能解析")
        appendLine("")
        appendLine("| 状态 | 归属 |")
        appendLine("| --- | --- |")
        appendLine("| duplicate | 已收口 |")
        appendLine("| blocked | 已收口 |")
        appendLine("")
        appendLine("> [!NOTE]")
        appendLine("> 这是一个提示块")
        appendLine("")
        appendLine("**加粗**、*斜体*、~~删除线~~、`inline code`、[链接](https://example.com/a?b=1&c=2)")
        appendLine("")
        appendLine("***")
        appendLine("")
        append("超长无空格 token：")
        repeat(40) { append("ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789") }
        appendLine("")
        appendLine("")
        appendLine("结尾。")
    }

    private fun renderEverything(text: String) {
        val blocks = parseMarkdownBlocks(text)
        assertTrue(blocks.isNotEmpty())
        blocks.forEach { block ->
            // 富文本行内链路
            inlineRichMarkdown(
                text = block.text,
                color = Color.Black,
                codeColor = Color.Gray,
                linkColor = Color.Blue,
            )
            // 代码高亮链路（代码块 / 普通文本都要跑一遍，覆盖最坏情况）
            highlightCodeSyntax(block.text, block.language, dark = true)
            highlightCodeSyntax(block.text, block.language, dark = false)
        }
    }

    @Test
    fun `long structured detail never throws`() {
        renderEverything(longDetail)
    }

    @Test
    fun `pathological inputs never throw`() {
        val samples = listOf(
            "",
            " ",
            "\n\n\n",
            "```",
            "```kotlin\n",
            "`",
            "``",
            "**",
            "***",
            "[",
            "[](",
            "[a](b",
            "![",
            "|",
            "|||",
            "| --- |",
            ">",
            "> [!NOTE]",
            "###### 六级标题",
            "a".repeat(20_000),
            "**".repeat(2_000),
            "`".repeat(2_000),
            "[x](y)".repeat(500),
            "- ".repeat(2_000),
            "\u0000\u0001\u2060\u200b",
            "路径 astmora-app/clients/app/android/app/src/main/kotlin/ai/astmora/workbench/WorkbenchWorkspace.kt:1157",
        )
        samples.forEach { sample ->
            renderEverything(sample)
        }
    }

    @Test
    fun `issue board detail style text parses into blocks`() {
        val blocks = parseMarkdownBlocks(longDetail)
        assertTrue(blocks.any { it.headingLevel > 0 })
        assertTrue(blocks.any { it.kind == RichBlockKind.Code })
    }
}
