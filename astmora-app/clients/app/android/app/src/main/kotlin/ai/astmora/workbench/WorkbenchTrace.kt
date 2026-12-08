package ai.astmora.workbench

import androidx.compose.runtime.Immutable

@Immutable
internal data class TraceStep(
    val id: String,
    val title: String,
    val summary: String,
    val body: String,
    val failed: Boolean = false,
    val toolName: String = "",
    val toolPreview: String = "",
)

@Immutable
internal data class LiveStepsActivitySummary(
    val searchCount: Int = 0,
    val toolCount: Int = 0,
    val latestToolName: String = "",
    val latestToolPreview: String = "",
)

private val LIVE_SEARCH_TOOL_NAMES = setOf(
    "web_search",
    "search_web",
    "search",
    "grep",
    "grep_search",
    "ripgrep",
    "rg",
    "glob",
    "find",
    "find_files",
    "find_by_name",
    "file_search",
    "code_search",
    "knowledge_search",
    "memory_search",
    "semantic_search",
    "symbol_search",
    "search_files",
    "list_files",
)

private val LIVE_SENSITIVE_JSON_FIELD_REGEX = Regex(
    """("[^"]*(?:password|passwd|secret|token|api_key|apikey|authorization|cookie|private_key|credential)[^"]*"\s*:\s*)("(?:\\.|[^"\\])*"|[^,\}\]]+)""",
    RegexOption.IGNORE_CASE,
)

private val LIVE_NON_TOOL_STEP_TITLES = setOf(
    "正在思考",
    "思考已完成",
    "思考",
    "thinking",
    "正在回复",
    "回复片段",
    "出错",
    "插队纠偏",
    "循环预警",
    "循环熔断",
    "正在处理",
)

private val LIVE_TOOL_IDENT_REGEX = Regex("""^[A-Za-z_][A-Za-z0-9_.:-]{0,63}$""")

internal fun isSearchToolName(rawName: String): Boolean {
    var key = rawName.trim().lowercase()
    if (key.isEmpty()) return false
    if (key.startsWith("default_api:")) key = key.removePrefix("default_api:")
    if (key.startsWith("mcp__")) {
        val rest = key.removePrefix("mcp__")
        val sep = rest.indexOf("__")
        if (sep >= 0) key = rest.substring(sep + 2)
    }
    if (key.startsWith("system_")) key = key.removePrefix("system_")
    if (key.contains("replace")) return false
    return key in LIVE_SEARCH_TOOL_NAMES ||
        key.contains("search") ||
        key.contains("grep") ||
        key.contains("glob")
}

internal fun formatLiveToolPreview(
    rawName: String,
    rawArguments: String = "",
    fallbackDetail: String = "",
    maxChars: Int = 140,
): String {
    val tool = rawName.trim()
    val detail = fallbackDetail.replace(Regex("\\s+"), " ").trim()
    if (tool.isEmpty()) {
        return if (detail.length <= maxChars) detail else detail.take(maxChars) + "…"
    }
    val argsTrimmed = rawArguments.trim()
    val argsSingleLine = if (argsTrimmed.isNotEmpty() && argsTrimmed != "{}" && argsTrimmed != "null") {
        LIVE_SENSITIVE_JSON_FIELD_REGEX
            .replace(argsTrimmed, "$1\"***\"")
            .replace(Regex("[\\r\\n\\t]+"), " ")
            .trim()
    } else {
        ""
    }
    val combined = when {
        argsSingleLine.isNotEmpty() -> "$tool $argsSingleLine"
        detail.isNotEmpty() && detail != tool -> "$tool $detail"
        else -> tool
    }
    return if (combined.length <= maxChars) combined else combined.take(maxChars) + "…"
}

internal fun formatLiveToolHeadline(
    searchCount: Int,
    toolCount: Int,
    compact: Boolean = true,
    suffix: String = "",
): String {
    val s = searchCount.coerceAtLeast(0)
    val t = toolCount.coerceAtLeast(0)
    val base = when {
        s > 0 && t > 0 -> if (compact) "正在进行 $s 次搜索 · 使用 $t 个工具" else "正在进行 $s 次搜索 和 正在使用 $t 个工具"
        s > 0 -> "正在进行 $s 次搜索"
        t > 0 -> "正在使用 $t 个工具"
        else -> ""
    }
    if (base.isEmpty()) return ""
    val cleanSuffix = suffix.trim()
    return if (cleanSuffix.isNotEmpty()) "$base · $cleanSuffix" else base
}

internal fun formatCompletedToolSummary(searchCount: Int, toolCount: Int): String {
    val s = searchCount.coerceAtLeast(0)
    val t = toolCount.coerceAtLeast(0)
    return when {
        s > 0 && t > 0 -> "已完成 $s 次搜索 · $t 个工具"
        s > 0 -> "已完成 $s 次搜索"
        t > 0 -> "已使用 $t 个工具"
        else -> ""
    }
}

internal fun summarizeLiveStepsActivity(steps: List<TraceStep>): LiveStepsActivitySummary {
    var searchCount = 0
    var toolCount = 0
    var latestToolName = ""
    var latestToolPreview = ""

    for (step in steps) {
        val cleanTitle = step.title.trim()
        val lowerTitle = cleanTitle.lowercase()
        if (cleanTitle in LIVE_NON_TOOL_STEP_TITLES || lowerTitle.startsWith("think")) {
            continue
        }
        val lines = step.body.split('\n')
        val firstLine = lines.firstOrNull()?.trim().orEmpty()
        val bodyToolName = if (LIVE_TOOL_IDENT_REGEX.matches(firstLine)) firstLine else ""
        val name = step.toolName.trim().ifEmpty {
            step.summary.trim().takeIf { LIVE_TOOL_IDENT_REGEX.matches(it) }.orEmpty()
        }.ifEmpty { bodyToolName }.ifEmpty { cleanTitle }
        if (name.isEmpty()) continue

        if (isSearchToolName(name)) {
            searchCount += 1
        } else {
            toolCount += 1
        }
        latestToolName = name

        val secondLine = lines.getOrNull(1)?.trim().orEmpty()
        val bodyArgs = if (secondLine.startsWith("{") || secondLine.startsWith("[")) secondLine else ""
        val preview = step.toolPreview.trim().ifEmpty {
            formatLiveToolPreview(
                rawName = name,
                rawArguments = bodyArgs,
                fallbackDetail = step.summary.takeIf { it != name }.orEmpty(),
            )
        }
        if (preview.isNotEmpty()) latestToolPreview = preview
    }

    return LiveStepsActivitySummary(
        searchCount = searchCount,
        toolCount = toolCount,
        latestToolName = latestToolName,
        latestToolPreview = latestToolPreview,
    )
}

internal fun receiptFailed(full: String): Boolean {
    if (Regex("总结：失败").containsMatchIn(full)) return true
    if (Regex("(?:^|\n)失败：").containsMatchIn(full)) return true
    val exit = Regex("exit:\\s*(\\d+)").find(full) ?: return false
    return exit.groupValues[1] != "0"
}

internal fun appendLiveTraceTextStep(
    steps: List<TraceStep>,
    runningTitle: String,
    frozenTitle: String,
    text: String,
): List<TraceStep> {
    if (text.isBlank()) return steps
    val last = steps.lastOrNull()
    if (last?.title == runningTitle) {
        val body = last.body + text
        return steps.dropLast(1) + last.copy(body = body, summary = liveTextPreview(body))
    }
    val base = freezeLiveTraceTextSteps(steps, runningTitle, frozenTitle)
    return base + TraceStep(
        id = "$runningTitle-${base.size}",
        title = runningTitle,
        summary = liveTextPreview(text),
        body = text,
    )
}

internal fun freezeLiveTraceTextSteps(
    steps: List<TraceStep>,
    runningTitle: String,
    frozenTitle: String,
): List<TraceStep> = steps.map { step ->
    if (step.title == runningTitle) step.copy(title = frozenTitle) else step
}

internal fun startLiveToolTraceSteps(
    steps: List<TraceStep>,
    calls: List<ChatStreamToolCall>,
): List<TraceStep> {
    val base = freezeLiveTraceTextSteps(steps, "正在思考", "思考已完成")
        .let { freezeLiveTraceTextSteps(it, "正在回复", "回复片段") }
    val rows = calls.ifEmpty {
        listOf(ChatStreamToolCall(callId = "", name = "", detail = "正在处理", arguments = ""))
    }
    return base + rows.mapIndexed { index, call ->
        val title = call.detail.ifBlank { call.name }.ifBlank { "正在处理" }
        val body = call.name.ifBlank { title }.let { name ->
            if (call.arguments.isBlank()) name else "$name\n${call.arguments}"
        }
        val cleanName = call.name.trim()
        TraceStep(
            id = call.callId.ifBlank { "tool-${base.size + index}" },
            title = title,
            summary = call.name,
            body = body,
            toolName = cleanName,
            toolPreview = formatLiveToolPreview(cleanName, call.arguments, call.detail),
        )
    }
}

internal fun finishLiveToolTraceStep(
    steps: List<TraceStep>,
    callId: String,
    name: String,
    detail: String,
    output: String,
    ok: Boolean,
): List<TraceStep> {
    val title = detail.ifBlank { name }.ifBlank { "工具完成" }
    val index = steps.indexOfFirst { step ->
        (callId.isNotBlank() && step.id == callId) ||
            (callId.isBlank() && (step.summary == name || step.title == title))
    }
    if (index < 0) {
        val cleanName = name.trim()
        return steps + TraceStep(
            id = callId.ifBlank { "tool-${steps.size}" },
            title = title,
            summary = name,
            body = listOf(name, output).filter { it.isNotBlank() }.joinToString("\n"),
            failed = !ok || receiptFailed(output),
            toolName = cleanName,
            toolPreview = formatLiveToolPreview(cleanName, "", detail),
        )
    }
    val old = steps[index]
    val call = old.body.trim()
    val body = listOf(call, output.trim()).filter { it.isNotBlank() }.joinToString("\n")
    return steps.toMutableList().apply {
        set(
            index,
            old.copy(
                title = title,
                summary = name.ifBlank { old.summary },
                body = body,
                failed = !ok || receiptFailed(output),
                toolName = old.toolName.ifBlank { name.trim() },
                toolPreview = old.toolPreview.ifBlank { formatLiveToolPreview(name.trim(), "", detail) },
            ),
        )
    }
}

internal fun liveTextPreview(text: String): String =
    text.replace(Regex("\\s+"), " ").trim().take(48)

internal fun liveReplyText(steps: List<TraceStep>): String =
    steps
        .filter { it.title == "正在回复" || it.title == "回复片段" }
        .joinToString("\n\n") { it.body.trim() }
        .trim()

internal fun displayedExecutionSteps(steps: List<TraceStep>, newestFirst: Boolean): List<TraceStep> =
    if (newestFirst) steps.reversed() else steps

internal fun executionPanelSteps(
    journalRuns: List<List<TraceStep>>,
    completedSteps: List<TraceStep>,
): List<TraceStep> {
    if (completedSteps.isEmpty()) return journalRuns.flatten()

    val completedBodies = completedSteps
        .map { it.title to it.body }
        .toHashSet()
    val overlappingRun = journalRuns.indexOfFirst { run ->
        run.any { (it.title to it.body) in completedBodies }
    }

    return if (overlappingRun < 0) {
        journalRuns.flatten() + completedSteps
    } else {
        journalRuns
            .filterIndexed { index, _ -> index < overlappingRun }
            .flatten() + completedSteps + journalRuns
            .filterIndexed { index, _ -> index > overlappingRun }
            .flatten()
    }
}
