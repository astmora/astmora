package ai.astmora.workbench

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.EaseInOut
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.abs
import kotlinx.coroutines.delay
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import java.util.Calendar
import java.util.Date
import java.util.Locale
import kotlin.math.max
import kotlin.math.min

private const val PROCESS_RUN_PAGE = 12
private const val MAX_DIFF_LINES = 500
private const val MAX_CODE_LINES = 400
private const val MAX_LINE_CELLS = 250_000
private const val MAX_WORD_CELLS = 4_000

private val processJson = Json {
    ignoreUnknownKeys = true
    isLenient = true
}

@Immutable
internal data class ProcessRun(
    val id: String,
    val at: String,
    val cue: String,
    val steps: List<TraceStep>,
    val live: Boolean,
)

@Immutable
internal data class LatestProcessSpotlight(
    val run: ProcessRun,
    val step: TraceStep,
    val stepNumber: Int,
    val totalStepsInRun: Int,
    val isLive: Boolean,
)

@Immutable
internal data class ProcessFeedLayout(
    val latest: LatestProcessSpotlight?,
    val historyRuns: List<ProcessRun>,
    val hiddenHistoryRuns: Int,
)

internal fun resolveSpotlightBodyHeightDp(availableHeightDp: Float): Int =
    if (availableHeightDp in 1f..359.9f) 124 else 188

internal fun buildProcessFeedLayout(
    runs: List<ProcessRun>,
    runWindow: Int = PROCESS_RUN_PAGE,
): ProcessFeedLayout {
    val nonEmpty = runs.filter { it.steps.isNotEmpty() }
    if (nonEmpty.isEmpty()) {
        return ProcessFeedLayout(latest = null, historyRuns = emptyList(), hiddenHistoryRuns = 0)
    }
    val newestRun = nonEmpty.last()
    val newestStep = newestRun.steps.last()
    val spotlight = LatestProcessSpotlight(
        run = newestRun,
        step = newestStep,
        stepNumber = newestRun.steps.size,
        totalStepsInRun = newestRun.steps.size,
        isLive = newestRun.live,
    )
    val allHistory = mutableListOf<ProcessRun>()
    val remainderSteps = newestRun.steps.dropLast(1).asReversed()
    if (remainderSteps.isNotEmpty()) {
        allHistory += newestRun.copy(
            id = "${newestRun.id}:history",
            steps = remainderSteps,
            live = false,
        )
    }
    nonEmpty.dropLast(1).asReversed().forEach { earlier ->
        allHistory += earlier.copy(
            steps = earlier.steps.asReversed(),
            live = false,
        )
    }
    val safeWindow = runWindow.coerceAtLeast(1)
    val shown = allHistory.take(safeWindow)
    val hidden = (allHistory.size - shown.size).coerceAtLeast(0)
    return ProcessFeedLayout(
        latest = spotlight,
        historyRuns = shown,
        hiddenHistoryRuns = hidden,
    )
}

@Immutable
internal data class DiffSegment(
    val text: String,
    val changed: Boolean,
)

internal enum class DiffLineType {
    Add,
    Remove,
    Context,
    Header,
}

@Immutable
internal data class DiffLine(
    val type: DiffLineType,
    val content: String,
    val segments: List<DiffSegment> = emptyList(),
)

internal sealed interface ReceiptPiece {
    data class Text(val text: String) : ReceiptPiece
    data class Code(val path: String, val language: String, val code: String, val hidden: Int = 0) : ReceiptPiece
    data class Diff(val path: String, val lines: List<DiffLine>) : ReceiptPiece
}

internal fun isThinkingTitle(title: String): Boolean {
    val name = title.trim().lowercase(Locale.ROOT)
    return name == "正在思考" || name == "思考已完成" || name == "思考" || name == "thinking" || name.startsWith("think")
}

internal fun isReplyStepTitle(title: String): Boolean {
    val name = title.trim()
    return name == "正在回复" || name == "回复片段"
}

internal fun cleanProcessSteps(steps: List<TraceStep>, activeRun: Boolean): List<TraceStep> {
    if (steps.isEmpty()) return emptyList()
    val hasReply = steps.any { isReplyStepTitle(it.title) }
    val out = ArrayList<TraceStep>(steps.size)
    steps.forEach { step ->
        if (isReplyStepTitle(step.title)) return@forEach
        val normalized = if (hasReply && step.title == "正在思考") {
            step.copy(title = "思考已完成")
        } else {
            step
        }
        val activeThinkingPlaceholder =
            isThinkingTitle(normalized.title) &&
                (!activeRun || normalized.title != "正在思考") &&
                normalized.body.isBlank()
        if (!activeThinkingPlaceholder) {
            out += normalized
        }
    }
    return out
}

private fun sameProcessStep(left: TraceStep, right: TraceStep): Boolean {
    if (left.id.isNotBlank() && right.id.isNotBlank() && left.id == right.id) {
        return true
    }
    return left.title == right.title && left.summary == right.summary && left.body == right.body
}

internal fun mergeRunSteps(journal: List<TraceStep>, extra: List<TraceStep>): List<TraceStep> {
    if (journal.isEmpty()) return extra
    if (extra.isEmpty()) return journal
    val hasNonThinking = extra.any { !isThinkingTitle(it.title) }
    if (!hasNonThinking) {
        val active = extra.filter { it.title == "正在思考" }
        val done = extra.filter { it.title != "正在思考" }
        return done + journal + active
    }
    val missingJournal = journal.filter { step -> extra.none { sameProcessStep(step, it) } }
    return missingJournal + extra
}

internal fun collectProcessRuns(
    transcript: List<ThreadLine>,
    completedSteps: List<TraceStep>,
    liveSteps: List<TraceStep>,
    sending: Boolean,
    pending: String,
    fallbackSteps: List<TraceStep> = emptyList(),
): List<ProcessRun> {
    val runs = mutableListOf<ProcessRun>()
    var currentCue = ""
    var currentTurnSteps = mutableListOf<TraceStep>()
    var currentTurnId = ""
    var currentTurnAt = ""
    var lastMineIndex = -1

    fun flushTurnRun() {
        if (currentTurnSteps.isNotEmpty()) {
            runs += ProcessRun(
                id = currentTurnId.ifBlank { "run-${runs.size}" },
                at = currentTurnAt,
                cue = currentCue,
                steps = cleanProcessSteps(currentTurnSteps, activeRun = false),
                live = false,
            )
            currentTurnSteps = mutableListOf()
            currentTurnId = ""
            currentTurnAt = ""
        }
    }

    transcript.forEachIndexed { index, line ->
        if (line.side == MessageSide.Mine) {
            flushTurnRun()
            currentCue = plainText(line.text).take(72)
            lastMineIndex = index
            return@forEachIndexed
        }
        val cleaned = cleanProcessSteps(line.steps, activeRun = false)
        if (cleaned.isNotEmpty()) {
            currentTurnSteps.addAll(cleaned)
            if (line.id.isNotBlank()) currentTurnId = line.id
            if (line.at.isNotBlank()) currentTurnAt = line.at
        }
        if (line.side == MessageSide.Theirs) {
            flushTurnRun()
        }
    }
    flushTurnRun()

    val tailOpenTurn = lastMineIndex >= 0 &&
        transcript.drop(lastMineIndex + 1).none { it.side == MessageSide.Theirs }

    if (!sending) {
        val cleanedCompleted = cleanProcessSteps(completedSteps, activeRun = false)
        if (cleanedCompleted.isNotEmpty()) {
            val nonThinking = cleanedCompleted.filter { !isThinkingTitle(it.title) }
            val matchIndex = if (nonThinking.isNotEmpty()) {
                runs.indexOfLast { run ->
                    run.steps.any { existing -> nonThinking.any { sameProcessStep(existing, it) } }
                }
            } else {
                runs.lastIndex
            }
            if (matchIndex >= 0) {
                val target = runs[matchIndex]
                runs[matchIndex] = target.copy(
                    steps = mergeRunSteps(target.steps, cleanedCompleted),
                )
            } else {
                runs += ProcessRun(
                    id = "completed-${runs.size}",
                    at = "",
                    cue = if (runs.isEmpty()) currentCue else "",
                    steps = cleanedCompleted,
                    live = false,
                )
            }
        }
    } else {
        val cleanedLive = cleanProcessSteps(liveSteps, activeRun = true)
        var openPartialSteps = emptyList<TraceStep>()
        var openCue = plainText(pending).take(72)
        if (pending.isBlank() && tailOpenTurn) {
            openCue = currentCue
            val lastRun = runs.lastOrNull()
            if (lastRun != null && (lastRun.id.startsWith("tools-") || lastRun.id == "tools-tail")) {
                openPartialSteps = lastRun.steps
                runs.removeAt(runs.lastIndex)
            }
        } else if (pending.isBlank()) {
            val lastRun = runs.lastOrNull()
            if (lastRun != null && lastRun.id == "tools-tail") {
                openPartialSteps = lastRun.steps
                runs.removeAt(runs.lastIndex)
            }
        }
        val mergedLive = mergeRunSteps(openPartialSteps, cleanedLive)
        val liveDisplaySteps = if (mergedLive.isNotEmpty()) {
            mergedLive
        } else {
            listOf(TraceStep(id = "live-wait", title = "正在思考", summary = "", body = ""))
        }
        val liveKey = if (pending.isNotBlank()) {
            "live:pending:${openCue}"
        } else if (tailOpenTurn) {
            "live:${transcript[lastMineIndex].id.ifBlank { openCue }}"
        } else {
            "live:active"
        }
        runs += ProcessRun(
            id = liveKey,
            at = "",
            cue = openCue,
            steps = liveDisplaySteps,
            live = true,
        )
    }

    val nonEmptyRuns = runs.filter { it.steps.isNotEmpty() }.toMutableList()
    if (nonEmptyRuns.isEmpty()) {
        val fallback = cleanProcessSteps(fallbackSteps, activeRun = sending)
        if (fallback.isNotEmpty()) {
            nonEmptyRuns += ProcessRun(
                id = "fallback",
                at = "",
                cue = currentCue,
                steps = fallback,
                live = sending,
            )
        }
    }
    return nonEmptyRuns
}

private val SEGMENT_RULES: List<Pair<Regex, String>> = listOf(
    Regex("^删除定时\\s*(.*)$") to "schedule remove $1",
    Regex("^列出定时\\s*(.*)$") to "schedule list $1",
    Regex("^(?:已写入|写入)\\s*(.*)$") to "write $1",
    Regex("^(?:已读取|读取)\\s*(.*)$") to "read $1",
    Regex("^(?:已编辑|编辑|修改)\\s*(.*)$") to "edit $1",
    Regex("^(?:已执行|执行|终端)\\s*(.*)$") to "$1",
    Regex("^搜索\\s*(.*)$") to "search $1",
    Regex("^列出\\s*(.*)$") to "list $1",
    Regex("^定时\\s*(.*)$") to "schedule $1",
    Regex("^开分支\\s*(.*)$") to "fork $1",
    Regex("^移除\\s*(.*)$") to "remove $1",
    Regex("^通知\\s*(.*)$") to "notify $1",
    Regex("^增加\\s*(.*)$") to "add $1",
    Regex("^设置\\s*(.*)$") to "set $1",
    Regex("^送到\\s*(.*)$") to "send $1",
    Regex("^(?:正在处理|处理了一步|工具完成)\\s*(.*)$") to "$1",
)

private fun translateSegment(segment: String): String {
    val trimmed = segment.trim()
    for ((pattern, replacement) in SEGMENT_RULES) {
        if (pattern.containsMatchIn(trimmed)) {
            return trimmed.replace(pattern, replacement).replace(Regex("\\s+"), " ").trim()
        }
    }
    return trimmed
}

internal fun activityCommandsForStep(step: TraceStep): List<String> {
    val title = step.title.trim()
    val summary = step.summary.trim()
    val partsList = if (summary.isBlank() || summary.equals(title, ignoreCase = true)) {
        listOf(title)
    } else {
        listOf(title, summary)
    }
    val raw = partsList.filter { it.isNotBlank() }.joinToString(" ").replace(Regex("\\s+"), " ").trim()
    val segments = raw.split('→').map { it.trim() }.filter { it.isNotBlank() }
    val lines = (if (segments.isNotEmpty()) segments else listOf("")).map { segment ->
        val translated = translateSegment(segment)
        when {
            translated.isNotBlank() -> translated
            step.failed -> "failed"
            else -> ""
        }
    }
    return if (lines.isNotEmpty()) lines else listOf(if (step.failed) "failed" else "")
}

private fun splitIntoLines(text: String): List<String> {
    if (text.isEmpty()) return emptyList()
    return text.replace("\r\n", "\n").split('\n')
}

private fun splitIntoWords(text: String): List<String> {
    val result = mutableListOf<String>()
    val current = StringBuilder()
    var inWord = false
    for (ch in text) {
        val wordChar = ch.isLetterOrDigit() || ch == '_'
        if (wordChar) {
            if (!inWord && current.isNotEmpty()) {
                result += current.toString()
                current.setLength(0)
            }
            inWord = true
            current.append(ch)
        } else {
            if (inWord && current.isNotEmpty()) {
                result += current.toString()
                current.setLength(0)
            }
            inWord = false
            current.append(ch)
        }
    }
    if (current.isNotEmpty()) result += current.toString()
    return result
}

private fun computeWordLevelDiff(oldLine: String, newLine: String): Pair<List<DiffSegment>, List<DiffSegment>> {
    val oldWords = splitIntoWords(oldLine)
    val newWords = splitIntoWords(newLine)
    val m = oldWords.size
    val n = newWords.size
    if (m * n > MAX_WORD_CELLS) {
        val changed = oldLine != newLine
        val oldSegs = if (oldLine.isNotEmpty()) listOf(DiffSegment(oldLine, changed)) else emptyList()
        val newSegs = if (newLine.isNotEmpty()) listOf(DiffSegment(newLine, changed)) else emptyList()
        return oldSegs to newSegs
    }
    val dp = Array(m + 1) { IntArray(n + 1) }
    for (i in m - 1 downTo 0) {
        for (j in n - 1 downTo 0) {
            dp[i][j] = if (oldWords[i] == newWords[j]) {
                dp[i + 1][j + 1] + 1
            } else {
                max(dp[i + 1][j], dp[i][j + 1])
            }
        }
    }
    val oldInLcs = BooleanArray(m)
    val newInLcs = BooleanArray(n)
    var i = 0
    var j = 0
    while (i < m && j < n) {
        if (oldWords[i] == newWords[j]) {
            oldInLcs[i] = true
            newInLcs[j] = true
            i += 1
            j += 1
        } else if (dp[i + 1][j] >= dp[i][j + 1]) {
            i += 1
        } else {
            j += 1
        }
    }

    fun buildSegments(words: List<String>, inLcs: BooleanArray): List<DiffSegment> {
        if (words.isEmpty()) return emptyList()
        val out = mutableListOf<DiffSegment>()
        val buf = StringBuilder()
        var currentChanged: Boolean? = null
        for (idx in words.indices) {
            val changed = !inLcs[idx]
            if (currentChanged == null) {
                buf.append(words[idx])
                currentChanged = changed
            } else if (changed == currentChanged) {
                buf.append(words[idx])
            } else {
                out += DiffSegment(buf.toString(), currentChanged)
                buf.setLength(0)
                buf.append(words[idx])
                currentChanged = changed
            }
        }
        if (buf.isNotEmpty()) {
            out += DiffSegment(buf.toString(), currentChanged ?: false)
        }
        return out
    }

    return buildSegments(oldWords, oldInLcs) to buildSegments(newWords, newInLcs)
}

internal fun diffLineCode(line: DiffLine): String {
    return when (line.type) {
        DiffLineType.Add -> if (line.content.startsWith('+')) line.content.substring(1) else line.content
        DiffLineType.Remove -> if (line.content.startsWith('-')) line.content.substring(1) else line.content
        DiffLineType.Context -> if (line.content.startsWith(' ')) line.content.substring(1) else line.content
        DiffLineType.Header -> line.content
    }
}

internal fun attachWordDiff(lines: List<DiffLine>): List<DiffLine> {
    if (lines.isEmpty()) return emptyList()
    val copy = lines.toMutableList()
    var idx = 0
    while (idx < copy.size - 1) {
        val curr = copy[idx]
        val next = copy[idx + 1]
        if (curr.type == DiffLineType.Remove && next.type == DiffLineType.Add && curr.segments.isEmpty() && next.segments.isEmpty()) {
            val (oldSegs, newSegs) = computeWordLevelDiff(diffLineCode(curr), diffLineCode(next))
            copy[idx] = curr.copy(segments = oldSegs)
            copy[idx + 1] = next.copy(segments = newSegs)
        }
        idx += 1
    }
    return copy
}

private fun capDiff(lines: List<DiffLine>): List<DiffLine> {
    if (lines.size <= MAX_DIFF_LINES) return lines
    return lines.take(MAX_DIFF_LINES) + DiffLine(
        type = DiffLineType.Header,
        content = "… ${lines.size - MAX_DIFF_LINES} more lines",
    )
}

internal fun buildLineDiff(originalText: String, updatedText: String): List<DiffLine> {
    val originalLines = splitIntoLines(originalText)
    val updatedLines = splitIntoLines(updatedText)
    if (originalLines.isEmpty() && updatedLines.isEmpty()) return emptyList()
    val m = originalLines.size
    val n = updatedLines.size
    val diff = mutableListOf<DiffLine>()
    if (m * n > MAX_LINE_CELLS) {
        originalLines.forEach { diff += DiffLine(DiffLineType.Remove, "-$it") }
        updatedLines.forEach { diff += DiffLine(DiffLineType.Add, "+$it") }
        return capDiff(attachWordDiff(diff))
    }
    val dp = Array(m + 1) { IntArray(n + 1) }
    for (i in m - 1 downTo 0) {
        for (j in n - 1 downTo 0) {
            dp[i][j] = if (originalLines[i] == updatedLines[j]) {
                dp[i + 1][j + 1] + 1
            } else {
                max(dp[i + 1][j], dp[i][j + 1])
            }
        }
    }
    var i = 0
    var j = 0
    while (i < m && j < n) {
        if (originalLines[i] == updatedLines[j]) {
            diff += DiffLine(DiffLineType.Context, " ${originalLines[i]}")
            i += 1
            j += 1
        } else if (dp[i + 1][j] >= dp[i][j + 1]) {
            diff += DiffLine(DiffLineType.Remove, "-${originalLines[i]}")
            i += 1
        } else {
            diff += DiffLine(DiffLineType.Add, "+${updatedLines[j]}")
            j += 1
        }
    }
    while (i < m) {
        diff += DiffLine(DiffLineType.Remove, "-${originalLines[i]}")
        i += 1
    }
    while (j < n) {
        diff += DiffLine(DiffLineType.Add, "+${updatedLines[j]}")
        j += 1
    }
    return capDiff(attachWordDiff(diff))
}

private val HUNK_REGEX = Regex("^@@ -\\d+(?:,\\d+)? \\+\\d+(?:,\\d+)? @@")
private val GIT_HEADER_REGEX = Regex("^diff --git (.+?) (.+)$")

private fun cleanGitPath(path: String): String {
    val trimmed = path.trim().trim('"')
    if (trimmed.isEmpty() || trimmed == "/dev/null") return ""
    return trimmed.removePrefix("a/").removePrefix("b/")
}

private fun isHunk(line: String): Boolean = HUNK_REGEX.containsMatchIn(line)

private fun isDiffMeta(line: String): Boolean {
    return line.startsWith("diff --git ") ||
        line.startsWith("index ") ||
        line.startsWith("--- ") ||
        line.startsWith("+++ ") ||
        line.startsWith("old mode ") ||
        line.startsWith("new mode ") ||
        line.startsWith("deleted file mode ") ||
        line.startsWith("new file mode ") ||
        line.startsWith("similarity index ") ||
        line.startsWith("rename ") ||
        line.startsWith("copy ") ||
        line.startsWith("Binary files ")
}

private fun isDiffContinuation(line: String): Boolean {
    if (line == "--- stdout" || line == "--- stderr") return false
    if (isDiffMeta(line) || isHunk(line)) return true
    if (line.startsWith('\\')) return true
    return line.startsWith('+') || line.startsWith('-') || line.startsWith(' ')
}

private fun classifyDiffLine(line: String): DiffLine? {
    if (line.isEmpty()) return DiffLine(DiffLineType.Context, " ")
    if (isHunk(line) || line.startsWith('\\')) return DiffLine(DiffLineType.Header, line)
    if (isDiffMeta(line)) return null
    return when {
        line.startsWith('+') -> DiffLine(DiffLineType.Add, line)
        line.startsWith('-') -> DiffLine(DiffLineType.Remove, line)
        line.startsWith(' ') -> DiffLine(DiffLineType.Context, line)
        else -> DiffLine(DiffLineType.Context, " $line")
    }
}

internal fun parseUnifiedFiles(diffText: String): List<Pair<String, List<DiffLine>>> {
    data class RawFile(var path: String, val raw: MutableList<String>)
    val rows = splitIntoLines(diffText)
    val files = mutableListOf<RawFile>()
    var current: RawFile? = null

    fun ensure(): RawFile {
        val existing = current
        if (existing != null) return existing
        val created = RawFile("", mutableListOf())
        files += created
        current = created
        return created
    }

    for (line in rows) {
        if (line.startsWith("diff --git ")) {
            val match = GIT_HEADER_REGEX.find(line)
            val path = if (match != null) cleanGitPath(match.groupValues[2]) else ""
            val created = RawFile(path, mutableListOf())
            files += created
            current = created
            continue
        }
        if (line.startsWith("+++ ")) {
            val file = ensure()
            val next = cleanGitPath(line.substring(4))
            if (next.isNotEmpty()) file.path = next
            continue
        }
        if (line.startsWith("--- ")) {
            val file = ensure()
            if (file.path.isEmpty()) {
                val next = cleanGitPath(line.substring(4))
                if (next.isNotEmpty()) file.path = next
            }
            continue
        }
        if (classifyDiffLine(line) != null) {
            ensure().raw += line
        }
    }

    return files.mapNotNull { file ->
        val classified = file.raw.mapNotNull(::classifyDiffLine)
        val hasChange = classified.any {
            it.type == DiffLineType.Add || it.type == DiffLineType.Remove || it.type == DiffLineType.Header
        }
        if (!hasChange) null else file.path to capDiff(attachWordDiff(classified))
    }
}

private data class ScannedJson(
    val element: JsonElement,
    val endIndex: Int,
)

private fun scanJsonValue(text: String): ScannedJson? {
    val start = text.indexOfFirst { !it.isWhitespace() }
    if (start < 0) return null
    val open = text[start]
    if (open != '{' && open != '[') return null
    var depth = 0
    var inString = false
    var escaped = false
    for (i in start until text.length) {
        val ch = text[i]
        if (inString) {
            if (escaped) {
                escaped = false
            } else if (ch == '\\') {
                escaped = true
            } else if (ch == '"') {
                inString = false
            }
            continue
        }
        when (ch) {
            '"' -> inString = true
            '{', '[' -> depth += 1
            '}', ']' -> {
                depth -= 1
                if (depth == 0) {
                    val slice = text.substring(start, i + 1)
                    val parsed = runCatching { processJson.parseToJsonElement(slice) }.getOrNull() ?: return null
                    return ScannedJson(parsed, i + 1)
                }
            }
        }
    }
    return null
}

private data class ToolSplit(
    val name: String,
    val args: JsonElement,
    val jsonText: String,
    val result: String,
)

private val TOOL_NAME_REGEX = Regex("^[\\w.:-]{1,80}$")

private fun splitToolBody(body: String): ToolSplit? {
    val nl = body.indexOf('\n')
    if (nl <= 0) return null
    val name = body.substring(0, nl).trim()
    if (!TOOL_NAME_REGEX.matches(name)) return null
    val rest = body.substring(nl + 1)
    val scanned = scanJsonValue(rest) ?: return null
    val result = rest.substring(scanned.endIndex).replace(Regex("^\r?\n"), "")
    return ToolSplit(
        name = name,
        args = scanned.element,
        jsonText = rest.substring(0, scanned.endIndex).trim(),
        result = result,
    )
}

private data class RunNode(
    val id: String,
    val name: String,
    val arguments: JsonElement,
)

private fun JsonElement?.asStrOrNull(): String? = (this as? JsonPrimitive)?.takeIf { it.isString }?.contentOrNull

private fun runNodes(args: JsonElement): List<RunNode>? {
    val row = args as? JsonObject ?: return null
    val arr = row["nodes"] as? JsonArray ?: return null
    if (arr.isEmpty()) return null
    val nodes = mutableListOf<RunNode>()
    for (item in arr) {
        val node = item as? JsonObject ?: return null
        val id = node["id"].asStrOrNull().orEmpty()
        val name = node["name"].asStrOrNull().orEmpty()
        if (id.isEmpty() || name.isEmpty()) return null
        nodes += RunNode(id = id, name = name, arguments = node["arguments"] ?: JsonObject(emptyMap()))
    }
    return nodes
}

private fun splitRunSections(result: String, nodes: List<RunNode>): Pair<String, List<String>>? {
    val lines = result.split('\n')
    val bodies = mutableListOf<String>()
    var cursor = 0
    var prelude = ""
    for (index in nodes.indices) {
        val node = nodes[index]
        var found = -1
        for (line in cursor until lines.size - 1) {
            if (lines[line] == node.id && lines[line + 1] == node.name) {
                found = line
                break
            }
        }
        if (found < 0) return null
        if (index == 0) prelude = lines.subList(cursor, found).joinToString("\n")
        val next = nodes.getOrNull(index + 1)
        var end = lines.size
        if (next != null) {
            for (line in found + 2 until lines.size - 1) {
                if (lines[line] == next.id && lines[line + 1] == next.name) {
                    end = line
                    break
                }
            }
        }
        bodies += lines.subList(found + 2, end).joinToString("\n")
        cursor = end
    }
    return prelude to bodies
}

internal fun languageFromPath(path: String): String {
    val ext = path.substringAfterLast('.', "").lowercase(Locale.ROOT)
    return when (ext) {
        "kt", "kts" -> "kotlin"
        "rs" -> "rust"
        "ts", "tsx" -> "ts"
        "js", "jsx", "mjs", "cjs" -> "js"
        "py" -> "python"
        "json" -> "json"
        "java" -> "java"
        "xml", "html", "htm" -> "xml"
        "sh", "bash", "zsh" -> "sh"
        "md", "markdown" -> "markdown"
        "css", "scss" -> "css"
        "sql" -> "sql"
        "yaml", "yml" -> "yaml"
        "toml" -> "toml"
        else -> ""
    }
}

private fun codePiece(path: String, code: String, language: String = languageFromPath(path)): ReceiptPiece.Code? {
    val normalized = code.trimEnd('\n')
    if (normalized.isBlank()) return null
    val lines = normalized.split('\n')
    return if (lines.size <= MAX_CODE_LINES) {
        ReceiptPiece.Code(path = path, language = language, code = normalized, hidden = 0)
    } else {
        ReceiptPiece.Code(
            path = path,
            language = language,
            code = lines.take(MAX_CODE_LINES).joinToString("\n"),
            hidden = lines.size - MAX_CODE_LINES,
        )
    }
}

private fun diffPiece(path: String, lines: List<DiffLine>): ReceiptPiece.Diff? {
    if (lines.isEmpty()) return null
    return ReceiptPiece.Diff(path = path, lines = lines)
}

private fun textPiece(text: String): ReceiptPiece.Text? {
    if (text.isBlank()) return null
    return ReceiptPiece.Text(text = text.trimEnd('\n'))
}

private fun looksLikeDiffStart(line: String, lines: List<String>, index: Int): Boolean {
    if (line.startsWith("diff --git ")) return true
    if (!isHunk(line)) return false
    val upper = min(lines.size, index + 8)
    for (next in index + 1 until upper) {
        val row = lines[next]
        if (row.isEmpty()) continue
        return row.startsWith('+') || row.startsWith('-') || row.startsWith(' ') || isHunk(row)
    }
    return false
}

private val FENCE_REGEX = Regex("^```([\\w.+#-]*)\\s*$")

private fun decorateReceiptText(text: String): List<ReceiptPiece> {
    if (text.isBlank()) return emptyList()
    val lines = text.split('\n')
    val pieces = mutableListOf<ReceiptPiece>()
    val buf = mutableListOf<String>()

    fun flush() {
        val piece = textPiece(buf.joinToString("\n"))
        buf.clear()
        if (piece != null) pieces += piece
    }

    var i = 0
    while (i < lines.size) {
        val line = lines[i]
        val fence = FENCE_REGEX.find(line)
        if (fence != null) {
            flush()
            val code = mutableListOf<String>()
            i += 1
            while (i < lines.size && !lines[i].startsWith("```")) {
                code += lines[i]
                i += 1
            }
            codePiece(path = "", code = code.joinToString("\n"), language = fence.groupValues[1])?.let {
                pieces += it
            }
            i += 1
            continue
        }
        if (looksLikeDiffStart(line, lines, i)) {
            flush()
            val block = mutableListOf<String>()
            while (i < lines.size) {
                val current = lines[i]
                if (block.isNotEmpty() && current.isEmpty()) {
                    val next = lines.getOrNull(i + 1).orEmpty()
                    if (!isDiffContinuation(next)) break
                }
                if (block.isNotEmpty() && !isDiffContinuation(current)) break
                block += current
                i += 1
            }
            val blockText = block.joinToString("\n")
            val files = parseUnifiedFiles(blockText)
            if (files.isEmpty()) {
                textPiece(blockText)?.let { pieces += it }
            } else {
                files.forEach { (path, diffLines) ->
                    diffPiece(path, diffLines)?.let { pieces += it }
                }
            }
            continue
        }
        buf += line
        i += 1
    }
    flush()
    return pieces
}

private data class EditPair(
    val path: String,
    val oldText: String,
    val newText: String,
)

private fun editPair(args: JsonElement): EditPair? {
    val row = args as? JsonObject ?: return null
    val oldText = row["old_string"].asStrOrNull() ?: return null
    val newText = row["new_string"].asStrOrNull() ?: return null
    val path = row["path"].asStrOrNull().orEmpty()
    return EditPair(path = path, oldText = oldText, newText = newText)
}

private val BINARY_REGEX = Regex(" is binary, \\d+ bytes$")
private val TRUNCATED_REGEX = Regex("^\\[truncated, file is \\d+ bytes]\\n")

private fun piecesForCall(
    name: String,
    args: JsonElement,
    result: String,
    jsonText: String,
): List<ReceiptPiece> {
    val row = args as? JsonObject
    val path = row?.get("path").asStrOrNull().orEmpty()
    val edit = if (name == "edit" || name == "system_edit_file" || name != "system_run") {
        editPair(args)
    } else {
        null
    }
    if (edit != null) {
        return buildList {
            diffPiece(edit.path, buildLineDiff(edit.oldText, edit.newText))?.let(::add)
            addAll(decorateReceiptText(result))
        }
    }
    if (name == "write" || name == "system_write_file") {
        val content = row?.get("content").asStrOrNull()
        if (content != null) {
            return buildList {
                codePiece(path = path, code = content)?.let(::add)
                addAll(decorateReceiptText(result))
            }
        }
    }
    if (name == "read" || name == "read_temp" || name == "system_read_file" || name == "system_read_temp") {
        val binary = result.trim()
        if (BINARY_REGEX.containsMatchIn(binary)) {
            return listOfNotNull(textPiece(binary))
        }
        val match = TRUNCATED_REGEX.find(result)
        val note = match?.value?.trim().orEmpty()
        val code = if (match != null) result.substring(match.value.length) else result
        return buildList {
            textPiece(note)?.let(::add)
            codePiece(path = path, code = code)?.let(::add)
        }
    }
    if (name == "shell" || name == "system_terminal") {
        val command = row?.get("command").asStrOrNull().orEmpty()
        return buildList {
            if (command.isNotEmpty()) {
                textPiece("$ $command")?.let(::add)
            }
            addAll(decorateReceiptText(result))
        }
    }
    return buildList {
        if (jsonText.isNotBlank()) {
            codePiece(path = "", code = jsonText, language = "json")?.let(::add)
        }
        addAll(decorateReceiptText(result))
    }
}

internal fun receiptPieces(body: String): List<ReceiptPiece> {
    if (body.isBlank()) return emptyList()
    val split = splitToolBody(body)
    if (split == null) {
        val decorated = decorateReceiptText(body)
        return if (decorated.isNotEmpty()) decorated else listOfNotNull(textPiece(body))
    }
    if (split.name == "system_run") {
        val nodes = runNodes(split.args)
        val sections = if (nodes != null) splitRunSections(split.result, nodes) else null
        if (nodes != null && sections != null) {
            val out = mutableListOf<ReceiptPiece>()
            textPiece(sections.first)?.let { out += it }
            nodes.forEachIndexed { index, node ->
                out += piecesForCall(
                    name = node.name,
                    args = node.arguments,
                    result = sections.second.getOrElse(index) { "" },
                    jsonText = "",
                )
            }
            if (out.isNotEmpty()) return out
        }
    }
    val pieces = piecesForCall(split.name, split.args, split.result, split.jsonText)
    return if (pieces.isNotEmpty()) pieces else listOfNotNull(textPiece(body))
}

internal fun executionStamp(iso: String): String {
    val date = parseIso(iso) ?: return ""
    val time = clock(date)
    val now = Date()
    if (sameDay(date, now)) return time
    val yesterday = Calendar.getInstance().apply {
        this.time = now
        add(Calendar.DATE, -1)
    }
    if (sameDay(date, yesterday.time)) return "昨天 $time"
    val cal = Calendar.getInstance().apply { this.time = date }
    return "${cal.get(Calendar.MONTH) + 1}月${cal.get(Calendar.DAY_OF_MONTH)}日"
}

internal fun computeProcessDrawerProgress(
    currentPage: Int,
    currentPageOffsetFraction: Float,
): Float = (currentPage + currentPageOffsetFraction).coerceIn(0f, 1f)

internal fun computeProcessDrawerScrimAlpha(progress: Float): Float =
    progress.coerceIn(0f, 1f) * 0.24f

internal fun isProcessDrawerInteractiveOpen(
    currentPage: Int,
    targetPage: Int,
): Boolean = currentPage == 1 || targetPage == 1

internal fun shouldDismissImeForProcessSwipe(
    isScrolling: Boolean,
    currentPage: Int,
    offsetFraction: Float,
): Boolean = isScrolling && currentPage == 0 && offsetFraction > 0.03f

@Composable
internal fun ExecutionProcessPanel(
    runs: List<ProcessRun>,
    sending: Boolean,
    onClose: (() -> Unit)?,
    drawerMode: Boolean,
    modifier: Modifier = Modifier,
    hasBrowserActivity: Boolean = false,
    onOpenBrowser: (() -> Unit)? = null,
    headerContent: (@Composable () -> Unit)? = null,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val liveRun = sending || runs.any { it.live }
    var collapseVersion by remember { mutableIntStateOf(0) }
    var hasExpandedSteps by remember { mutableStateOf(false) }

    Column(
        modifier = modifier
            .background(colors.background)
            .statusBarsPadding()
            .navigationBarsPadding()
            .drawBehind {
                val stroke = 1.dp.toPx()
                drawLine(
                    color = colors.border,
                    start = Offset(stroke / 2f, 0f),
                    end = Offset(stroke / 2f, size.height),
                    strokeWidth = stroke,
                )
            },
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier
                .fillMaxWidth()
                .height(56.dp)
                .padding(horizontal = if (drawerMode) 12.dp else 8.dp),
        ) {
            if (drawerMode && onClose != null) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(34.dp)
                        .clip(CircleShape)
                        .background(colors.muted.copy(alpha = 0.65f))
                        .bouncyClickable(pressedScale = 0.90f) {
                            haptics.tick()
                            onClose()
                        },
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_chevron_left),
                        contentDescription = "返回聊天",
                        tint = colors.foreground,
                        modifier = Modifier.size(18.dp),
                    )
                }
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = if (drawerMode) {
                    Modifier
                } else {
                    Modifier
                        .height(28.dp)
                        .clip(RoundedCornerShape(6.dp))
                        .background(colors.muted)
                        .padding(horizontal = 8.dp)
                },
            ) {
                if (liveRun) {
                    CircularProgressIndicator(
                        color = colors.statusRunning,
                        strokeWidth = 1.6.dp,
                        modifier = Modifier.size(if (drawerMode) 15.dp else 13.5.dp),
                    )
                } else {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_list_tree),
                        contentDescription = null,
                        tint = if (drawerMode) colors.brandBright else colors.foreground,
                        modifier = Modifier.size(if (drawerMode) 15.dp else 13.5.dp),
                    )
                }
                Text(
                    text = "执行过程",
                    color = colors.foreground,
                    fontSize = if (drawerMode) 15.sp else 12.5.sp,
                    fontWeight = if (drawerMode) FontWeight.Medium else FontWeight.Normal,
                )
                if (runs.size > 1) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .clip(RoundedCornerShape(if (drawerMode) 999.dp else 4.dp))
                            .background(if (drawerMode) colors.muted else colors.background.copy(alpha = 0.75f))
                            .padding(horizontal = if (drawerMode) 6.dp else 4.dp, vertical = 1.dp),
                    ) {
                        Text(
                            text = "${runs.size}",
                            color = colors.mutedForeground,
                            fontSize = if (drawerMode) 11.sp else 10.sp,
                            lineHeight = 13.sp,
                            fontFamily = FontFamily.Monospace,
                        )
                    }
                }
            }
            Spacer(modifier = Modifier.weight(1f))
            if (hasExpandedSteps) {
                Text(
                    text = if (drawerMode) "收起" else "全部收起",
                    color = colors.mutedForeground,
                    fontSize = 11.sp,
                    modifier = Modifier
                        .clip(RoundedCornerShape(6.dp))
                        .background(colors.muted.copy(alpha = 0.65f))
                        .bouncyClickable(pressedScale = 0.92f) {
                            haptics.tick()
                            collapseVersion += 1
                        }
                        .padding(horizontal = 7.dp, vertical = 3.dp),
                )
            }
            if (liveRun) {
                LiveShimmerLabel(
                    text = "运行中",
                    color = colors.statusRunning,
                    shimmerColor = Color.White.copy(alpha = 0.9f),
                    fontSize = 11.sp,
                )
            }
            if (onOpenBrowser != null) {
                if (drawerMode) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                        modifier = Modifier
                            .height(32.dp)
                            .clip(RoundedCornerShape(999.dp))
                            .background(
                                if (hasBrowserActivity) colors.brand.copy(alpha = 0.16f)
                                else colors.muted.copy(alpha = 0.65f),
                            )
                            .bouncyClickable(pressedScale = 0.92f) {
                                haptics.tick()
                                onOpenBrowser()
                            }
                            .padding(horizontal = 10.dp),
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_globe),
                            contentDescription = "打开工作台浏览器",
                            tint = if (hasBrowserActivity) colors.brandBright else colors.foreground,
                            modifier = Modifier.size(14.dp),
                        )
                        Text(
                            text = "浏览器",
                            color = if (hasBrowserActivity) colors.brandBright else colors.foreground,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                        )
                    }
                } else {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(28.dp)
                            .clip(RoundedCornerShape(6.dp))
                            .background(
                                if (hasBrowserActivity) colors.brand.copy(alpha = 0.16f)
                                else Color.Transparent,
                            )
                            .bouncyClickable(pressedScale = 0.90f) {
                                haptics.tick()
                                onOpenBrowser()
                            },
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_globe),
                            contentDescription = "打开工作台浏览器",
                            tint = if (hasBrowserActivity) colors.brandBright else colors.mutedForeground,
                            modifier = Modifier.size(14.dp),
                        )
                    }
                }
            }
            if (!drawerMode && onClose != null) {
                IconButton(
                    tint = colors.mutedForeground,
                    size = 28.dp,
                    onClick = onClose,
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_panel_right_close),
                        contentDescription = "关闭运行过程",
                        tint = colors.mutedForeground,
                        modifier = Modifier.size(15.dp),
                    )
                }
            }
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(1.dp)
                .background(colors.border),
        )
        if (headerContent != null) {
            headerContent()
        }
        RunProcessBody(
            runs = runs,
            sending = sending,
            collapseVersion = collapseVersion,
            onExpandedChange = { hasExpandedSteps = it },
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
        )
    }
}

@Composable
private fun RunProcessBody(
    runs: List<ProcessRun>,
    sending: Boolean,
    collapseVersion: Int = 0,
    onExpandedChange: (Boolean) -> Unit = {},
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    var manualOpen by remember { mutableStateOf(emptySet<String>()) }
    var spotlightExpanded by remember { mutableStateOf(true) }
    var lastLiveSpotlightId by remember { mutableStateOf("") }
    var runWindow by remember { mutableIntStateOf(PROCESS_RUN_PAGE) }
    val historyScrollState = rememberScrollState()

    val layout = remember(runs, runWindow) { buildProcessFeedLayout(runs, runWindow) }
    val latestStepId = layout.latest?.step?.id.orEmpty()
    val latestIsLive = sending || layout.latest?.isLive == true

    LaunchedEffect(collapseVersion) {
        if (collapseVersion > 0) {
            manualOpen = emptySet()
            spotlightExpanded = false
        }
    }

    LaunchedEffect(latestStepId, latestIsLive) {
        if (latestIsLive && latestStepId.isNotBlank() && latestStepId != lastLiveSpotlightId) {
            lastLiveSpotlightId = latestStepId
            spotlightExpanded = true
        }
    }

    LaunchedEffect(manualOpen, spotlightExpanded, layout.latest != null) {
        onExpandedChange(manualOpen.isNotEmpty() || (layout.latest != null && spotlightExpanded))
    }

    if (layout.latest == null) {
        Box(modifier = modifier.padding(16.dp)) {
            Text(
                text = if (sending) {
                    "正在等待执行事件…"
                } else {
                    "暂无执行记录。发送消息后，当前窗口每一轮的思考与工具调用都会展示在这里。"
                },
                color = colors.mutedForeground,
                fontSize = 12.5.sp,
                lineHeight = 20.sp,
            )
        }
        return
    }

    BoxWithConstraints(modifier = modifier) {
        val spotlightBodyHeight = resolveSpotlightBodyHeightDp(maxHeight.value).dp
        Column(modifier = Modifier.fillMaxSize()) {
            layout.latest.let { spotlight ->
                LatestProcessSpotlightCard(
                    spotlight = spotlight,
                    expanded = spotlightExpanded,
                    bodyHeight = spotlightBodyHeight,
                    onToggle = {
                        haptics.tick()
                        spotlightExpanded = !spotlightExpanded
                    },
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 8.dp, vertical = 8.dp),
                )
            }
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(1.dp)
                    .background(colors.border.copy(alpha = 0.65f)),
            )
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f)
                    .verticalScroll(historyScrollState)
                    .padding(horizontal = 8.dp, vertical = 6.dp),
            ) {
                if (layout.historyRuns.isEmpty()) {
                    Text(
                        text = "历史步骤会在完成后按从新到旧排列在下方",
                        color = colors.extraMuted,
                        fontSize = 11.5.sp,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 8.dp),
                    )
                } else {
                    layout.historyRuns.forEachIndexed { runIdx, run ->
                        Column(
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(vertical = 6.dp),
                        ) {
                            RunProcessHeading(
                                run = run,
                                isCurrentTurnHistory = run.id.endsWith(":history"),
                            )
                            run.steps.forEachIndexed { stepIdx, step ->
                                val hasBody = step.body.isNotBlank()
                                val open = hasBody && step.id in manualOpen
                                ActivityRow(
                                    step = step,
                                    spinning = false,
                                    open = open,
                                    isLast = stepIdx == run.steps.lastIndex,
                                    onToggle = {
                                        if (!hasBody) return@ActivityRow
                                        haptics.tick()
                                        val id = step.id
                                        manualOpen = if (id in manualOpen) {
                                            manualOpen - id
                                        } else {
                                            manualOpen + id
                                        }
                                    },
                                )
                            }
                        }
                        if (runIdx < layout.historyRuns.lastIndex) {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .height(1.dp)
                                    .background(colors.border.copy(alpha = 0.6f)),
                            )
                        }
                    }
                    if (layout.hiddenHistoryRuns > 0) {
                        Box(
                            modifier = Modifier
                                .padding(start = 4.dp, top = 4.dp, bottom = 8.dp)
                                .clip(RoundedCornerShape(999.dp))
                                .background(colors.muted.copy(alpha = 0.65f))
                                .clickable {
                                    haptics.tick()
                                    runWindow += PROCESS_RUN_PAGE
                                }
                                .padding(horizontal = 10.dp, vertical = 4.dp),
                        ) {
                            Text(
                                text = "更早记录 (${layout.hiddenHistoryRuns})",
                                color = colors.mutedForeground,
                                fontSize = 11.sp,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun LatestProcessSpotlightCard(
    spotlight: LatestProcessSpotlight,
    expanded: Boolean,
    bodyHeight: Dp,
    onToggle: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalWorkbenchColors.current
    val step = spotlight.step
    val thinking = isThinkingTitle(step.title)
    val commandSummary = remember(step.title, step.summary, step.failed, thinking) {
        if (thinking) {
            step.summary.ifBlank { step.title }
        } else {
            activityCommandsForStep(step)
                .filter { it.isNotBlank() }
                .joinToString(" · ")
                .ifBlank { step.title }
        }
    }
    val chevronAngle by animateFloatAsState(
        targetValue = if (expanded) 90f else 0f,
        animationSpec = spring(stiffness = Spring.StiffnessMedium),
        label = "spotlight-chevron",
    )
    val badgeText = when {
        spotlight.isLive -> "运行中 · 最新"
        step.failed -> "执行失败 · 最新"
        else -> "最新步骤"
    }
    val badgeColor = when {
        spotlight.isLive -> colors.statusRunning
        step.failed -> colors.destructive
        else -> colors.brandBright
    }
    val iconTint = when {
        step.failed -> colors.destructive
        spotlight.isLive -> colors.statusRunning
        !thinking -> colors.statusOnline.copy(alpha = 0.85f)
        else -> colors.brandBright
    }
    val placeholderText = when {
        spotlight.isLive && thinking -> "正在思考，推理内容将实时显示在这里…"
        spotlight.isLive -> "命令执行中，等待输出…"
        else -> "该步骤已完成（无详细输出）"
    }

    Column(
        modifier = modifier
            .clip(RoundedCornerShape(10.dp))
            .background(colors.card)
            .border(
                width = 1.dp,
                color = if (spotlight.isLive) colors.statusRunning.copy(alpha = 0.45f) else colors.border,
                shape = RoundedCornerShape(10.dp),
            ),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier
                .fillMaxWidth()
                .clickable(onClick = onToggle)
                .padding(horizontal = 10.dp, vertical = 8.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Box(
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(badgeColor.copy(alpha = 0.14f))
                        .padding(horizontal = 7.dp, vertical = 2.dp),
                ) {
                    Text(
                        text = badgeText,
                        color = badgeColor,
                        fontSize = 10.5.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
                Text(
                    text = "${spotlight.stepNumber}/${spotlight.totalStepsInRun}",
                    color = colors.mutedForeground,
                    fontSize = 10.5.sp,
                    fontFamily = FontFamily.Monospace,
                )
                if (spotlight.run.cue.isNotBlank()) {
                    Text(
                        text = spotlight.run.cue,
                        color = colors.mutedForeground.copy(alpha = 0.85f),
                        fontSize = 11.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                } else {
                    Spacer(modifier = Modifier.weight(1f))
                }
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_chevron_right),
                    contentDescription = if (expanded) "收起最新步骤" else "展开最新步骤",
                    tint = colors.mutedForeground,
                    modifier = Modifier
                        .size(12.dp)
                        .graphicsLayer { rotationZ = chevronAngle },
                )
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(7.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                if (spotlight.isLive) {
                    CircularProgressIndicator(
                        color = iconTint,
                        strokeWidth = 1.6.dp,
                        modifier = Modifier.size(14.dp),
                    )
                } else {
                    Icon(
                        painter = painterResource(
                            if (thinking) R.drawable.ic_lucide_brain else R.drawable.ic_lucide_terminal,
                        ),
                        contentDescription = null,
                        tint = iconTint,
                        modifier = Modifier.size(14.dp),
                    )
                }
                Text(
                    text = if (thinking) "思考" else "命令",
                    color = colors.foreground,
                    fontSize = 12.5.sp,
                    fontWeight = FontWeight.Medium,
                )
                Text(
                    text = commandSummary,
                    color = if (step.failed) colors.destructive else colors.mutedForeground,
                    fontSize = 12.sp,
                    fontFamily = if (thinking) FontFamily.Default else FontFamily.Monospace,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
            }
        }
        AnimatedVisibility(
            visible = expanded,
            enter = expandVertically(tween(150)) + fadeIn(tween(130)),
            exit = shrinkVertically(tween(130)) + fadeOut(tween(100)),
        ) {
            Column(modifier = Modifier.fillMaxWidth()) {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(1.dp)
                        .background(colors.border.copy(alpha = 0.6f)),
                )
                ExecutionReceiptView(
                    body = step.body,
                    thinking = thinking,
                    failed = step.failed,
                    fixedHeight = bodyHeight,
                    autoFollowBottom = true,
                    stepKey = step.id,
                    emptyPlaceholder = placeholderText,
                )
            }
        }
    }
}

@Composable
private fun RunProcessHeading(
    run: ProcessRun,
    isCurrentTurnHistory: Boolean = false,
) {
    val colors = LocalWorkbenchColors.current
    val stamp = when {
        run.live -> "运行中"
        isCurrentTurnHistory -> "本轮已完成"
        else -> executionStamp(run.at).ifBlank { "回合" }
    }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 4.dp, vertical = 2.dp),
    ) {
        Text(
            text = stamp,
            color = if (run.live) colors.statusRunning else colors.mutedForeground,
            fontSize = 11.sp,
            fontWeight = FontWeight.Medium,
        )
        if (run.cue.isNotBlank()) {
            Text(
                text = "· ${run.cue}",
                color = colors.mutedForeground.copy(alpha = 0.85f),
                fontSize = 11.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
        }
    }
}

@Composable
private fun ActivityRow(
    step: TraceStep,
    spinning: Boolean,
    open: Boolean,
    isLast: Boolean = false,
    onToggle: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val thinking = isThinkingTitle(step.title)
    val commands = remember(step.title, step.summary, step.failed, thinking, open) {
        if (thinking) {
            listOf(if (!open && step.summary.isNotBlank()) step.summary else "")
        } else {
            activityCommandsForStep(step)
        }
    }
    val hasBody = step.body.isNotBlank()

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .then(
                if (!isLast) {
                    Modifier.drawBehind {
                        val x = 13.dp.toPx()
                        drawLine(
                            color = colors.border.copy(alpha = 0.65f),
                            start = Offset(x, 22.dp.toPx()),
                            end = Offset(x, size.height),
                            strokeWidth = 1.dp.toPx(),
                        )
                    }
                } else {
                    Modifier
                },
            ),
    ) {
        commands.forEachIndexed { index, command ->
            val live = spinning && index == commands.lastIndex
            ActivityCommandRow(
                label = if (thinking) "思考" else "命令",
                command = command,
                thinking = thinking,
                failed = step.failed,
                live = live,
                open = open,
                clickable = hasBody,
                highlight = open && index == 0,
                onClick = onToggle,
            )
        }
        AnimatedVisibility(
            visible = open,
            enter = expandVertically(
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            ) + fadeIn(tween(150)),
            exit = shrinkVertically(tween(140)) + fadeOut(tween(110)),
        ) {
            ExecutionReceiptView(
                body = step.body,
                thinking = thinking,
                failed = step.failed,
            )
        }
    }
}

@Composable
private fun ActivityCommandRow(
    label: String,
    command: String,
    thinking: Boolean,
    failed: Boolean,
    live: Boolean,
    open: Boolean,
    clickable: Boolean,
    highlight: Boolean,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val rowHighlight by animateColorAsState(
        targetValue = if (highlight) colors.accent.copy(alpha = 0.45f) else Color.Transparent,
        animationSpec = tween(durationMillis = 160),
        label = "process-row-bg",
    )
    val chevronAngle by animateFloatAsState(
        targetValue = if (open) 90f else 0f,
        animationSpec = spring(stiffness = Spring.StiffnessMedium),
        label = "process-chevron",
    )

    val iconTint = when {
        failed -> colors.destructive
        live -> colors.statusRunning
        !thinking -> colors.statusOnline.copy(alpha = 0.85f)
        else -> colors.mutedForeground
    }
    val labelColor = when {
        failed -> colors.destructive
        live -> colors.foreground
        else -> colors.foreground.copy(alpha = 0.85f)
    }
    val commandColor = when {
        failed -> colors.destructive
        thinking -> colors.mutedForeground.copy(alpha = 0.78f)
        live -> colors.foreground.copy(alpha = 0.85f)
        else -> colors.mutedForeground
    }

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 28.dp)
            .clip(RoundedCornerShape(9.dp))
            .background(
                if (highlight) rowHighlight else colors.muted.copy(alpha = if (open) 0.45f else 0.28f),
            )
            .border(
                width = 1.dp,
                color = if (highlight) colors.accent.copy(alpha = 0.35f) else colors.border.copy(alpha = 0.55f),
                shape = RoundedCornerShape(9.dp),
            )
            .clickable(enabled = clickable, onClick = onClick)
            .padding(horizontal = 8.dp, vertical = 5.dp),
    ) {
        if (live) {
            CircularProgressIndicator(
                color = iconTint,
                strokeWidth = 1.5.dp,
                modifier = Modifier.size(14.dp),
            )
        } else {
            Icon(
                painter = painterResource(
                    if (thinking) R.drawable.ic_lucide_brain else R.drawable.ic_lucide_terminal,
                ),
                contentDescription = null,
                tint = iconTint,
                modifier = Modifier.size(14.dp),
            )
        }
        Text(
            text = label,
            color = labelColor,
            fontSize = 13.sp,
            fontWeight = if (live) FontWeight.Medium else FontWeight.Normal,
        )
        if (command.isNotBlank()) {
            Text(
                text = command,
                color = commandColor,
                fontSize = 12.sp,
                fontFamily = if (thinking) FontFamily.Default else FontFamily.Monospace,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
        } else {
            Spacer(modifier = Modifier.weight(1f))
        }
        ProcessStatusBadge(failed = failed, live = live, thinking = thinking)
        if (clickable) {
            Icon(
                painter = painterResource(R.drawable.ic_lucide_chevron_right),
                contentDescription = null,
                tint = colors.mutedForeground.copy(alpha = 0.7f),
                modifier = Modifier
                    .size(12.dp)
                    .graphicsLayer { rotationZ = chevronAngle },
            )
        }
    }
}

@Composable
private fun ProcessStatusBadge(
    failed: Boolean,
    live: Boolean,
    thinking: Boolean,
) {
    val colors = LocalWorkbenchColors.current
    val pillShape = RoundedCornerShape(999.dp)
    when {
        failed -> Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier
                .clip(pillShape)
                .background(colors.destructive.copy(alpha = 0.12f))
                .border(1.dp, colors.destructive.copy(alpha = 0.32f), pillShape)
                .padding(horizontal = 7.dp, vertical = 2.dp),
        ) {
            Icon(
                imageVector = Icons.Filled.Close,
                contentDescription = null,
                tint = colors.destructive,
                modifier = Modifier.size(9.dp),
            )
            Text(
                text = "失败",
                color = colors.destructive,
                fontSize = 10.5.sp,
                fontWeight = FontWeight.Medium,
            )
        }
        live -> Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier
                .clip(pillShape)
                .background(colors.statusRunning.copy(alpha = 0.12f))
                .border(1.dp, colors.statusRunning.copy(alpha = 0.32f), pillShape)
                .padding(horizontal = 7.dp, vertical = 2.dp),
        ) {
            CircularProgressIndicator(
                color = colors.statusRunning,
                strokeWidth = 1.2.dp,
                modifier = Modifier.size(10.dp),
            )
            Text(
                text = "运行中",
                color = colors.statusRunning,
                fontSize = 10.5.sp,
                fontWeight = FontWeight.Medium,
            )
        }
        !thinking -> Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .clip(pillShape)
                .background(colors.statusOnline.copy(alpha = 0.12f))
                .border(1.dp, colors.statusOnline.copy(alpha = 0.30f), pillShape)
                .padding(horizontal = 7.dp, vertical = 2.dp),
        ) {
            Icon(
                imageVector = Icons.Filled.Check,
                contentDescription = null,
                tint = colors.statusOnline,
                modifier = Modifier.size(10.dp),
            )
        }
        else -> Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .clip(pillShape)
                .background(colors.mutedForeground.copy(alpha = 0.10f))
                .padding(horizontal = 7.dp, vertical = 2.dp),
        ) {
            Text(
                text = "思考",
                color = colors.mutedForeground,
                fontSize = 10.5.sp,
                fontWeight = FontWeight.Medium,
            )
        }
    }
}

@Composable
private fun ExecutionReceiptView(
    body: String,
    thinking: Boolean,
    failed: Boolean,
    fixedHeight: Dp? = null,
    autoFollowBottom: Boolean = false,
    stepKey: String = "",
    emptyPlaceholder: String = "",
) {
    val colors = LocalWorkbenchColors.current
    val pieces = remember(body, thinking) {
        if (thinking) listOf(ReceiptPiece.Text(body.trim())) else receiptPieces(body)
    }
    if (pieces.isEmpty() && fixedHeight == null) return

    val receiptScroll = rememberScrollState()
    var stickToBottom by remember(stepKey) { mutableStateOf(true) }

    if (autoFollowBottom) {
        LaunchedEffect(receiptScroll, stepKey) {
            snapshotFlow {
                receiptScroll.maxValue - receiptScroll.value <= 48
            }.collect { atBottom ->
                stickToBottom = atBottom
            }
        }
        LaunchedEffect(stepKey) {
            stickToBottom = true
            receiptScroll.scrollTo(0)
        }
        LaunchedEffect(stepKey, body.length) {
            if (stickToBottom) {
                receiptScroll.scrollTo(receiptScroll.maxValue)
            }
        }
    }

    if (fixedHeight != null) {
        if (pieces.isEmpty()) {
            Box(
                contentAlignment = Alignment.TopStart,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(fixedHeight)
                    .padding(horizontal = 10.dp, vertical = 8.dp),
            ) {
                Text(
                    text = emptyPlaceholder,
                    color = colors.mutedForeground.copy(alpha = 0.78f),
                    fontSize = 12.sp,
                )
            }
        } else {
            Column(
                verticalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .height(fixedHeight)
                    .verticalScroll(receiptScroll)
                    .padding(horizontal = 10.dp, vertical = 8.dp),
            ) {
                pieces.forEach { piece ->
                    when (piece) {
                        is ReceiptPiece.Diff -> ReceiptDiffBlock(path = piece.path, lines = piece.lines)
                        is ReceiptPiece.Code -> ReceiptCodeBlock(
                            path = piece.path,
                            language = piece.language,
                            code = piece.code,
                            hidden = piece.hidden,
                        )
                        is ReceiptPiece.Text -> ReceiptTextBlock(
                            text = piece.text,
                            thinking = thinking,
                            failed = failed,
                        )
                    }
                }
            }
        }
        return
    }

    Box(
        modifier = Modifier
            .fillMaxWidth()
            .padding(start = 13.dp, end = 4.dp, top = 3.dp, bottom = 6.dp)
            .drawBehind {
                val stroke = 1.dp.toPx()
                drawLine(
                    color = colors.border.copy(alpha = 0.75f),
                    start = Offset(stroke / 2f, 0f),
                    end = Offset(stroke / 2f, size.height),
                    strokeWidth = stroke,
                )
            }
            .padding(start = 9.dp),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 256.dp)
                .verticalScroll(receiptScroll),
        ) {
            pieces.forEach { piece ->
                when (piece) {
                    is ReceiptPiece.Diff -> ReceiptDiffBlock(path = piece.path, lines = piece.lines)
                    is ReceiptPiece.Code -> ReceiptCodeBlock(
                        path = piece.path,
                        language = piece.language,
                        code = piece.code,
                        hidden = piece.hidden,
                    )
                    is ReceiptPiece.Text -> ReceiptTextBlock(
                        text = piece.text,
                        thinking = thinking,
                        failed = failed,
                    )
                }
            }
        }
    }
}

@Composable
private fun ReceiptDiffBlock(
    path: String,
    lines: List<DiffLine>,
) {
    val colors = LocalWorkbenchColors.current
    val light = colors.background.luminance() > 0.5f
    val addBg = Color(0x262EA043)
    val removeBg = Color(0x1AF85149)
    val addSegmentBg = Color(0x662EA043)
    val removeSegmentBg = Color(0x59F85149)
    val addGutter = if (light) Color(0xFF1A7F37) else Color(0xFF7EE787)
    val removeGutter = if (light) Color(0xFFCF222E) else Color(0xFFFFA198)
    val copyText = rememberCopyTextAction()
    var copied by remember(lines) { mutableStateOf(false) }

    val addCount = remember(lines) { lines.count { it.type == DiffLineType.Add } }
    val removeCount = remember(lines) { lines.count { it.type == DiffLineType.Remove } }

    LaunchedEffect(copied) {
        if (copied) {
            delay(1000)
            copied = false
        }
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(6.dp))
            .background(colors.codeBg)
            .border(1.dp, colors.border, RoundedCornerShape(6.dp)),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier
                .fillMaxWidth()
                .background(colors.muted.copy(alpha = 0.85f))
                .padding(horizontal = 8.dp, vertical = 5.dp),
        ) {
            Text(
                text = path.ifBlank { "diff" },
                color = colors.foreground.copy(alpha = 0.85f),
                fontSize = 11.sp,
                fontFamily = FontFamily.Monospace,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (addCount > 0) {
                Text(
                    text = "+$addCount",
                    color = addGutter,
                    fontSize = 11.sp,
                    fontFamily = FontFamily.Monospace,
                )
            }
            if (removeCount > 0) {
                Text(
                    text = "-$removeCount",
                    color = removeGutter,
                    fontSize = 11.sp,
                    fontFamily = FontFamily.Monospace,
                )
            }
            CopyMiniButton(
                copied = copied,
                onClick = {
                    copyText(lines.joinToString("\n") { it.content })
                    copied = true
                },
            )
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(1.dp)
                .background(colors.border),
        )
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
        ) {
            lines.forEach { line ->
                if (line.type == DiffLineType.Header) {
                    Text(
                        text = line.content.ifBlank { " " },
                        color = colors.mutedForeground,
                        fontSize = 11.sp,
                        lineHeight = 18.sp,
                        fontFamily = FontFamily.Monospace,
                        softWrap = false,
                        modifier = Modifier
                            .fillMaxWidth()
                            .background(colors.muted.copy(alpha = 0.65f))
                            .padding(horizontal = 8.dp, vertical = 1.dp),
                    )
                } else {
                    val rowBg = when (line.type) {
                        DiffLineType.Add -> addBg
                        DiffLineType.Remove -> removeBg
                        else -> Color.Transparent
                    }
                    val gutterColor = when (line.type) {
                        DiffLineType.Add -> addGutter
                        DiffLineType.Remove -> removeGutter
                        else -> Color.Transparent
                    }
                    val mark = when (line.type) {
                        DiffLineType.Add -> "+"
                        DiffLineType.Remove -> "-"
                        else -> " "
                    }
                    val rendered = if (line.segments.isNotEmpty() && (line.type == DiffLineType.Add || line.type == DiffLineType.Remove)) {
                        val segHighlight = if (line.type == DiffLineType.Add) addSegmentBg else removeSegmentBg
                        buildAnnotatedString {
                            line.segments.forEach { seg ->
                                if (seg.changed) {
                                    pushStyle(SpanStyle(background = segHighlight))
                                    append(seg.text)
                                    pop()
                                } else {
                                    append(seg.text)
                                }
                            }
                        }
                    } else {
                        AnnotatedString(diffLineCode(line).ifEmpty { " " })
                    }
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier
                            .width(IntrinsicSize.Max)
                            .widthIn(min = 280.dp)
                            .background(rowBg),
                    ) {
                        Text(
                            text = mark,
                            color = gutterColor,
                            fontSize = 11.sp,
                            lineHeight = 18.sp,
                            fontFamily = FontFamily.Monospace,
                            textAlign = TextAlign.Center,
                            modifier = Modifier.width(20.dp),
                        )
                        Text(
                            text = rendered,
                            color = colors.foreground,
                            fontSize = 11.5.sp,
                            lineHeight = 18.sp,
                            fontFamily = FontFamily.Monospace,
                            softWrap = false,
                            modifier = Modifier.padding(end = 12.dp),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ReceiptCodeBlock(
    path: String,
    language: String,
    code: String,
    hidden: Int,
) {
    val colors = LocalWorkbenchColors.current
    val dark = colors.background.luminance() <= 0.5f
    val copyText = rememberCopyTextAction()
    var copied by remember(code) { mutableStateOf(false) }
    val resolvedLang = remember(path, language) {
        language.ifBlank {
            path.substringAfterLast('.', "").lowercase(Locale.ROOT)
        }
    }
    val highlighted = remember(code, resolvedLang, dark) {
        highlightCodeSyntax(code, resolvedLang, dark)
    }

    LaunchedEffect(copied) {
        if (copied) {
            delay(1000)
            copied = false
        }
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(8.dp))
            .background(colors.codeBg)
            .border(1.dp, colors.border, RoundedCornerShape(8.dp)),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier
                .fillMaxWidth()
                .background(colors.muted.copy(alpha = 0.85f))
                .padding(horizontal = 8.dp, vertical = 5.dp),
        ) {
            Text(
                text = path.ifBlank { language }.ifBlank { "code" },
                color = colors.mutedForeground,
                fontSize = 11.sp,
                fontFamily = FontFamily.Monospace,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            CopyMiniButton(
                copied = copied,
                onClick = {
                    copyText(code)
                    copied = true
                },
            )
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(1.dp)
                .background(colors.border),
        )
        Text(
            text = highlighted,
            color = colors.foreground,
            fontSize = 11.5.sp,
            lineHeight = 18.sp,
            fontFamily = FontFamily.Monospace,
            softWrap = false,
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = 8.dp, vertical = 6.dp),
        )
        if (hidden > 0) {
            Text(
                text = "… 还有 $hidden 行",
                color = colors.mutedForeground,
                fontSize = 11.sp,
                modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
            )
        }
    }
}

@Composable
private fun ReceiptTextBlock(
    text: String,
    thinking: Boolean,
    failed: Boolean,
) {
    val colors = LocalWorkbenchColors.current
    val tone = when {
        failed -> colors.destructive
        thinking -> colors.mutedForeground.copy(alpha = 0.92f)
        else -> colors.mutedForeground
    }
    if (thinking) {
        Text(
            text = text,
            color = tone,
            fontSize = 12.5.sp,
            lineHeight = 19.sp,
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 2.dp, vertical = 2.dp),
        )
        return
    }
    val formatted = remember(text, failed) {
        if (!failed && text.startsWith("$ ")) {
            buildAnnotatedString {
                pushStyle(SpanStyle(color = colors.foreground, fontWeight = FontWeight.Medium))
                append(text.lineSequence().firstOrNull().orEmpty())
                pop()
                val rest = text.substringAfter('\n', "")
                if (rest.isNotEmpty()) {
                    append('\n')
                    append(rest)
                }
            }
        } else {
            AnnotatedString(text)
        }
    }
    Text(
        text = formatted,
        color = tone,
        fontSize = 11.5.sp,
        lineHeight = 18.sp,
        fontFamily = FontFamily.Monospace,
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 2.dp, vertical = 1.dp),
    )
}

@Composable
private fun CopyMiniButton(
    copied: Boolean,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(24.dp)
            .clip(RoundedCornerShape(5.dp))
            .bouncyClickable(pressedScale = 0.88f) {
                haptics.tick()
                onClick()
            },
    ) {
        AnimatedContent(
            targetState = copied,
            transitionSpec = { fadeIn(tween(120)) togetherWith fadeOut(tween(100)) },
            label = "copy-mini-morph",
        ) { isCopied ->
            if (isCopied) {
                Icon(
                    imageVector = Icons.Filled.Check,
                    contentDescription = "已复制",
                    tint = colors.statusOnline,
                    modifier = Modifier.size(12.dp),
                )
            } else {
                Icon(
                    painter = painterResource(R.drawable.ic_lucide_copy),
                    contentDescription = "复制",
                    tint = colors.mutedForeground,
                    modifier = Modifier.size(12.dp),
                )
            }
        }
    }
}

internal const val PIXEL_WAVE_PERIOD_MS = 650

internal val PIXEL_WAVE_CHEVRON_DELAYS_MS: IntArray = IntArray(9) { index ->
    val row = index / 3
    val col = index % 3
    (col + abs(row - 1)) * 90
}

/** Alpha curve matching Web `astmora-pixel-on` keyframes across a 650ms cycle. */
internal fun pixelWaveDotAlpha(cycleProgress: Float, delayMs: Int, periodMs: Int = PIXEL_WAVE_PERIOD_MS): Float {
    val phaseOffset = delayMs.toFloat() / periodMs.coerceAtLeast(1).toFloat()
    val raw = (cycleProgress - phaseOffset) % 1f
    val p = if (raw < 0f) raw + 1f else raw
    val minAlpha = 0.16f
    return when {
        p < 0.18f -> {
            val u = p / 0.18f
            val smooth = u * u * (3f - 2f * u)
            minAlpha + (1f - minAlpha) * smooth
        }
        p <= 0.42f -> 1f
        p < 0.62f -> {
            val u = (p - 0.42f) / 0.20f
            val smooth = u * u * (3f - 2f * u)
            1f - (1f - minAlpha) * smooth
        }
        else -> minAlpha
    }
}

internal data class LiveTurnStatusDisplay(
    val headline: String,
    val detail: String,
    val detailMonospace: Boolean,
    val stepBadge: String,
    val activity: AvatarActivity,
)

internal fun resolveLiveTurnStatus(
    steps: List<TraceStep>,
    composing: Boolean,
): LiveTurnStatusDisplay {
    val cleaned = cleanProcessSteps(steps, activeRun = true)
    val activitySummary = summarizeLiveStepsActivity(cleaned)
    val toolCount = cleaned.count { !isThinkingTitle(it.title) }
    val hasActivityCounts = activitySummary.searchCount > 0 || activitySummary.toolCount > 0
    val latest = cleaned.lastOrNull()
    val isThinking = latest == null || isThinkingTitle(latest.title)

    if (composing) {
        val completedSummary = formatCompletedToolSummary(
            searchCount = activitySummary.searchCount,
            toolCount = activitySummary.toolCount,
        ).ifBlank {
            if (toolCount > 0) "已执行 $toolCount 步" else ""
        }
        return LiveTurnStatusDisplay(
            headline = "回复中",
            detail = completedSummary,
            detailMonospace = false,
            stepBadge = "",
            activity = AvatarActivity.Composing,
        )
    }

    val headline = formatLiveToolHeadline(
        searchCount = activitySummary.searchCount,
        toolCount = activitySummary.toolCount,
        compact = true,
    ).ifBlank {
        when {
            isThinking -> "正在思考"
            else -> {
                val cmd = activityCommandsForStep(latest!!).firstOrNull().orEmpty().trim()
                if (cmd.isNotBlank()) "正在执行 $cmd" else "正在处理 ${latest.title}".trim()
            }
        }
    }
    val isToolPreviewLine = activitySummary.latestToolPreview.isNotBlank() &&
        (!isThinking || latest?.body?.lineSequence()?.none { it.isNotBlank() } != false)
    val detail = when {
        isToolPreviewLine -> activitySummary.latestToolPreview
        latest == null -> ""
        isThinking -> latest.body.lineSequence().map { it.trim() }.lastOrNull { it.isNotBlank() }
            ?.take(84).orEmpty()
        else -> latest.summary.takeIf { it.isNotBlank() && it != latest.title }
            ?: latest.body.lineSequence().map { it.trim() }.lastOrNull { it.isNotBlank() }
                ?.take(84).orEmpty()
    }
    val stepBadge = if (toolCount > 0 && !hasActivityCounts) "· $toolCount 步" else ""
    val activity = inferAvatarActivity(
        running = true,
        composing = false,
        latestToolName = if (!isThinking) activitySummary.latestToolName else "",
        actionText = headline,
        thinking = isThinking,
    )
    return LiveTurnStatusDisplay(
        headline = headline,
        detail = detail,
        detailMonospace = isToolPreviewLine || !isThinking,
        stepBadge = stepBadge,
        activity = activity,
    )
}

@Composable
internal fun InlineLiveTurnCapsule(
    steps: List<TraceStep>,
    startedAtMs: Long = 0L,
    usageSummary: String = "",
    agentName: String = "",
    agentSeed: String = "",
    composing: Boolean = false,
    onClick: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val effectiveStartMs = remember(startedAtMs) {
        if (startedAtMs > 0L) startedAtMs else System.currentTimeMillis()
    }
    var nowMs by remember(effectiveStartMs) { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(effectiveStartMs) {
        nowMs = System.currentTimeMillis()
        while (true) {
            delay(200)
            nowMs = System.currentTimeMillis()
        }
    }

    val status = remember(steps, composing) { resolveLiveTurnStatus(steps, composing) }
    val elapsedLabel = formatElapsedTenths(effectiveStartMs, nowMs)
    val inlineDetail = status.detail.isNotBlank() && status.headline.length <= 6

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(10.dp))
            .bouncyClickable(pressedScale = 0.985f) {
                haptics.tick()
                onClick()
            }
            .padding(horizontal = 4.dp, vertical = 4.dp),
    ) {
        AstmoraVectorFace(
            name = agentName,
            seed = agentSeed,
            size = 28.dp,
            fontSize = 11.sp,
            surfaceColor = colors.chat,
            running = true,
            activity = status.activity,
        )
        Column(
            verticalArrangement = Arrangement.spacedBy(2.dp),
            modifier = Modifier.weight(1f),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(7.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                PixelWaveLoader(color = colors.foreground)
                AnimatedContent(
                    targetState = status.headline,
                    transitionSpec = {
                        (slideInVertically { it / 3 } + fadeIn(tween(140))) togetherWith
                            (slideOutVertically { -it / 3 } + fadeOut(tween(110)))
                    },
                    modifier = if (inlineDetail) Modifier else Modifier.weight(1f, fill = false),
                    label = "live-capsule-headline",
                ) { currentHeadline ->
                    LiveShimmerLabel(
                        text = currentHeadline,
                        color = colors.mutedForeground,
                        shimmerColor = colors.foreground,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
                if (inlineDetail) {
                    Text(
                        text = status.detail,
                        color = colors.mutedForeground.copy(alpha = 0.78f),
                        fontSize = 11.5.sp,
                        fontFamily = if (status.detailMonospace) FontFamily.Monospace else FontFamily.Default,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                }
                if (status.stepBadge.isNotBlank()) {
                    Text(
                        text = status.stepBadge,
                        color = colors.mutedForeground.copy(alpha = 0.85f),
                        fontSize = 11.sp,
                        fontFamily = FontFamily.Monospace,
                        maxLines = 1,
                    )
                }
                Text(
                    text = elapsedLabel,
                    color = colors.mutedForeground,
                    style = TextStyle(
                        fontSize = 11.5.sp,
                        fontFamily = FontFamily.Monospace,
                        fontFeatureSettings = "tnum",
                    ),
                    maxLines = 1,
                )
                if (usageSummary.isNotBlank()) {
                    Text(
                        text = "· $usageSummary",
                        color = colors.mutedForeground.copy(alpha = 0.80f),
                        style = TextStyle(
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                            fontFeatureSettings = "tnum",
                        ),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(0.35f, fill = false),
                    )
                }
            }
            if (status.detail.isNotBlank() && !inlineDetail) {
                Text(
                    text = status.detail,
                    color = colors.mutedForeground.copy(alpha = 0.78f),
                    fontSize = 11.5.sp,
                    fontFamily = if (status.detailMonospace) FontFamily.Monospace else FontFamily.Default,
                    lineHeight = 16.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

/** 对齐系统端 formatElapsed：`0.0s` / `12.7s` / `1m 2.3s`（tenths = 十分之一秒计数）。 */
internal fun formatElapsedTenths(tenths: Int): String {
    val safe = tenths.coerceAtLeast(0).toLong()
    val minutes = safe / 600L
    val remainder = safe % 600L
    val wholeSec = remainder / 10L
    val fracSec = remainder % 10L
    return if (minutes == 0L) "$wholeSec.${fracSec}s" else "${minutes}m $wholeSec.${fracSec}s"
}

/** 对齐系统端 `formatElapsed(startedAtMs, nowMs)`：`0.0s` / `1m 2.3s`（四舍五入到 0.1s）。 */
internal fun formatElapsedTenths(startedAtMs: Long, nowMs: Long): String {
    val elapsedMs = (nowMs - startedAtMs).coerceAtLeast(0L)
    val totalTenths = ((elapsedMs + 50L) / 100L)
    val minutes = totalTenths / 600L
    val remainder = totalTenths % 600L
    val wholeSec = remainder / 10L
    val fracSec = remainder % 10L
    return if (minutes == 0L) "$wholeSec.${fracSec}s" else "${minutes}m $wholeSec.${fracSec}s"
}

/** 3x3 像素波浪 loader（对齐系统端 PixelWaveLoader：650ms 周期、CHEVRON_DELAYS 相位波前）。 */
@Composable
internal fun PixelWaveLoader(
    color: Color = LocalWorkbenchColors.current.foreground,
    modifier: Modifier = Modifier,
    dotSize: Dp = 3.5.dp,
    gap: Dp = 1.5.dp,
    cornerRadius: Dp = 1.dp,
) {
    val transition = rememberInfiniteTransition(label = "pixel-wave")
    val phase by transition.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = PIXEL_WAVE_PERIOD_MS, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "pixel-wave-phase",
    )
    val totalSize = dotSize * 3 + gap * 2
    Canvas(modifier = modifier.size(totalSize)) {
        val dotPx = dotSize.toPx()
        val gapPx = gap.toPx()
        val corner = CornerRadius(cornerRadius.toPx(), cornerRadius.toPx())
        val rectSize = Size(dotPx, dotPx)
        for (i in 0 until 9) {
            val row = i / 3
            val col = i % 3
            val alpha = pixelWaveDotAlpha(phase, PIXEL_WAVE_CHEVRON_DELAYS_MS[i])
            drawRoundRect(
                color = color.copy(alpha = alpha),
                topLeft = Offset(col * (dotPx + gapPx), row * (dotPx + gapPx)),
                size = rectSize,
                cornerRadius = corner,
            )
        }
    }
}

@Composable
internal fun CompletedTurnStepsPill(
    steps: List<TraceStep>,
    onClick: () -> Unit,
) {
    val cleaned = remember(steps) { cleanProcessSteps(steps, activeRun = false) }
    if (cleaned.isEmpty()) return
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    var inlineExpanded by remember { mutableStateOf(false) }
    val toolCount = remember(cleaned) { cleaned.count { !isThinkingTitle(it.title) } }
    val hasFailed = remember(cleaned) { cleaned.any { it.failed } }
    val chevronAngle by animateFloatAsState(
        targetValue = if (inlineExpanded) 90f else 0f,
        animationSpec = spring(stiffness = Spring.StiffnessMedium),
        label = "completed-steps-chevron",
    )
    val summaryLabel = when {
        hasFailed && toolCount > 0 -> "已执行 $toolCount 步（含异常）"
        hasFailed -> "执行出现异常"
        toolCount > 0 -> "已思考并执行 $toolCount 步"
        else -> "已深度思考"
    }

    Column(
        modifier = Modifier
            .padding(bottom = 8.dp)
            .animateContentSize(
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            ),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp),
            modifier = Modifier
                .height(26.dp)
                .clip(RoundedCornerShape(999.dp))
                .background(
                    if (hasFailed) colors.destructive.copy(alpha = 0.12f) else colors.muted.copy(alpha = 0.55f),
                )
                .then(
                    if (hasFailed) {
                        Modifier.border(1.dp, colors.destructive.copy(alpha = 0.35f), RoundedCornerShape(999.dp))
                    } else {
                        Modifier
                    },
                )
                .bouncyClickable(pressedScale = 0.94f) {
                    haptics.tick()
                    inlineExpanded = !inlineExpanded
                }
                .padding(horizontal = 10.dp),
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_lucide_sparkles),
                contentDescription = null,
                tint = if (hasFailed) colors.destructive else colors.mutedForeground,
                modifier = Modifier.size(12.dp),
            )
            Text(
                text = summaryLabel,
                color = if (hasFailed) colors.destructive else colors.mutedForeground,
                fontSize = 12.sp,
                fontWeight = FontWeight.Medium,
            )
            Icon(
                painter = painterResource(R.drawable.ic_lucide_chevron_right),
                contentDescription = null,
                tint = (if (hasFailed) colors.destructive else colors.mutedForeground).copy(alpha = 0.8f),
                modifier = Modifier
                    .size(12.dp)
                    .graphicsLayer { rotationZ = chevronAngle },
            )
        }
        AnimatedVisibility(
            visible = inlineExpanded,
            enter = expandVertically(tween(170)) + fadeIn(tween(150)),
            exit = shrinkVertically(tween(130)) + fadeOut(tween(100)),
        ) {
            Column(
                verticalArrangement = Arrangement.spacedBy(5.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 6.dp)
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.card.copy(alpha = 0.85f))
                    .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                    .padding(horizontal = 10.dp, vertical = 8.dp),
            ) {
                cleaned.take(6).forEach { step ->
                    val thinking = isThinkingTitle(step.title)
                    val lineText = if (thinking) {
                        step.summary.ifBlank {
                            step.body.lineSequence().map { it.trim() }.firstOrNull { it.isNotBlank() }?.take(72) ?: "思考过程"
                        }
                    } else {
                        activityCommandsForStep(step).firstOrNull().orEmpty().ifBlank { step.title }
                    }
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(7.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Icon(
                            painter = painterResource(
                                if (thinking) R.drawable.ic_lucide_brain else R.drawable.ic_lucide_terminal,
                            ),
                            contentDescription = null,
                            tint = when {
                                step.failed -> colors.destructive
                                thinking -> colors.mutedForeground
                                else -> colors.statusOnline
                            },
                            modifier = Modifier.size(12.dp),
                        )
                        Text(
                            text = lineText,
                            color = if (step.failed) colors.destructive else colors.foreground.copy(alpha = 0.86f),
                            fontSize = 11.5.sp,
                            fontFamily = if (thinking) FontFamily.Default else FontFamily.Monospace,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
                if (cleaned.size > 6) {
                    Text(
                        text = "… 还有 ${cleaned.size - 6} 步",
                        color = colors.extraMuted,
                        fontSize = 11.sp,
                    )
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    modifier = Modifier
                        .padding(top = 2.dp)
                        .clip(RoundedCornerShape(6.dp))
                        .background(colors.muted.copy(alpha = 0.7f))
                        .bouncyClickable(pressedScale = 0.95f) {
                            haptics.tick()
                            onClick()
                        }
                        .padding(horizontal = 8.dp, vertical = 4.dp),
                ) {
                    Text(
                        text = "查看完整过程",
                        color = colors.brandBright,
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_chevron_right),
                        contentDescription = null,
                        tint = colors.brandBright,
                        modifier = Modifier.size(11.dp),
                    )
                }
            }
        }
    }
}
