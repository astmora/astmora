package ai.astmora.workbench

import androidx.compose.runtime.Immutable

@Immutable
internal data class TraceStep(
    val id: String,
    val title: String,
    val summary: String,
    val body: String,
    val failed: Boolean = false,
)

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
        TraceStep(
            id = call.callId.ifBlank { "tool-${base.size + index}" },
            title = title,
            summary = call.name,
            body = body,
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
        return steps + TraceStep(
            id = callId.ifBlank { "tool-${steps.size}" },
            title = title,
            summary = name,
            body = listOf(name, output).filter { it.isNotBlank() }.joinToString("\n"),
            failed = !ok || receiptFailed(output),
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
