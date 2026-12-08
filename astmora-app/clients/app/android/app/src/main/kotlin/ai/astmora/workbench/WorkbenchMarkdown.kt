package ai.astmora.workbench

import android.content.ContentValues
import android.content.Context
import android.graphics.Bitmap
import android.os.Build
import android.provider.MediaStore
import android.widget.Toast
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.DisableSelection
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.io.File
import java.net.URLDecoder
import java.util.Locale
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

internal val LocalOpenWorkspaceFile = staticCompositionLocalOf<((String) -> Unit)?> { null }

internal enum class RichBlockKind {
    Text,
    Code,
    Table,
    List,
    Quote,
    Rule,
    Image,
}

internal data class RichMarkdownBlock(
    val kind: RichBlockKind,
    val text: String,
    val headingLevel: Int = 0,
    val alt: String = "",
    val language: String = "",
    val alertKind: String = "",
)

internal data class ParsedFileReference(
    val cleanPath: String,
    val workspaceRelativePath: String?,
    val anchor: String,
)

private val imageLineRegex = Regex("""^!\[([^\]\n]*)]\(([^)\s]+)\)\s*$""")
private val ruleLineRegex = Regex("""^\s*(?:---+|\*\*\*+|___+)\s*$""")
private val headingLineRegex = Regex("""^(#{1,6})\s+(.+)$""")
private val listItemRegex = Regex("""^\s*(?:[-*+]\s+\[[ xX]]\s+|[-*+]\s+|\d+[.)]\s+)\S.*$""")
private val listContinuationRegex = Regex("""^\s{2,}\S.*$""")
private val fenceOpenRegex = Regex("""^\s*(`{3,}|~{3,})(.*)$""")
private val alertHeaderRegex = Regex("""^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)]\s*(.*)$""", RegexOption.IGNORE_CASE)
private val tableDividerRegex = Regex("""^:?-{3,}:?$""")
private val lineAnchorRegex = Regex("^L(\\d+)(?:-L?(\\d+))?$", RegexOption.IGNORE_CASE)
private val headingPrefixRegex = Regex("(?m)^#{1,6}\\s*")
private val longTokenRegex = Regex("\\S{33,}")
private val listNumberedRegex = Regex("^(\\d+)[.)]\\s+([\\s\\S]+)$")
private val listTaskRegex = Regex("^[-*+]\\s+\\[([ xX])]\\s+([\\s\\S]+)$")
private val listBulletRegex = Regex("^[-*+]\\s+([\\s\\S]+)$")

private fun isClosingFenceLine(line: String, fenceChar: Char, fenceLen: Int): Boolean {
    var i = 0
    val n = line.length
    while (i < n && line[i].isWhitespace()) i++
    var count = 0
    while (i < n && line[i] == fenceChar) {
        count++
        i++
    }
    if (count < fenceLen) return false
    while (i < n && line[i].isWhitespace()) i++
    return i == n
}

private val richLineBreak = LineBreak(
    strategy = LineBreak.Strategy.HighQuality,
    strictness = LineBreak.Strictness.Normal,
    wordBreak = LineBreak.WordBreak.Default,
)

private object MarkdownImageMemoryCache {
    private val map = object : LinkedHashMap<String, Bitmap>(24, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Bitmap>?): Boolean =
            size > 24
    }

    @Synchronized
    fun get(url: String): Bitmap? = map[url]

    @Synchronized
    fun put(url: String, bitmap: Bitmap) {
        map[url] = bitmap
    }
}

internal fun parseFileReference(rawUrl: String): ParsedFileReference {
    val trimmed = rawUrl.trim()
    val hashIdx = trimmed.indexOf('#')
    val beforeHash = if (hashIdx >= 0) trimmed.substring(0, hashIdx) else trimmed
    val rawAnchor = if (hashIdx >= 0) trimmed.substring(hashIdx + 1).trim() else ""
    val withoutScheme = when {
        beforeHash.startsWith("file://", ignoreCase = true) -> {
            val rest = beforeHash.substring(7)
            if (rest.startsWith("localhost/", ignoreCase = true)) {
                "/" + rest.substring("localhost/".length)
            } else {
                rest
            }
        }
        else -> beforeHash
    }
    val decoded = runCatching {
        URLDecoder.decode(withoutScheme.replace("+", "%2B"), "UTF-8")
    }.getOrDefault(withoutScheme)
    val normalized = decoded.replace('\\', '/').trim()
    val workspaceMarker = "/workspace/"
    val markerIdx = normalized.indexOf(workspaceMarker)
    val workspaceRel = when {
        markerIdx >= 0 -> normalized.substring(markerIdx + workspaceMarker.length).trimStart('/')
        normalized.contains("/projects/") -> normalized.substring(normalized.indexOf("/projects/") + 1)
        normalized.contains("/agents/") -> normalized.substring(normalized.indexOf("/agents/") + 1)
        normalized.contains("/knowledge/") -> normalized.substring(normalized.indexOf("/knowledge/") + 1)
        normalized.contains("/tools/") -> normalized.substring(normalized.indexOf("/tools/") + 1)
        !normalized.startsWith("/") &&
            (normalized.startsWith("agents/") ||
                normalized.startsWith("projects/") ||
                normalized.startsWith("knowledge/") ||
                normalized.startsWith("tools/")) -> normalized
        else -> null
    }?.takeIf { it.isNotBlank() }

    val formattedAnchor = rawAnchor
        .replace(lineAnchorRegex) { m ->
            val start = m.groupValues[1]
            val end = m.groupValues[2]
            if (end.isNotBlank() && end != start) ":$start-$end" else ":$start"
        }
    return ParsedFileReference(
        cleanPath = normalized.ifBlank { trimmed },
        workspaceRelativePath = workspaceRel,
        anchor = if (formattedAnchor.startsWith(":")) formattedAnchor else "",
    )
}

private fun parseMarkdownBlocksImpl(text: String): List<RichMarkdownBlock> {
    val source = text.replace("\r\n", "\n").replace('\r', '\n')
    val lines = source.lines()
    val blocks = mutableListOf<RichMarkdownBlock>()
    val paragraph = mutableListOf<String>()
    val code = mutableListOf<String>()
    var inCode = false
    var fenceChar = '`'
    var fenceLen = 3
    var codeLang = ""

    fun parseQuoteBlock(rawLines: List<String>): RichMarkdownBlock {
        val strippedLines = rawLines.map {
            it.trimStart().removePrefix(">").removePrefix(" ")
        }
        val firstNonBlankIdx = strippedLines.indexOfFirst { it.isNotBlank() }
        if (firstNonBlankIdx >= 0) {
            val alertMatch = alertHeaderRegex.find(strippedLines[firstNonBlankIdx].trim())
            if (alertMatch != null) {
                val kind = alertMatch.groupValues[1].uppercase(Locale.ROOT)
                val inlineRest = alertMatch.groupValues[2].trim()
                val bodyLines = mutableListOf<String>()
                if (inlineRest.isNotBlank()) bodyLines += inlineRest
                bodyLines += strippedLines.drop(firstNonBlankIdx + 1)
                val alertBody = bodyLines.joinToString("\n").trim()
                return RichMarkdownBlock(
                    kind = RichBlockKind.Quote,
                    text = alertBody,
                    alertKind = kind,
                )
            }
        }
        return RichMarkdownBlock(
            kind = RichBlockKind.Quote,
            text = strippedLines.joinToString("\n").trim(),
        )
    }

    fun flushParagraph() {
        if (paragraph.isEmpty()) return
        val content = paragraph.joinToString("\n").trim()
        paragraph.clear()
        if (content.isBlank()) return
        val contentLines = content.lines()
        val isTable = contentLines.size > 1 && contentLines.all { it.count { c -> c == '|' } >= 2 }
        val isQuote = contentLines.all { it.trimStart().startsWith(">") }
        val isList = listItemRegex.matches(contentLines.first()) &&
            contentLines.all { listItemRegex.matches(it) || listContinuationRegex.matches(it) }
        val singleHeading = if (contentLines.size == 1) headingLineRegex.find(content) else null
        when {
            isTable -> blocks += RichMarkdownBlock(RichBlockKind.Table, content)
            isQuote -> blocks += parseQuoteBlock(contentLines)
            isList -> blocks += RichMarkdownBlock(RichBlockKind.List, content)
            singleHeading != null -> blocks += RichMarkdownBlock(
                kind = RichBlockKind.Text,
                text = singleHeading.groupValues[2].trim(),
                headingLevel = singleHeading.groupValues[1].length,
            )
            else -> blocks += RichMarkdownBlock(RichBlockKind.Text, content)
        }
    }

    fun flushCode() {
        val content = code.joinToString("\n").trimEnd()
        code.clear()
        val lang = codeLang
        codeLang = ""
        if (lang.equals("astmora-actions", ignoreCase = true)) {
            return
        }
        if (content.isNotBlank()) {
            blocks += RichMarkdownBlock(
                kind = RichBlockKind.Code,
                text = content,
                language = lang,
            )
        }
    }

    var index = 0
    while (index < lines.size) {
        val line = lines[index]
        val trimmed = line.trim()
        if (inCode) {
            if (isClosingFenceLine(line, fenceChar, fenceLen)) {
                flushCode()
                inCode = false
            } else {
                code += line
            }
            index += 1
            continue
        }

        val fenceOpen = fenceOpenRegex.find(line)
        if (fenceOpen != null) {
            flushParagraph()
            inCode = true
            val marker = fenceOpen.groupValues[1]
            fenceChar = marker[0]
            fenceLen = marker.length
            codeLang = fenceOpen.groupValues[2].trim().substringBefore(' ').trim()
            index += 1
            continue
        }

        val image = imageLineRegex.find(trimmed)
        if (image != null) {
            flushParagraph()
            blocks += RichMarkdownBlock(
                kind = RichBlockKind.Image,
                text = image.groupValues[2],
                alt = image.groupValues[1].trim(),
            )
            index += 1
            continue
        }

        val inTableCandidate = paragraph.isNotEmpty() && paragraph.all { it.count { c -> c == '|' } >= 2 }
        if (!inTableCandidate && ruleLineRegex.matches(line)) {
            flushParagraph()
            blocks += RichMarkdownBlock(RichBlockKind.Rule, "")
            index += 1
            continue
        }

        val heading = headingLineRegex.find(trimmed)
        if (heading != null) {
            flushParagraph()
            blocks += RichMarkdownBlock(
                kind = RichBlockKind.Text,
                text = heading.groupValues[2].trim(),
                headingLevel = heading.groupValues[1].length,
            )
            index += 1
            continue
        }

        if (trimmed.isEmpty()) {
            val paragraphIsList = paragraph.isNotEmpty() && listItemRegex.matches(paragraph.first())
            if (paragraphIsList) {
                var lookahead = index + 1
                while (lookahead < lines.size && lines[lookahead].trim().isEmpty()) {
                    lookahead += 1
                }
                val nextLine = lines.getOrNull(lookahead)
                if (nextLine != null &&
                    fenceOpenRegex.find(nextLine) == null &&
                    !ruleLineRegex.matches(nextLine) &&
                    headingLineRegex.find(nextLine.trim()) == null &&
                    (listItemRegex.matches(nextLine) || listContinuationRegex.matches(nextLine))
                ) {
                    index = lookahead
                    continue
                }
            }
            flushParagraph()
            index += 1
            continue
        }

        val prevFirst = paragraph.firstOrNull()
        val prevIsQuote = paragraph.lastOrNull()?.trimStart()?.startsWith(">") == true
        val currIsQuote = line.trimStart().startsWith(">")
        val prevInList = prevFirst != null && listItemRegex.matches(prevFirst)
        val currListStart = listItemRegex.matches(line)
        val currListContinuation = prevInList &&
            !currIsQuote &&
            line.count { it == '|' } < 2 &&
            listContinuationRegex.matches(line)

        if (paragraph.isNotEmpty()) {
            val quoteChanged = prevIsQuote != currIsQuote
            val listChanged = if (prevInList) {
                !currListStart && !currListContinuation
            } else {
                currListStart
            }
            if (quoteChanged || listChanged) {
                flushParagraph()
            }
        }
        paragraph += line
        index += 1
    }
    if (inCode) flushCode() else flushParagraph()
    if (blocks.isEmpty()) blocks += RichMarkdownBlock(RichBlockKind.Text, "")
    return blocks
}

/**
 * Markdown 块解析入口：**永不抛异常**。
 * 任何解析异常都记录到 [WorkbenchCrashLog] 并降级为单个纯文本块，保证组合期不会因为
 * 不受控的 `detail` 内容而整屏黑屏（工单 #4 / P0）。
 */
internal fun parseMarkdownBlocks(text: String): List<RichMarkdownBlock> =
    runCatching { parseMarkdownBlocksImpl(text) }
        .onFailure { WorkbenchCrashLog.record("parseMarkdownBlocks", it) }
        .getOrElse { listOf(RichMarkdownBlock(RichBlockKind.Text, text)) }

private val CODE_KEYWORDS = setOf(
    "abstract", "as", "async", "await", "break", "case", "catch", "class", "companion",
    "const", "continue", "crate", "data", "def", "default", "defer", "del", "do", "dyn",
    "elif", "else", "enum", "except", "export", "extends", "extern", "false", "False",
    "fi", "final", "finally", "fn", "for", "from", "fun", "function", "go", "if", "impl",
    "implements", "import", "in", "inner", "interface", "internal", "is", "lambda", "let",
    "loop", "match", "mod", "move", "mut", "namespace", "new", "nil", "None", "nonlocal",
    "not", "null", "object", "open", "operator", "or", "override", "package", "pass",
    "private", "protected", "pub", "public", "raise", "readonly", "ref", "return", "sealed",
    "SELECT", "select", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "SET",
    "DELETE", "CREATE", "TABLE", "INDEX", "ALTER", "DROP", "JOIN", "LEFT", "INNER", "ON",
    "GROUP", "ORDER", "BY", "HAVING", "LIMIT", "OFFSET", "AND", "OR", "NOT", "NULL",
    "self", "Self", "static", "struct", "super", "suspend", "switch", "then", "this",
    "throw", "throws", "trait", "true", "True", "try", "type", "typealias", "typeof",
    "unsafe", "use", "val", "var", "void", "when", "where", "while", "with", "yield",
)

private val BUILTIN_TYPES = setOf(
    "Any", "Array", "Boolean", "Byte", "ByteArray", "Char", "Double", "Float", "Int",
    "List", "Long", "Map", "MutableList", "MutableMap", "MutableSet", "Nothing", "Option",
    "Pair", "Result", "Set", "Short", "String", "Triple", "Unit", "Vec", "Box", "Arc",
    "Rc", "HashMap", "HashSet", "BTreeMap", "Path", "PathBuf", "Duration", "Instant",
    "Promise", "Record", "Partial", "Readonly", "Dict", "Tuple", "Optional", "Callable",
)

private val SYNTAX_REGEX = Regex(
    pattern = buildString {
        append("\"\"\"[\\s\\S]*?\"\"\"")
        append("|'''[\\s\\S]*?'''")
        append("|/\\*[\\s\\S]*?\\*/")
        append("|//[^\\n]*")
        append("|#\\[[A-Za-z_][^\\]\\n]*]")
        append("|#(?:[0-9A-Fa-f]{8}|[0-9A-Fa-f]{6}|[0-9A-Fa-f]{4}|[0-9A-Fa-f]{3})\\b")
        append("|(?:^|(?<=\\s))#[^\\n]*")
        append("|--\\s[^\\n]*")
        append("|\"(?:\\\\.|[^\"\\\\\\n])*\"")
        append("|'(?:\\\\.|[^'\\\\\\n])*'")
        append("|`(?:\\\\.|[^`\\\\\\n])*`")
        append("|\\$\\{[A-Za-z_][A-Za-z0-9_]*\\}")
        append("|\\$[A-Za-z_][A-Za-z0-9_]*")
        append("|@[A-Za-z_][A-Za-z0-9_.]*")
        append("|\\b(?:0x[0-9A-Fa-f_]+|0b[01_]+|\\d+(?:_\\d+)*(?:\\.\\d+)?(?:[eE][+-]?\\d+)?)\\b")
        append("|--[A-Za-z0-9][A-Za-z0-9_-]*")
        append("|\\b[A-Za-z_][A-Za-z0-9_]*!?")
    },
)

private val YAML_KEY_LINE_REGEX = Regex("""^(\s*-?\s*)([A-Za-z0-9_.-]+)(\s*:)(.*)$""")

/** 代码高亮入口：**永不抛异常**，异常时降级为无高亮纯文本（工单 #4 / P0）。 */
internal fun highlightCodeSyntax(
    code: String,
    language: String,
    dark: Boolean,
): AnnotatedString = runCatching { highlightCodeSyntaxImpl(code, language, dark) }
    .onFailure { WorkbenchCrashLog.record("highlightCodeSyntax", it) }
    .getOrElse { AnnotatedString(code) }

private fun highlightCodeSyntaxImpl(
    code: String,
    language: String,
    dark: Boolean,
): AnnotatedString {
    val commentColor = if (dark) Color(0xFF8B949E) else Color(0xFF6E7781)
    val stringColor = if (dark) Color(0xFFA5D6FF) else Color(0xFF0A3069)
    val keywordColor = if (dark) Color(0xFFFF7B72) else Color(0xFFCF222E)
    val numberColor = if (dark) Color(0xFF79C0FF) else Color(0xFF0550AE)
    val metaColor = if (dark) Color(0xFFD2A8FF) else Color(0xFF8250DF)
    val typeColor = if (dark) Color(0xFFFFA657) else Color(0xFF953800)
    val propertyColor = if (dark) Color(0xFF7EE787) else Color(0xFF116329)
    val diffAddFg = if (dark) Color(0xFF7EE787) else Color(0xFF1A7F37)
    val diffDelFg = if (dark) Color(0xFFFF7B72) else Color(0xFFCF222E)
    val diffAddBg = if (dark) Color(0x242EA043) else Color(0x1F2EA043)
    val diffDelBg = if (dark) Color(0x24F85149) else Color(0x1FF85149)

    val normLang = language.trim().lowercase(Locale.ROOT)
    if (normLang == "diff" || normLang == "patch") {
        return buildAnnotatedString {
            val lines = code.split('\n')
            lines.forEachIndexed { idx, line ->
                when {
                    line.startsWith("+++") || line.startsWith("---") || line.startsWith("@@") -> {
                        pushStyle(SpanStyle(color = metaColor, fontWeight = FontWeight.Medium))
                        append(line)
                        pop()
                    }
                    line.startsWith("+") -> {
                        pushStyle(SpanStyle(color = diffAddFg, background = diffAddBg))
                        append(line)
                        pop()
                    }
                    line.startsWith("-") -> {
                        pushStyle(SpanStyle(color = diffDelFg, background = diffDelBg))
                        append(line)
                        pop()
                    }
                    else -> append(line)
                }
                if (idx < lines.lastIndex) append('\n')
            }
        }
    }

    val isJson = normLang == "json" || normLang == "jsonc"
    val isYamlLike = normLang in setOf("yaml", "yml", "toml", "ini", "env", "properties")
    val isShellLike = normLang in setOf("sh", "bash", "zsh", "shell", "console")

    if (isYamlLike) {
        return buildAnnotatedString {
            val lines = code.split('\n')
            lines.forEachIndexed { idx, line ->
                val trimmed = line.trimStart()
                if (trimmed.startsWith("#")) {
                    pushStyle(SpanStyle(color = commentColor))
                    append(line)
                    pop()
                } else {
                    val m = YAML_KEY_LINE_REGEX.find(line)
                    if (m != null) {
                        append(m.groupValues[1])
                        pushStyle(SpanStyle(color = propertyColor, fontWeight = FontWeight.Medium))
                        append(m.groupValues[2])
                        pop()
                        append(m.groupValues[3])
                        append(highlightCodeSyntax(m.groupValues[4], "js", dark))
                    } else {
                        append(highlightCodeSyntax(line, "js", dark))
                    }
                }
                if (idx < lines.lastIndex) append('\n')
            }
        }
    }

    return buildAnnotatedString {
        var cursor = 0
        SYNTAX_REGEX.findAll(code).forEach { match ->
            if (match.range.first > cursor) {
                append(code.substring(cursor, match.range.first))
            }
            val token = match.value
            var nextIdx = match.range.last + 1
            while (nextIdx < code.length && (code[nextIdx] == ' ' || code[nextIdx] == '\t')) {
                nextIdx += 1
            }
            val nextNonSpace = code.getOrNull(nextIdx)
            val immediateNext = code.getOrNull(match.range.last + 1)
            val trailingColon = token.startsWith('"') && nextNonSpace == ':'

            val spanStyle: SpanStyle? = when {
                token.startsWith("\"\"\"") || token.startsWith("'''") ->
                    SpanStyle(color = stringColor)
                token.startsWith("/*") || token.startsWith("//") || token.startsWith("-- ") || token.startsWith("--\t") ->
                    SpanStyle(color = commentColor)
                token.startsWith("#[") ->
                    SpanStyle(color = metaColor)
                token.startsWith("#") &&
                    token.length in setOf(4, 5, 7, 9) &&
                    token.drop(1).all { it.isDigit() || it.lowercaseChar() in 'a'..'f' } ->
                    SpanStyle(color = numberColor)
                token.startsWith("#") && normLang !in setOf("c", "cpp", "h", "hpp", "rust", "rs") ->
                    SpanStyle(color = commentColor)
                token.startsWith('"') || token.startsWith('\'') || token.startsWith('`') ->
                    if (isJson && trailingColon) {
                        SpanStyle(color = propertyColor, fontWeight = FontWeight.Medium)
                    } else {
                        SpanStyle(color = stringColor)
                    }
                token.startsWith('$') ->
                    SpanStyle(color = typeColor)
                token.startsWith("--") ->
                    if (isShellLike || normLang.isEmpty()) SpanStyle(color = numberColor) else null
                token.startsWith('@') || token.endsWith('!') ->
                    SpanStyle(color = metaColor)
                token[0].isDigit() ->
                    SpanStyle(color = numberColor)
                token in CODE_KEYWORDS ->
                    SpanStyle(color = keywordColor, fontWeight = FontWeight.Medium)
                token in BUILTIN_TYPES || (token[0].isUpperCase() && token.any { it.isLowerCase() }) ->
                    SpanStyle(color = typeColor)
                immediateNext == '(' ->
                    SpanStyle(color = metaColor)
                else -> null
            }
            if (spanStyle != null) {
                pushStyle(spanStyle)
                append(token)
                pop()
            } else {
                append(token)
            }
            cursor = match.range.last + 1
        }
        if (cursor < code.length) {
            append(code.substring(cursor))
        }
    }
}

private enum class InlineTokenKind {
    Link,
    Code,
    Url,
    BoldItalic,
    Bold,
    Highlight,
    Strike,
    Italic,
}

private data class InlineTokenMatch(
    val kind: InlineTokenKind,
    val start: Int,
    val endExclusive: Int,
    val labelEnd: Int = -1,
)

private fun isBareUrlTerminator(c: Char): Boolean {
    if (c.isWhitespace()) return true
    if (c == '<' || c == '>' || c == '(' || c == ')' || c == '"' || c == '\'') return true
    val code = c.code
    return (code in 0x3000..0x303F) || (code in 0x4E00..0x9FFF) || (code in 0xFF00..0xFFEF)
}

private fun findClosingBackticks(source: String, openStart: Int, lineEnd: Int): Int {
    var ticks = 0
    while (openStart + ticks < lineEnd && source[openStart + ticks] == '`') {
        ticks++
    }
    if (ticks == 0) return -1
    var i = openStart + ticks
    var sawContent = false
    while (i < lineEnd) {
        if (source[i] == '`') {
            var closeTicks = 0
            while (i + closeTicks < lineEnd && source[i + closeTicks] == '`') {
                closeTicks++
            }
            if (sawContent && closeTicks >= ticks) {
                return i + closeTicks
            }
            sawContent = true
            i += closeTicks
        } else {
            sawContent = true
            i++
        }
    }
    return -1
}

private fun scanBalancedLinkUrlEnd(source: String, urlStart: Int, lineEnd: Int): Int {
    var i = urlStart
    var parenDepth = 0
    while (i < lineEnd) {
        val c = source[i]
        if (c.isWhitespace()) return -1
        when (c) {
            '(' -> {
                if (parenDepth > 0) return -1
                parenDepth = 1
            }
            ')' -> {
                if (parenDepth == 0) {
                    return if (i > urlStart) i else -1
                }
                parenDepth = 0
            }
        }
        i++
    }
    return -1
}

private fun findClosingDelimiter(
    source: String,
    contentStart: Int,
    lineEnd: Int,
    delim: String,
    disallowBoundarySpace: Boolean,
): Int {
    if (contentStart >= lineEnd) return -1
    if (disallowBoundarySpace && source[contentStart].isWhitespace()) return -2
    val dLen = delim.length
    var i = contentStart
    while (i + dLen <= lineEnd) {
        val c = source[i]
        if (c == '`') {
            val codeEnd = findClosingBackticks(source, i, lineEnd)
            if (codeEnd > i) {
                i = codeEnd
                continue
            }
        }
        if (i > contentStart && source.regionMatches(i, delim, 0, dLen)) {
            if (!disallowBoundarySpace || !source[i - 1].isWhitespace()) {
                return i + dLen
            }
        }
        i++
    }
    return -1
}

/**
 * Strict O(N) linear-time inline markdown scanner.
 * Replaces backtracking regexes (which caused O(2^N) ReDoS ANRs on unclosed streaming links/backticks).
 */
private fun scanInlineMarkdownTokens(source: String): List<InlineTokenMatch> {
    val len = source.length
    if (len == 0) return emptyList()
    val tokens = mutableListOf<InlineTokenMatch>()
    var pos = 0
    var lineEnd = source.indexOf('\n').let { if (it < 0) len else it }
    // Negative-result watermarks per line to guarantee strict O(N) even on pathological inputs.
    var noLinkUntil = -1
    var noCodeUntil = -1
    var noBoldItalicUntil = -1
    var noBoldUntil = -1
    var noHighlightUntil = -1
    var noStrikeUntil = -1
    var noItalicUntil = -1

    while (pos < len) {
        if (pos >= lineEnd) {
            pos = lineEnd + 1
            if (pos >= len) break
            lineEnd = source.indexOf('\n', pos).let { if (it < 0) len else it }
            continue
        }
        val c = source[pos]
        when (c) {
            '[' -> {
                if (pos >= noLinkUntil) {
                    var i = pos + 1
                    var foundCloseBracket = -1
                    while (i < lineEnd) {
                        val ch = source[i]
                        if (ch == '`') {
                            val codeEnd = findClosingBackticks(source, i, lineEnd)
                            if (codeEnd > i) {
                                i = codeEnd
                                continue
                            }
                        } else if (ch == ']') {
                            if (i > pos + 1 && i + 1 < lineEnd && source[i + 1] == '(') {
                                foundCloseBracket = i
                            }
                            break
                        }
                        i++
                    }
                    if (foundCloseBracket > pos + 1) {
                        val urlEnd = scanBalancedLinkUrlEnd(source, foundCloseBracket + 2, lineEnd)
                        if (urlEnd > foundCloseBracket + 2) {
                            tokens += InlineTokenMatch(
                                kind = InlineTokenKind.Link,
                                start = pos,
                                endExclusive = urlEnd + 1,
                                labelEnd = foundCloseBracket,
                            )
                            pos = urlEnd + 1
                            continue
                        }
                    } else if (i >= lineEnd) {
                        noLinkUntil = lineEnd
                    }
                }
                pos++
            }
            '`' -> {
                if (pos >= noCodeUntil) {
                    val codeEnd = findClosingBackticks(source, pos, lineEnd)
                    if (codeEnd > pos) {
                        tokens += InlineTokenMatch(InlineTokenKind.Code, pos, codeEnd)
                        pos = codeEnd
                        continue
                    } else {
                        noCodeUntil = lineEnd
                    }
                }
                pos++
            }
            'h' -> {
                if (source.regionMatches(pos, "https://", 0, 8) ||
                    source.regionMatches(pos, "http://", 0, 7)
                ) {
                    val prefixLen = if (source[pos + 4] == 's') 8 else 7
                    var end = pos + prefixLen
                    while (end < lineEnd && !isBareUrlTerminator(source[end])) {
                        end++
                    }
                    if (end > pos + prefixLen) {
                        tokens += InlineTokenMatch(InlineTokenKind.Url, pos, end)
                        pos = end
                        continue
                    }
                }
                pos++
            }
            '*' -> {
                val hasThree = pos + 2 < lineEnd && source[pos + 1] == '*' && source[pos + 2] == '*'
                val hasTwo = pos + 1 < lineEnd && source[pos + 1] == '*'
                if (hasThree && pos >= noBoldItalicUntil) {
                    val end = findClosingDelimiter(source, pos + 3, lineEnd, "***", false)
                    if (end > pos + 6) {
                        tokens += InlineTokenMatch(InlineTokenKind.BoldItalic, pos, end)
                        pos = end
                        continue
                    } else {
                        noBoldItalicUntil = lineEnd
                    }
                }
                if (hasTwo && pos >= noBoldUntil) {
                    val end = findClosingDelimiter(source, pos + 2, lineEnd, "**", false)
                    if (end > pos + 4) {
                        tokens += InlineTokenMatch(InlineTokenKind.Bold, pos, end)
                        pos = end
                        continue
                    } else {
                        noBoldUntil = lineEnd
                    }
                }
                if (!hasTwo && pos >= noItalicUntil) {
                    val end = findClosingDelimiter(source, pos + 1, lineEnd, "*", true)
                    if (end > pos + 2) {
                        tokens += InlineTokenMatch(InlineTokenKind.Italic, pos, end)
                        pos = end
                        continue
                    } else if (end == -1) {
                        noItalicUntil = lineEnd
                    }
                }
                pos++
            }
            '=' -> {
                if (pos + 1 < lineEnd && source[pos + 1] == '=' && pos >= noHighlightUntil) {
                    val end = findClosingDelimiter(source, pos + 2, lineEnd, "==", false)
                    if (end > pos + 4) {
                        tokens += InlineTokenMatch(InlineTokenKind.Highlight, pos, end)
                        pos = end
                        continue
                    } else {
                        noHighlightUntil = lineEnd
                    }
                }
                pos++
            }
            '~' -> {
                if (pos + 1 < lineEnd && source[pos + 1] == '~' && pos >= noStrikeUntil) {
                    val end = findClosingDelimiter(source, pos + 2, lineEnd, "~~", false)
                    if (end > pos + 4) {
                        tokens += InlineTokenMatch(InlineTokenKind.Strike, pos, end)
                        pos = end
                        continue
                    } else {
                        noStrikeUntil = lineEnd
                    }
                }
                pos++
            }
            else -> pos++
        }
    }
    return tokens
}

internal fun stripInlineMarkdownLinear(text: String): String {
    if (text.isEmpty()) return ""
    val tokens = scanInlineMarkdownTokens(text)
    if (tokens.isEmpty()) return text
    return buildString(text.length) {
        var cursor = 0
        for (tok in tokens) {
            if (tok.start > cursor) append(text, cursor, tok.start)
            when (tok.kind) {
                InlineTokenKind.Link -> {
                    val rawLabel = text.substring(tok.start + 1, tok.labelEnd).trim()
                    append(stripInlineMarkdownLinear(rawLabel))
                }
                InlineTokenKind.Code -> {
                    var ticks = 0
                    while (tok.start + ticks < tok.endExclusive && text[tok.start + ticks] == '`') ticks++
                    val innerStart = (tok.start + ticks).coerceAtMost(tok.endExclusive)
                    val innerEnd = (tok.endExclusive - ticks).coerceAtLeast(innerStart)
                    append(text, innerStart, innerEnd)
                }
                InlineTokenKind.Url -> append(text, tok.start, tok.endExclusive)
                InlineTokenKind.BoldItalic -> append(stripInlineMarkdownLinear(text.substring(tok.start + 3, tok.endExclusive - 3)))
                InlineTokenKind.Bold, InlineTokenKind.Highlight, InlineTokenKind.Strike ->
                    append(stripInlineMarkdownLinear(text.substring(tok.start + 2, tok.endExclusive - 2)))
                InlineTokenKind.Italic -> append(stripInlineMarkdownLinear(text.substring(tok.start + 1, tok.endExclusive - 1)))
            }
            cursor = tok.endExclusive
        }
        if (cursor < text.length) append(text, cursor, text.length)
    }
}

/** 行内富文本入口：**永不抛异常**，异常时降级为纯文本 AnnotatedString（工单 #4 / P0）。 */
internal fun inlineRichMarkdown(
    text: String,
    color: Color,
    codeColor: Color,
    nested: Boolean = false,
    codeBg: Color = Color.Transparent,
    linkColor: Color = Color(0xFF5179B0),
    boldColor: Color = color,
    highlightBg: Color = Color(0x36F59E0B),
    depth: Int = if (nested) 1 else 0,
    onFileLinkClick: ((cleanPath: String, workspaceRelativePath: String?) -> Unit)? = null,
): AnnotatedString = runCatching {
    inlineRichMarkdownImpl(
        text = text,
        color = color,
        codeColor = codeColor,
        nested = nested,
        codeBg = codeBg,
        linkColor = linkColor,
        boldColor = boldColor,
        highlightBg = highlightBg,
        depth = depth,
        onFileLinkClick = onFileLinkClick,
    )
}.onFailure { WorkbenchCrashLog.record("inlineRichMarkdown", it) }
    .getOrElse { AnnotatedString(text) }

private fun inlineRichMarkdownImpl(
    text: String,
    color: Color,
    codeColor: Color,
    nested: Boolean = false,
    codeBg: Color = Color.Transparent,
    linkColor: Color = Color(0xFF5179B0),
    boldColor: Color = color,
    highlightBg: Color = Color(0x36F59E0B),
    depth: Int = if (nested) 1 else 0,
    onFileLinkClick: ((cleanPath: String, workspaceRelativePath: String?) -> Unit)? = null,
): AnnotatedString {
    val source = if (text.contains('#')) text.replace(headingPrefixRegex, "") else text
    val canRecurse = depth < 4
    val matches = scanInlineMarkdownTokens(source)
    return buildAnnotatedString {
        var cursor = 0
        matches.forEach { match ->
            if (match.start < cursor) return@forEach
            var consumedAfterMatch = 0
            if (match.start > cursor) {
                append(breakLongTokens(source.substring(cursor, match.start)))
            }
            val token = source.substring(match.start, match.endExclusive)
            when (match.kind) {
                InlineTokenKind.Link -> {
                    val rawLabel = source.substring(match.start + 1, match.labelEnd).trim()
                    val rawUrl = source.substring(match.labelEnd + 2, match.endExclusive - 1).trim()
                    if (rawLabel.isNotEmpty() && rawUrl.isNotEmpty()) {
                        val isCodeLabel = rawLabel.startsWith("`") && rawLabel.endsWith("`") && rawLabel.length >= 2
                        val cleanLabel = if (isCodeLabel) rawLabel.trim('`') else rawLabel
                        when {
                            rawUrl.startsWith("http://", ignoreCase = true) ||
                                rawUrl.startsWith("https://", ignoreCase = true) -> {
                                withLink(
                                    LinkAnnotation.Url(
                                        url = rawUrl,
                                        styles = TextLinkStyles(
                                            style = SpanStyle(
                                                color = linkColor,
                                                fontWeight = FontWeight.Medium,
                                                fontFamily = if (isCodeLabel) FontFamily.Monospace else null,
                                                background = if (isCodeLabel) codeBg else Color.Transparent,
                                                textDecoration = TextDecoration.Underline,
                                            ),
                                        ),
                                    ),
                                ) {
                                    append(cleanLabel)
                                }
                            }
                            rawUrl.startsWith("file://", ignoreCase = true) ||
                                rawUrl.startsWith("/") ||
                                rawUrl.startsWith("./") ||
                                rawUrl.startsWith("../") -> {
                                val parsed = parseFileReference(rawUrl)
                                val displayLabel = buildString {
                                    if (codeBg != Color.Transparent) append('\u200A')
                                    append(cleanLabel)
                                    if (parsed.anchor.isNotEmpty() && !cleanLabel.contains(parsed.anchor)) {
                                        append(parsed.anchor)
                                    }
                                    if (codeBg != Color.Transparent) append('\u200A')
                                }
                                withLink(
                                    LinkAnnotation.Clickable(
                                        tag = parsed.cleanPath,
                                        styles = TextLinkStyles(
                                            style = SpanStyle(
                                                color = codeColor,
                                                background = codeBg,
                                                fontFamily = FontFamily.Monospace,
                                                fontSize = 13.5.sp,
                                                fontWeight = FontWeight.Medium,
                                                textDecoration = TextDecoration.Underline,
                                            ),
                                        ),
                                        linkInteractionListener = {
                                            onFileLinkClick?.invoke(parsed.cleanPath, parsed.workspaceRelativePath)
                                        },
                                    ),
                                ) {
                                    append(displayLabel)
                                }
                            }
                            else -> {
                                pushStyle(
                                    SpanStyle(
                                        color = linkColor,
                                        fontWeight = FontWeight.Medium,
                                    ),
                                )
                                append(cleanLabel)
                                pop()
                            }
                        }
                    } else {
                        append(breakLongTokens(token))
                    }
                }
                InlineTokenKind.Code -> {
                    val tickCount = token.takeWhile { it == '`' }.length
                    val codeContent = token.drop(tickCount).dropLast(tickCount)
                    val trailingPunctuation = source
                        .getOrNull(match.endExclusive)
                        ?.takeIf { it in ",，;；" }
                    pushStyle(
                        SpanStyle(
                            fontFamily = FontFamily.Monospace,
                            fontSize = 13.5.sp,
                            fontWeight = FontWeight.Medium,
                            background = codeBg,
                            color = codeColor,
                        ),
                    )
                    if (codeBg != Color.Transparent) append('\u200A')
                    append(breakLongTokens(codeContent))
                    if (codeBg != Color.Transparent) append('\u200A')
                    pop()
                    if (trailingPunctuation != null) {
                        append(trailingPunctuation)
                        consumedAfterMatch = 1
                    }
                }
                InlineTokenKind.Url -> {
                    val cleanUrl = token.trimEnd('.', ',', ';', ')', ']', '>', '。', '，', '；')
                    consumedAfterMatch = -(token.length - cleanUrl.length)
                    withLink(
                        LinkAnnotation.Url(
                            url = cleanUrl,
                            styles = TextLinkStyles(
                                style = SpanStyle(
                                    color = linkColor,
                                    textDecoration = TextDecoration.Underline,
                                ),
                            ),
                        ),
                    ) {
                        append(cleanUrl)
                    }
                }
                InlineTokenKind.BoldItalic -> if (canRecurse) {
                    pushStyle(
                        SpanStyle(
                            fontWeight = FontWeight.Bold,
                            fontStyle = FontStyle.Italic,
                            color = boldColor,
                        ),
                    )
                    append(
                        inlineRichMarkdown(
                            text = token.removePrefix("***").removeSuffix("***"),
                            color = boldColor,
                            codeColor = codeColor,
                            nested = true,
                            codeBg = codeBg,
                            linkColor = linkColor,
                            boldColor = boldColor,
                            highlightBg = highlightBg,
                            depth = depth + 1,
                            onFileLinkClick = onFileLinkClick,
                        ),
                    )
                    pop()
                } else {
                    append(breakLongTokens(token))
                }
                InlineTokenKind.Bold -> if (canRecurse) {
                    pushStyle(SpanStyle(fontWeight = FontWeight.Bold, color = boldColor))
                    append(
                        inlineRichMarkdown(
                            text = token.removePrefix("**").removeSuffix("**"),
                            color = boldColor,
                            codeColor = codeColor,
                            nested = true,
                            codeBg = codeBg,
                            linkColor = linkColor,
                            boldColor = boldColor,
                            highlightBg = highlightBg,
                            depth = depth + 1,
                            onFileLinkClick = onFileLinkClick,
                        ),
                    )
                    pop()
                } else {
                    append(breakLongTokens(token))
                }
                InlineTokenKind.Highlight -> if (canRecurse) {
                    pushStyle(
                        SpanStyle(
                            fontWeight = FontWeight.SemiBold,
                            color = boldColor,
                            background = highlightBg,
                        ),
                    )
                    append(
                        inlineRichMarkdown(
                            text = token.removePrefix("==").removeSuffix("=="),
                            color = boldColor,
                            codeColor = codeColor,
                            nested = true,
                            codeBg = codeBg,
                            linkColor = linkColor,
                            boldColor = boldColor,
                            highlightBg = highlightBg,
                            depth = depth + 1,
                            onFileLinkClick = onFileLinkClick,
                        ),
                    )
                    pop()
                } else {
                    append(breakLongTokens(token))
                }
                InlineTokenKind.Strike -> if (canRecurse) {
                    pushStyle(SpanStyle(textDecoration = TextDecoration.LineThrough))
                    append(
                        inlineRichMarkdown(
                            text = token.removePrefix("~~").removeSuffix("~~"),
                            color = color,
                            codeColor = codeColor,
                            nested = true,
                            codeBg = codeBg,
                            linkColor = linkColor,
                            boldColor = boldColor,
                            highlightBg = highlightBg,
                            depth = depth + 1,
                            onFileLinkClick = onFileLinkClick,
                        ),
                    )
                    pop()
                } else {
                    append(breakLongTokens(token))
                }
                InlineTokenKind.Italic -> if (canRecurse) {
                    pushStyle(SpanStyle(fontStyle = FontStyle.Italic))
                    append(
                        inlineRichMarkdown(
                            text = token.removePrefix("*").removeSuffix("*"),
                            color = color,
                            codeColor = codeColor,
                            nested = true,
                            codeBg = codeBg,
                            linkColor = linkColor,
                            boldColor = boldColor,
                            highlightBg = highlightBg,
                            depth = depth + 1,
                            onFileLinkClick = onFileLinkClick,
                        ),
                    )
                    pop()
                } else {
                    append(breakLongTokens(token))
                }
            }
            cursor = match.endExclusive + consumedAfterMatch
        }
        if (cursor < source.length) {
            append(breakLongTokens(source.substring(cursor)))
        }
    }
}

@Composable
private fun rememberInlineRichMarkdown(
    text: String,
    color: Color,
    codeColor: Color,
    codeBg: Color,
    linkColor: Color,
    boldColor: Color,
    highlightBg: Color,
    onFileLinkClick: (String, String?) -> Unit,
): AnnotatedString = remember(text, color, codeColor, codeBg, linkColor, boldColor, highlightBg, onFileLinkClick) {
    inlineRichMarkdown(
        text = text,
        color = color,
        codeColor = codeColor,
        codeBg = codeBg,
        linkColor = linkColor,
        boldColor = boldColor,
        highlightBg = highlightBg,
        onFileLinkClick = onFileLinkClick,
    )
}

private val cjkClosingPunctuation = "，。；：？！、）】」》”’…—"
private val cjkOpeningPunctuation = "（【「《“‘"

private fun protectCjkLineBreaks(text: String): String {
    val wordJoiner = '\u2060'
    return buildString {
        text.forEach { char ->
            if (char in cjkClosingPunctuation && lastOrNull() != wordJoiner) {
                append(wordJoiner)
            }
            append(char)
            if (char in cjkOpeningPunctuation) append(wordJoiner)
        }
    }
}

private fun breakLongTokens(text: String): String {
    if (text.isEmpty()) return ""
    return text
        .let(::protectCjkLineBreaks)
        .replace(longTokenRegex) { match ->
            buildString {
                var previous: Char? = null
                match.value.forEach { char ->
                    append(char)
                    val semanticBreak = previous?.let { "=:/_-.?&".contains(it) } == true
                    if (semanticBreak) append('\u200B')
                    previous = char
                }
            }
        }
}

private fun isChromaticAccent(c: Color): Boolean {
    val maxChannel = max(c.red, max(c.green, c.blue))
    val minChannel = min(c.red, min(c.green, c.blue))
    return (maxChannel - minChannel) >= 0.12f
}

@Composable
internal fun MarkdownText(
    text: String,
    color: Color,
    modifier: Modifier = Modifier,
    codeColor: Color? = null,
    roomy: Boolean = false,
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()
    val openWorkspaceFile = LocalOpenWorkspaceFile.current
    val dark = colors.background.luminance() <= 0.5f

    val resolvedCodeColor = codeColor ?: when {
        dark && isChromaticAccent(colors.brandBright) -> colors.brandBright
        dark -> Color(0xFF79C0FF)
        isChromaticAccent(colors.brand) -> colors.brand
        else -> Color(0xFF0550AE)
    }
    val resolvedLinkColor = when {
        dark && isChromaticAccent(colors.brandBright) -> colors.brandBright
        dark -> Color(0xFF58A6FF)
        isChromaticAccent(colors.brand) -> colors.brand
        else -> Color(0xFF0969DA)
    }
    val resolvedBoldColor = if (dark) {
        if (abs(color.luminance() - 1f) < 0.03f) Color.White else Color(0xFFFFFFFF)
    } else {
        Color(0xFF090B0E)
    }
    val resolvedInlineCodeBg = if (dark) {
        Color(0xFF232831)
    } else {
        Color(0xFFEDF1F5)
    }
    val resolvedHighlightBg = if (dark) {
        Color(0x38F59E0B)
    } else {
        Color(0x45FDE047)
    }
    val onFileTap: (String, String?) -> Unit = remember(openWorkspaceFile, copyText, context, haptics) {
        { cleanPath, workspaceRel ->
            haptics.tick()
            if (workspaceRel != null && openWorkspaceFile != null) {
                openWorkspaceFile(workspaceRel)
            } else {
                copyText(cleanPath)
                Toast.makeText(context, "已复制文件路径：$cleanPath", Toast.LENGTH_SHORT).show()
            }
        }
    }
    val blocks = remember(text) { parseMarkdownBlocks(text) }

    Column(
        verticalArrangement = Arrangement.spacedBy(if (roomy) 10.dp else 8.dp),
        modifier = modifier,
    ) {
        blocks.forEachIndexed { index, block ->
            when (block.kind) {
                RichBlockKind.Code -> {
                    val codeText = block.text
                    val showChrome = remember(codeText, block.language) {
                        block.language.isNotBlank() ||
                            codeText.length > 44 ||
                            codeText.lines().size > 1 ||
                            codeText.lines().any { it.length > 34 }
                    }
                    val trimmed = codeText.trim()
                    val isJson = block.language.equals("json", ignoreCase = true) ||
                        trimmed.startsWith("{") ||
                        (trimmed.contains("{") && trimmed.contains("}") && trimmed.indexOf("{") < 80)
                    RichMarkdownCodeBlock(
                        code = codeText,
                        language = block.language.ifBlank { if (isJson) "json" else "" },
                        showChrome = showChrome,
                        dark = dark,
                    )
                }
                RichBlockKind.Table -> RichMarkdownTable(
                    text = block.text,
                    color = color,
                    codeColor = resolvedCodeColor,
                    boldColor = resolvedBoldColor,
                    inlineCodeBg = resolvedInlineCodeBg,
                    linkColor = resolvedLinkColor,
                    highlightBg = resolvedHighlightBg,
                    onFileLinkClick = onFileTap,
                )
                RichBlockKind.List -> RichMarkdownList(
                    text = block.text,
                    color = color,
                    codeColor = resolvedCodeColor,
                    boldColor = resolvedBoldColor,
                    inlineCodeBg = resolvedInlineCodeBg,
                    linkColor = resolvedLinkColor,
                    highlightBg = resolvedHighlightBg,
                    roomy = roomy,
                    onFileLinkClick = onFileTap,
                )
                RichBlockKind.Quote -> RichMarkdownQuote(
                    text = block.text,
                    alertKind = block.alertKind,
                    codeColor = resolvedCodeColor,
                    boldColor = resolvedBoldColor,
                    inlineCodeBg = resolvedInlineCodeBg,
                    linkColor = resolvedLinkColor,
                    highlightBg = resolvedHighlightBg,
                    roomy = roomy,
                    onFileLinkClick = onFileTap,
                )
                RichBlockKind.Rule -> Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = 6.dp)
                        .height(1.dp)
                        .background(colors.border.copy(alpha = 0.85f)),
                )
                RichBlockKind.Image -> DisableSelection {
                    RichMarkdownRemoteImage(
                        url = block.text,
                        alt = block.alt,
                    )
                }
                RichBlockKind.Text -> {
                    val heading = block.headingLevel
                    val headingTopPad = if (heading in 1..3 && index > 0) 8.dp else 0.dp
                    val resolvedTextColor = if (heading > 0) resolvedBoldColor else color
                    Column(modifier = Modifier.padding(top = headingTopPad)) {
                        Text(
                            text = rememberInlineRichMarkdown(
                                text = block.text,
                                color = resolvedTextColor,
                                codeColor = resolvedCodeColor,
                                codeBg = resolvedInlineCodeBg,
                                linkColor = resolvedLinkColor,
                                boldColor = resolvedBoldColor,
                                highlightBg = resolvedHighlightBg,
                                onFileLinkClick = onFileTap,
                            ),
                            color = resolvedTextColor,
                            style = TextStyle(
                                fontSize = when {
                                    heading == 1 -> 20.sp
                                    heading == 2 -> 18.sp
                                    heading == 3 -> 16.5.sp
                                    heading > 0 -> 15.5.sp
                                    roomy -> 15.5.sp
                                    else -> 14.5.sp
                                },
                                lineHeight = when {
                                    heading == 1 -> 28.sp
                                    heading in 2..3 -> 25.5.sp
                                    heading > 0 -> 24.sp
                                    roomy -> 25.5.sp
                                    else -> 22.5.sp
                                },
                                fontWeight = when {
                                    heading in 1..3 -> FontWeight.Bold
                                    heading > 0 -> FontWeight.SemiBold
                                    else -> null
                                },
                                lineBreak = richLineBreak,
                            ),
                        )
                        if (heading in 1..2) {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(top = 5.dp)
                                    .height(1.dp)
                                    .background(colors.border.copy(alpha = 0.65f)),
                            )
                        }
                    }
                }
            }
        }
    }
}

/**
 * 富文本安全渲染：任何解析异常都不会让整屏消失。
 *
 * 工单 #4 P0：详情页曾因不受控的 `detail` 富文本渲染异常整屏黑屏且 Back 失效。
 * 注意：Compose 编译器禁止在组合调用点外包 try/catch（"Try catch is not supported around
 * composable function invocations"），因此这里改为**源头不抛**：
 * 解析链路全部改为永不抛异常的纯函数（见 [parseMarkdownBlocks] / [inlineRichMarkdown] /
 * [highlightCodeSyntax]），并在组合前先做一次预检；预检失败或内容异常时直接降级为可选纯文本。
 */
@Composable
internal fun SafeMarkdownText(
    text: String,
    color: Color,
    modifier: Modifier = Modifier,
    roomy: Boolean = false,
    onFallback: (Throwable) -> Unit = {},
) {
    val probe = remember(text) { WorkbenchMarkdownGuard.probe(text) }
    if (probe != null) {
        onFallback(probe)
        PlainMarkdownFallback(text = text, color = color, modifier = modifier, throwable = probe)
        return
    }
    MarkdownText(text = text, color = color, modifier = modifier, roomy = roomy)
}

/** 预检：在组合之前把整条解析链路跑一遍，任何异常都提前拦下并降级为纯文本。 */
internal object WorkbenchMarkdownGuard {
    fun probe(text: String): Throwable? = runCatching {
        val blocks = parseMarkdownBlocks(text)
        blocks.forEach { block ->
            inlineRichMarkdown(
                text = block.text,
                color = Color.Black,
                codeColor = Color.Gray,
                linkColor = Color.Blue,
            )
            highlightCodeSyntax(block.text, block.language, dark = true)
        }
    }.exceptionOrNull()?.also { WorkbenchCrashLog.record("markdown-probe", it) }
}

@Composable
private fun PlainMarkdownFallback(
    text: String,
    color: Color,
    modifier: Modifier = Modifier,
    throwable: Throwable? = null,
) {
    val colors = LocalWorkbenchColors.current
    Column(
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = modifier.fillMaxWidth(),
    ) {
        Text(
            text = "富文本渲染失败，已切换纯文本显示。",
            color = colors.mutedForeground,
            fontSize = 12.sp,
        )
        SelectionContainer {
            Text(
                text = text,
                color = color,
                fontSize = 14.5.sp,
                lineHeight = 22.sp,
            )
        }
        if (throwable != null) {
            Text(
                text = "${throwable::class.java.simpleName}: ${throwable.message.orEmpty().take(160)}",
                color = colors.extraMuted,
                fontSize = 11.sp,
                fontFamily = FontFamily.Monospace,
            )
        }
    }
}

@Composable
private fun RichMarkdownQuote(
    text: String,
    alertKind: String,
    codeColor: Color,
    boldColor: Color,
    inlineCodeBg: Color,
    linkColor: Color,
    highlightBg: Color,
    roomy: Boolean,
    onFileLinkClick: (String, String?) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val dark = colors.background.luminance() <= 0.5f
    if (alertKind.isNotBlank()) {
        val (accentColor, label, iconRes) = when (alertKind) {
            "TIP" -> Triple(if (dark) Color(0xFF3FB950) else Color(0xFF1A7F37), "建议", R.drawable.ic_lucide_sparkles)
            "IMPORTANT" -> Triple(if (dark) Color(0xFFA371F7) else Color(0xFF8250DF), "重要", R.drawable.ic_lucide_sparkles)
            "WARNING" -> Triple(if (dark) Color(0xFFD29922) else Color(0xFF9A6700), "注意", R.drawable.ic_lucide_circle_dot)
            "CAUTION" -> Triple(if (dark) Color(0xFFF85149) else Color(0xFFCF222E), "警告", R.drawable.ic_lucide_shield_check)
            else -> Triple(if (dark) Color(0xFF58A6FF) else Color(0xFF0969DA), "提示", R.drawable.ic_lucide_bell)
        }
        Column(
            verticalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(10.dp))
                .background(accentColor.copy(alpha = if (dark) 0.10f else 0.08f))
                .border(1.dp, accentColor.copy(alpha = 0.28f), RoundedCornerShape(10.dp))
                .padding(horizontal = 12.dp, vertical = 9.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp),
            ) {
                Icon(
                    painter = painterResource(iconRes),
                    contentDescription = null,
                    tint = accentColor,
                    modifier = Modifier.size(13.dp),
                )
                Text(
                    text = label,
                    color = accentColor,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Bold,
                    lineHeight = 16.sp,
                )
            }
            if (text.isNotBlank()) {
                Text(
                    text = rememberInlineRichMarkdown(
                        text = text,
                        color = colors.foreground,
                        codeColor = codeColor,
                        codeBg = inlineCodeBg,
                        linkColor = linkColor,
                        boldColor = boldColor,
                        highlightBg = highlightBg,
                        onFileLinkClick = onFileLinkClick,
                    ),
                    color = colors.foreground,
                    fontSize = if (roomy) 14.5.sp else 14.sp,
                    lineHeight = 22.sp,
                )
            }
        }
        return
    }

    val quoteTextColor = colors.foreground.copy(alpha = 0.88f)
    Row(
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier
            .fillMaxWidth()
            .height(IntrinsicSize.Min)
            .clip(RoundedCornerShape(topEnd = 8.dp, bottomEnd = 8.dp))
            .background(colors.muted.copy(alpha = 0.35f))
            .padding(start = 2.dp, end = 10.dp, top = 6.dp, bottom = 6.dp),
    ) {
        Box(
            modifier = Modifier
                .width(3.dp)
                .fillMaxHeight()
                .clip(RoundedCornerShape(999.dp))
                .background(linkColor.copy(alpha = 0.72f)),
        )
        Text(
            text = rememberInlineRichMarkdown(
                text = text,
                color = quoteTextColor,
                codeColor = codeColor,
                codeBg = inlineCodeBg,
                linkColor = linkColor,
                boldColor = boldColor,
                highlightBg = highlightBg,
                onFileLinkClick = onFileLinkClick,
            ),
            color = quoteTextColor,
            fontSize = if (roomy) 14.5.sp else 14.sp,
            lineHeight = 22.5.sp,
            modifier = Modifier.weight(1f),
        )
    }
}

@Composable
private fun RichMarkdownCodeBlock(
    code: String,
    language: String,
    showChrome: Boolean,
    dark: Boolean,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()
    var copied by remember(code) { mutableStateOf(false) }
    var wrapLines by remember(code) { mutableStateOf(false) }
    val allLines = remember(code) { code.lines() }
    val lineCount = allLines.size
    val foldable = lineCount > 22
    var expandedCode by remember(code) { mutableStateOf(!foldable) }
    val displayCode = remember(code, foldable, expandedCode) {
        if (foldable && !expandedCode) allLines.take(18).joinToString("\n") else code
    }
    val scrollState = rememberScrollState()
    val highlighted = remember(displayCode, language, dark) {
        highlightCodeSyntax(displayCode, language, dark)
    }
    val showStartFade by remember { derivedStateOf { !wrapLines && scrollState.value > 0 } }
    val showEndFade by remember(wrapLines) {
        derivedStateOf {
            !wrapLines && scrollState.maxValue > 0 && scrollState.value < scrollState.maxValue
        }
    }
    val canWrapToggle = remember(code) {
        code.length > 48 || code.lines().any { it.length > 36 }
    }
    val wrapBg by animateColorAsState(
        targetValue = if (wrapLines) colors.accent else Color.Transparent,
        animationSpec = tween(150),
        label = "code-wrap-bg",
    )

    LaunchedEffect(copied) {
        if (copied) {
            delay(1200)
            copied = false
        }
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(colors.codeBg)
            .border(1.dp, colors.border, RoundedCornerShape(12.dp))
            .animateContentSize(
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            ),
    ) {
        if (showChrome) {
            DisableSelection {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(colors.card.copy(alpha = 0.92f))
                        .padding(start = 12.dp, end = 8.dp, top = 6.dp, bottom = 6.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            text = language.trim().ifBlank { "code" }.lowercase(Locale.ROOT),
                            color = colors.mutedForeground,
                            fontSize = 11.5.sp,
                            lineHeight = 14.sp,
                            fontFamily = FontFamily.Monospace,
                            fontWeight = FontWeight.Medium,
                        )
                        if (lineCount > 1) {
                            Text(
                                text = "$lineCount 行",
                                color = colors.extraMuted,
                                fontSize = 10.5.sp,
                                fontFamily = FontFamily.Monospace,
                            )
                        }
                    }
                    Spacer(modifier = Modifier.weight(1f))
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        if (canWrapToggle) {
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(6.dp))
                                    .background(wrapBg)
                                    .bouncyClickable(pressedScale = 0.94f) {
                                        haptics.tick()
                                        wrapLines = !wrapLines
                                    }
                                    .padding(horizontal = 7.dp, vertical = 4.dp),
                            ) {
                                Text(
                                    text = if (wrapLines) "已换行" else "自动换行",
                                    color = if (wrapLines) colors.foreground else colors.mutedForeground,
                                    fontSize = 11.sp,
                                )
                            }
                        }
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                            modifier = Modifier
                                .clip(RoundedCornerShape(6.dp))
                                .bouncyClickable(pressedScale = 0.94f) {
                                    haptics.tick()
                                    copyText(code)
                                    copied = true
                                }
                                .padding(horizontal = 7.dp, vertical = 4.dp),
                        ) {
                            AnimatedContent(
                                targetState = copied,
                                transitionSpec = { fadeIn(tween(120)) togetherWith fadeOut(tween(100)) },
                                label = "code-copy-morph",
                            ) { isCopied ->
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                                ) {
                                    if (isCopied) {
                                        Icon(
                                            imageVector = Icons.Filled.Check,
                                            contentDescription = "已复制代码",
                                            tint = colors.statusOnline,
                                            modifier = Modifier.size(13.dp),
                                        )
                                        Text(
                                            text = "已复制",
                                            color = colors.statusOnline,
                                            fontSize = 11.sp,
                                            fontWeight = FontWeight.Medium,
                                        )
                                    } else {
                                        Icon(
                                            painter = painterResource(R.drawable.ic_lucide_copy),
                                            contentDescription = "复制代码",
                                            tint = colors.mutedForeground,
                                            modifier = Modifier.size(13.dp),
                                        )
                                        Text(
                                            text = "复制",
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
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(1.dp)
                    .background(colors.border.copy(alpha = 0.72f)),
            )
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 14.dp, end = 14.dp, top = if (showChrome) 10.dp else 11.dp, bottom = if (foldable) 6.dp else 11.dp),
        ) {
            Text(
                text = highlighted,
                color = colors.foreground,
                fontSize = 12.5.sp,
                lineHeight = 19.5.sp,
                fontFamily = FontFamily.Monospace,
                softWrap = wrapLines,
                modifier = if (wrapLines) {
                    Modifier.fillMaxWidth()
                } else {
                    Modifier
                        .fillMaxWidth()
                        .horizontalScroll(scrollState)
                },
            )
            if (!wrapLines) {
                Box(
                    modifier = Modifier
                        .matchParentSize()
                        .drawBehind {
                            val fadeWidth = 32.dp.toPx()
                            if (showEndFade) {
                                drawRect(
                                    brush = Brush.horizontalGradient(
                                        listOf(Color.Transparent, colors.codeBg),
                                        startX = size.width - fadeWidth,
                                        endX = size.width,
                                    ),
                                    size = size,
                                )
                            }
                            if (showStartFade) {
                                drawRect(
                                    brush = Brush.horizontalGradient(
                                        listOf(colors.codeBg, Color.Transparent),
                                        startX = 0f,
                                        endX = fadeWidth,
                                    ),
                                    size = size,
                                )
                            }
                        },
                )
            }
            if (foldable && !expandedCode) {
                Box(
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .fillMaxWidth()
                        .height(32.dp)
                        .background(
                            Brush.verticalGradient(
                                listOf(Color.Transparent, colors.codeBg),
                            ),
                        ),
                )
            }
        }
        if (foldable) {
            DisableSelection {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.Center,
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(colors.card.copy(alpha = 0.65f))
                        .bouncyClickable(pressedScale = 0.97f) {
                            haptics.tick()
                            expandedCode = !expandedCode
                        }
                        .padding(vertical = 7.dp),
                ) {
                    Text(
                        text = if (expandedCode) "收起代码" else "展开全部 $lineCount 行",
                        color = colors.brandBright,
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
        }
    }
}

private data class ParsedListRow(
    val indent: Int,
    val marker: String,
    val taskChecked: Boolean?,
    val content: String,
)

@Composable
private fun RichMarkdownList(
    text: String,
    color: Color,
    codeColor: Color,
    boldColor: Color,
    inlineCodeBg: Color,
    linkColor: Color,
    highlightBg: Color,
    roomy: Boolean,
    onFileLinkClick: (String, String?) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val items = remember(text) {
        val merged = mutableListOf<ParsedListRow>()
        text.lines().forEach { line ->
            if (line.isBlank()) return@forEach
            val indent = (line.length - line.trimStart().length).coerceAtMost(10)
            val trimmed = line.trimStart()
            val tMatch = listTaskRegex.find(trimmed)
            val nMatch = listNumberedRegex.find(trimmed)
            val bMatch = listBulletRegex.find(trimmed)
            when {
                tMatch != null -> merged += ParsedListRow(
                    indent = indent,
                    marker = "",
                    taskChecked = tMatch.groupValues[1].equals("x", ignoreCase = true),
                    content = tMatch.groupValues[2].trim(),
                )
                nMatch != null -> merged += ParsedListRow(
                    indent = indent,
                    marker = "${nMatch.groupValues[1]}.",
                    taskChecked = null,
                    content = nMatch.groupValues[2].trim(),
                )
                bMatch != null -> merged += ParsedListRow(
                    indent = indent,
                    marker = "•",
                    taskChecked = null,
                    content = bMatch.groupValues[1].trim(),
                )
                merged.isNotEmpty() -> {
                    val prev = merged.removeAt(merged.lastIndex)
                    merged += prev.copy(content = "${prev.content}\n$trimmed")
                }
                else -> merged += ParsedListRow(
                    indent = indent,
                    marker = "•",
                    taskChecked = null,
                    content = trimmed,
                )
            }
        }
        merged
    }
    Column(verticalArrangement = Arrangement.spacedBy(if (roomy) 7.dp else 5.dp)) {
        items.forEach { row ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(start = (row.indent * 5).dp),
            ) {
                when {
                    row.taskChecked != null -> Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .padding(top = 5.dp)
                            .size(16.dp)
                            .clip(RoundedCornerShape(4.dp))
                            .background(if (row.taskChecked) colors.statusOnline.copy(alpha = 0.2f) else colors.muted)
                            .border(
                                1.dp,
                                if (row.taskChecked) colors.statusOnline else colors.borderAccent,
                                RoundedCornerShape(4.dp),
                            ),
                    ) {
                        if (row.taskChecked) {
                            Icon(
                                imageVector = Icons.Filled.Check,
                                contentDescription = null,
                                tint = colors.statusOnline,
                                modifier = Modifier.size(11.dp),
                            )
                        }
                    }
                    row.marker == "•" -> Box(
                        modifier = Modifier
                            .padding(top = 10.dp)
                            .size(5.5.dp)
                            .clip(CircleShape)
                            .background(
                                if (row.indent == 0) linkColor.copy(alpha = 0.85f) else colors.mutedForeground,
                            ),
                    )
                    else -> Text(
                        text = row.marker,
                        color = colors.foreground.copy(alpha = 0.78f),
                        fontSize = if (roomy) 14.5.sp else 13.5.sp,
                        lineHeight = if (roomy) 25.sp else 22.sp,
                        fontWeight = FontWeight.SemiBold,
                        fontFamily = FontFamily.Monospace,
                        modifier = Modifier.widthIn(min = 20.dp),
                    )
                }
                Text(
                    text = rememberInlineRichMarkdown(
                        text = row.content,
                        color = color,
                        codeColor = codeColor,
                        codeBg = inlineCodeBg,
                        linkColor = linkColor,
                        boldColor = boldColor,
                        highlightBg = highlightBg,
                        onFileLinkClick = onFileLinkClick,
                    ),
                    color = color,
                    modifier = Modifier.weight(1f),
                    style = TextStyle(
                        fontSize = if (roomy) 15.5.sp else 14.5.sp,
                        lineHeight = if (roomy) 25.5.sp else 22.5.sp,
                        lineBreak = richLineBreak,
                    ),
                )
            }
        }
    }
}

@Composable
private fun RichMarkdownRemoteImage(url: String, alt: String) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    var reloadNonce by remember(url) { mutableIntStateOf(0) }
    var bitmap by remember(url) {
        mutableStateOf<ImageBitmap?>(MarkdownImageMemoryCache.get(url)?.asImageBitmap())
    }
    var failed by remember(url) { mutableStateOf(false) }
    var zoomed by remember(url) { mutableStateOf(false) }

    LaunchedEffect(url, reloadNonce) {
        if (bitmap != null) return@LaunchedEffect
        failed = false
        val decoded = runCatching {
            val bytes = WorkbenchApi.downloadBytes(url)
            withContext(Dispatchers.Default) { decodeChatBitmap(bytes) }
        }.getOrNull()
        if (decoded == null) {
            failed = true
        } else {
            MarkdownImageMemoryCache.put(url, decoded)
            bitmap = decoded.asImageBitmap()
        }
    }

    val image = bitmap
    val imageAlpha by animateFloatAsState(
        targetValue = if (image != null) 1f else 0f,
        animationSpec = tween(durationMillis = 220),
        label = "markdown-img-fade",
    )

    when {
        image != null -> Image(
            bitmap = image,
            contentDescription = alt.ifBlank { "图片" },
            contentScale = ContentScale.Fit,
            modifier = Modifier
                .widthIn(max = 264.dp)
                .heightIn(max = 264.dp)
                .clip(RoundedCornerShape(12.dp))
                .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                .graphicsLayer { alpha = imageAlpha }
                .bouncyClickable(pressedScale = 0.97f) {
                    haptics.tick()
                    zoomed = true
                },
        )
        failed -> Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier
                .clip(RoundedCornerShape(12.dp))
                .background(colors.card)
                .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                .bouncyClickable(pressedScale = 0.96f) {
                    haptics.tick()
                    reloadNonce += 1
                }
                .padding(horizontal = 12.dp, vertical = 10.dp),
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_lucide_refresh_cw),
                contentDescription = null,
                tint = colors.mutedForeground,
                modifier = Modifier.size(14.dp),
            )
            Text(
                text = "${alt.ifBlank { "图片" }}加载失败 · 点击重试",
                color = colors.mutedForeground,
                fontSize = 12.sp,
            )
        }
        else -> Box(
            modifier = Modifier
                .size(width = 210.dp, height = 140.dp)
                .clip(RoundedCornerShape(12.dp))
                .background(colors.muted.copy(alpha = 0.55f))
                .border(1.dp, colors.border, RoundedCornerShape(12.dp)),
        )
    }

    if (zoomed && image != null) {
        ImageLightboxDialog(
            bitmap = image,
            alt = alt,
            onDismiss = { zoomed = false },
        )
    }
}

@Composable
internal fun ImageLightboxDialog(
    bitmap: ImageBitmap,
    alt: String,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    val haptics = rememberWorkbenchHaptics()
    var targetScale by remember { mutableFloatStateOf(1f) }
    var gestureActive by remember { mutableStateOf(false) }
    var offset by remember { mutableStateOf(Offset.Zero) }
    var dismissDragY by remember { mutableFloatStateOf(0f) }
    val animatedScale by animateFloatAsState(
        targetValue = targetScale,
        animationSpec = if (gestureActive) tween(0) else spring(stiffness = Spring.StiffnessMediumLow),
        label = "lightbox-scale",
    )
    val animatedDismissY by animateFloatAsState(
        targetValue = dismissDragY,
        animationSpec = spring(stiffness = Spring.StiffnessMedium),
        label = "lightbox-dismiss-y",
    )
    val backdropAlpha = (0.94f - (kotlin.math.abs(animatedDismissY) / 900f)).coerceIn(0.35f, 0.94f)

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Color.Black.copy(alpha = backdropAlpha))
                .pointerInput(Unit) {
                    detectTransformGestures { _, pan, zoom, _ ->
                        gestureActive = true
                        val next = (targetScale * zoom).coerceIn(1f, 4f)
                        targetScale = next
                        if (next <= 1.02f) {
                            offset = Offset.Zero
                        } else {
                            val maxX = size.width * (next - 1f) * 0.5f
                            val maxY = size.height * (next - 1f) * 0.5f
                            val nextOff = offset + pan
                            offset = Offset(
                                x = nextOff.x.coerceIn(-maxX, maxX),
                                y = nextOff.y.coerceIn(-maxY, maxY),
                            )
                        }
                        gestureActive = false
                    }
                }
                .pointerInput(Unit) {
                    detectVerticalDragGestures(
                        onDragEnd = {
                            if (targetScale <= 1.05f && kotlin.math.abs(dismissDragY) > 160f) {
                                onDismiss()
                            } else {
                                dismissDragY = 0f
                            }
                        },
                        onDragCancel = { dismissDragY = 0f },
                        onVerticalDrag = { _, dragAmount ->
                            if (targetScale <= 1.05f) {
                                dismissDragY += dragAmount
                            }
                        },
                    )
                }
                .pointerInput(Unit) {
                    detectTapGestures(
                        onDoubleTap = {
                            haptics.tick()
                            if (targetScale > 1.2f) {
                                targetScale = 1f
                                offset = Offset.Zero
                            } else {
                                targetScale = 2.5f
                            }
                        },
                        onTap = {
                            if (targetScale <= 1.05f) onDismiss()
                        },
                    )
                },
        ) {
            Image(
                bitmap = bitmap,
                contentDescription = alt.ifBlank { "图片预览" },
                contentScale = ContentScale.Fit,
                modifier = Modifier
                    .align(Alignment.Center)
                    .fillMaxSize()
                    .padding(12.dp)
                    .graphicsLayer {
                        scaleX = animatedScale
                        scaleY = animatedScale
                        translationX = offset.x
                        translationY = offset.y + animatedDismissY
                    },
            )
            if (animatedScale > 1.08f) {
                Text(
                    text = "${(animatedScale * 100).toInt()}%",
                    color = Color.White,
                    fontSize = 11.5.sp,
                    fontFamily = FontFamily.Monospace,
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .padding(bottom = 28.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color.Black.copy(alpha = 0.58f))
                        .padding(horizontal = 10.dp, vertical = 4.dp),
                )
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .statusBarsPadding()
                    .padding(16.dp),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(38.dp)
                        .clip(CircleShape)
                        .background(Color.White.copy(alpha = 0.16f))
                        .bouncyClickable(pressedScale = 0.90f) {
                            haptics.tick()
                            saveBitmapToGallery(context, bitmap.asAndroidBitmap(), alt)
                        },
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_cloud_download),
                        contentDescription = "保存图片",
                        tint = Color.White,
                        modifier = Modifier.size(18.dp),
                    )
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(38.dp)
                        .clip(CircleShape)
                        .background(Color.White.copy(alpha = 0.16f))
                        .bouncyClickable(pressedScale = 0.90f, onClick = onDismiss),
                ) {
                    Icon(
                        imageVector = Icons.Filled.Close,
                        contentDescription = "关闭图片预览",
                        tint = Color.White,
                        modifier = Modifier.size(18.dp),
                    )
                }
            }
        }
    }
}

private fun saveBitmapToGallery(context: Context, bmp: Bitmap, alt: String) {
    val fileName = "astmora-${System.currentTimeMillis()}.png"
    try {
        if (Build.VERSION.SDK_INT >= 29) {
            val values = ContentValues().apply {
                put(MediaStore.Images.Media.DISPLAY_NAME, fileName)
                put(MediaStore.Images.Media.MIME_TYPE, "image/png")
                put(MediaStore.Images.Media.IS_PENDING, 1)
            }
            val resolver = context.contentResolver
            val uri = resolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, values)
                ?: error("media insert failed")
            resolver.openOutputStream(uri)?.use { stream ->
                bmp.compress(Bitmap.CompressFormat.PNG, 100, stream)
            } ?: error("media stream failed")
            values.clear()
            values.put(MediaStore.Images.Media.IS_PENDING, 0)
            resolver.update(uri, values, null, null)
            Toast.makeText(context, "已保存到相册", Toast.LENGTH_SHORT).show()
            return
        }
        val dir = context.externalCacheDir ?: context.cacheDir
        val file = File(dir, fileName)
        file.outputStream().use { bmp.compress(Bitmap.CompressFormat.PNG, 100, it) }
        val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
        val share = android.content.Intent(android.content.Intent.ACTION_SEND).apply {
            type = "image/png"
            putExtra(android.content.Intent.EXTRA_STREAM, uri)
            addFlags(android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        context.startActivity(android.content.Intent.createChooser(share, alt.ifBlank { "保存图片" }))
    } catch (_: Exception) {
        Toast.makeText(context, "图片保存失败", Toast.LENGTH_SHORT).show()
    }
}

@Composable
private fun RichMarkdownTable(
    text: String,
    color: Color,
    codeColor: Color,
    boldColor: Color,
    inlineCodeBg: Color,
    linkColor: Color,
    highlightBg: Color,
    onFileLinkClick: (String, String?) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val haptics = rememberWorkbenchHaptics()
    val copyText = rememberCopyTextAction()
    val rows = remember(text) { markdownTableRows(text) }
    val columnCount = rows.maxOfOrNull { it.size } ?: 0
    if (rows.isEmpty() || columnCount == 0) {
        Text(text = text, color = color, fontSize = 14.5.sp, lineHeight = 22.sp)
        return
    }
    var expanded by remember(text) { mutableStateOf(false) }
    var copied by remember(text) { mutableStateOf(false) }
    val dataRowsCount = (rows.size - 1).coerceAtLeast(0)
    LaunchedEffect(copied) {
        if (copied) {
            delay(1200)
            copied = false
        }
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(colors.codeBg)
            .border(1.dp, colors.border, RoundedCornerShape(12.dp)),
    ) {
        DisableSelection {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.card.copy(alpha = 0.9f))
                    .padding(start = 12.dp, end = 6.dp, top = 4.dp, bottom = 4.dp),
            ) {
                Text(
                    text = if (dataRowsCount > 0) "表格 · $dataRowsCount 行 · $columnCount 列" else "表格",
                    color = colors.mutedForeground,
                    fontSize = 11.5.sp,
                    fontWeight = FontWeight.Medium,
                    modifier = Modifier.weight(1f),
                )
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(30.dp)
                        .clip(RoundedCornerShape(6.dp))
                        .bouncyClickable(pressedScale = 0.92f) {
                            haptics.tick()
                            copyText(rows.joinToString("\n") { it.joinToString("\t") })
                            copied = true
                        },
                ) {
                    if (copied) {
                        Icon(
                            imageVector = Icons.Filled.Check,
                            contentDescription = "已复制表格",
                            tint = colors.statusOnline,
                            modifier = Modifier.size(14.dp),
                        )
                    } else {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_copy),
                            contentDescription = "复制表格",
                            tint = colors.mutedForeground,
                            modifier = Modifier.size(13.5.dp),
                        )
                    }
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(30.dp)
                        .clip(RoundedCornerShape(6.dp))
                        .bouncyClickable(pressedScale = 0.92f) {
                            haptics.tick()
                            downloadTable(context, text)
                        },
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_cloud_download),
                        contentDescription = "保存表格",
                        tint = colors.mutedForeground,
                        modifier = Modifier.size(14.dp),
                    )
                }
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(30.dp)
                        .clip(RoundedCornerShape(6.dp))
                        .bouncyClickable(pressedScale = 0.92f) {
                            haptics.tick()
                            expanded = true
                        },
                ) {
                    TableExpandGlyph(colors.mutedForeground)
                }
            }
        }
        TableGrid(
            rows = rows,
            columnCount = columnCount,
            color = color,
            codeColor = codeColor,
            boldColor = boldColor,
            inlineCodeBg = inlineCodeBg,
            linkColor = linkColor,
            highlightBg = highlightBg,
            header = colors.muted.copy(alpha = 0.72f),
            zebra = colors.muted.copy(alpha = 0.22f),
            line = colors.border,
            roomy = false,
            onFileLinkClick = onFileLinkClick,
        )
    }

    if (expanded) {
        Dialog(
            onDismissRequest = { expanded = false },
            properties = DialogProperties(usePlatformDefaultWidth = false),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(colors.background)
                    .padding(horizontal = 14.dp, vertical = 18.dp),
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxSize()
                        .clip(RoundedCornerShape(14.dp))
                        .background(colors.card)
                        .border(1.dp, colors.border, RoundedCornerShape(14.dp)),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(start = 14.dp, end = 8.dp, top = 10.dp, bottom = 8.dp),
                    ) {
                        Text(
                            text = if (dataRowsCount > 0) "表格 · $dataRowsCount 行 × $columnCount 列" else "表格",
                            color = colors.mutedForeground,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier.weight(1f),
                        )
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(32.dp)
                                .clip(CircleShape)
                                .background(colors.muted)
                                .bouncyClickable(pressedScale = 0.90f) { expanded = false },
                        ) {
                            Icon(
                                imageVector = Icons.Filled.Close,
                                contentDescription = "关闭",
                                tint = colors.foreground,
                                modifier = Modifier.size(16.dp),
                            )
                        }
                    }
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .weight(1f)
                            .verticalScroll(rememberScrollState()),
                    ) {
                        TableGrid(
                            rows = rows,
                            columnCount = columnCount,
                            color = color,
                            codeColor = codeColor,
                            boldColor = boldColor,
                            inlineCodeBg = inlineCodeBg,
                            linkColor = linkColor,
                            highlightBg = highlightBg,
                            header = colors.muted,
                            zebra = colors.muted.copy(alpha = 0.25f),
                            line = colors.border,
                            roomy = true,
                            onFileLinkClick = onFileLinkClick,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun TableGrid(
    rows: List<List<String>>,
    columnCount: Int,
    color: Color,
    codeColor: Color,
    boldColor: Color,
    inlineCodeBg: Color,
    linkColor: Color,
    highlightBg: Color,
    header: Color,
    zebra: Color,
    line: Color,
    roomy: Boolean,
    onFileLinkClick: (String, String?) -> Unit,
) {
    val colWidths = remember(rows, columnCount, roomy) {
        val minW = if (roomy) 110 else 88
        val maxW = if (roomy) 260 else 210
        val charDp = if (roomy) 9 else 8
        (0 until columnCount).map { col ->
            val maxChars = rows.maxOfOrNull { row ->
                val raw = row.getOrNull(col).orEmpty()
                var weight = 0
                raw.forEach { ch -> weight += if (ch.code > 0x7F) 2 else 1 }
                weight
            } ?: 6
            (maxChars * charDp + 28).coerceIn(minW, maxW).dp
        }
    }
    Column(modifier = Modifier.horizontalScroll(rememberScrollState())) {
        rows.forEachIndexed { rowIndex, cells ->
            val heading = rowIndex == 0
            val rowBg = when {
                heading -> header
                rowIndex % 2 == 0 -> zebra
                else -> Color.Transparent
            }
            Row(
                modifier = Modifier
                    .height(IntrinsicSize.Min)
                    .background(rowBg)
                    .drawBehind {
                        val stroke = 1.dp.toPx()
                        drawLine(
                            color = line,
                            start = Offset(0f, size.height - stroke / 2f),
                            end = Offset(size.width, size.height - stroke / 2f),
                            strokeWidth = stroke,
                        )
                    },
            ) {
                (0 until columnCount).forEach { columnIndex ->
                    if (columnIndex > 0) {
                        Box(modifier = Modifier.width(1.dp).fillMaxHeight().background(line))
                    }
                    val cellColor = if (heading) boldColor else color
                    Text(
                        text = rememberInlineRichMarkdown(
                            text = cells.getOrNull(columnIndex).orEmpty(),
                            color = cellColor,
                            codeColor = codeColor,
                            codeBg = inlineCodeBg,
                            linkColor = linkColor,
                            boldColor = boldColor,
                            highlightBg = highlightBg,
                            onFileLinkClick = onFileLinkClick,
                        ),
                        color = cellColor,
                        fontSize = if (roomy) 15.sp else 14.sp,
                        lineHeight = if (roomy) 22.sp else 20.sp,
                        fontWeight = if (heading) FontWeight.SemiBold else null,
                        modifier = Modifier
                            .width(colWidths[columnIndex])
                            .padding(horizontal = 12.dp, vertical = 10.dp),
                    )
                }
            }
        }
    }
}

private fun splitTableRowCells(rawLine: String): List<String> {
    val trimmed = rawLine.trim().removePrefix("|").removeSuffix("|")
    if (trimmed.isEmpty()) return emptyList()
    val cells = mutableListOf<String>()
    val cur = StringBuilder()
    var inBacktick = false
    var i = 0
    while (i < trimmed.length) {
        val ch = trimmed[i]
        if (ch == '\\' && i + 1 < trimmed.length && trimmed[i + 1] == '|') {
            cur.append('|')
            i += 2
            continue
        }
        if (ch == '`') inBacktick = !inBacktick
        if (ch == '|' && !inBacktick) {
            cells += cur.toString().trim()
            cur.setLength(0)
        } else {
            cur.append(ch)
        }
        i += 1
    }
    cells += cur.toString().trim()
    return cells
}

private fun markdownTableRows(text: String): List<List<String>> {
    return text
        .lines()
        .filter { it.isNotBlank() }
        .map { splitTableRowCells(it) }
        .filter { cells ->
            cells.isNotEmpty() &&
                cells.none { cell -> tableDividerRegex.matches(cell.trim()) } &&
                cells.any { it.isNotBlank() }
        }
}

@Composable
private fun TableExpandGlyph(color: Color) {
    Canvas(modifier = Modifier.size(14.dp)) {
        val stroke = 1.4.dp.toPx()
        val inset = size.minDimension * 0.12f
        val arm = size.minDimension * 0.34f
        listOf(
            Offset(inset, inset) to Offset(1f, 1f),
            Offset(size.width - inset, inset) to Offset(-1f, 1f),
            Offset(inset, size.height - inset) to Offset(1f, -1f),
            Offset(size.width - inset, size.height - inset) to Offset(-1f, -1f),
        ).forEach { (corner, direction) ->
            drawLine(color, corner, Offset(corner.x + direction.x * arm, corner.y), stroke, StrokeCap.Round)
            drawLine(color, corner, Offset(corner.x, corner.y + direction.y * arm), stroke, StrokeCap.Round)
        }
    }
}

private fun downloadTable(context: Context, markdown: String) {
    val csv = "\uFEFF" + tableCsv(markdown)
    try {
        if (Build.VERSION.SDK_INT >= 29) {
            val values = ContentValues().apply {
                put(MediaStore.Downloads.DISPLAY_NAME, "表格.csv")
                put(MediaStore.Downloads.MIME_TYPE, "text/csv")
                put(MediaStore.Downloads.IS_PENDING, 1)
            }
            val resolver = context.contentResolver
            val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                ?: error("download insert failed")
            resolver.openOutputStream(uri)?.use { stream ->
                stream.write(csv.toByteArray(Charsets.UTF_8))
            } ?: error("download stream failed")
            values.clear()
            values.put(MediaStore.Downloads.IS_PENDING, 0)
            resolver.update(uri, values, null, null)
            Toast.makeText(context, "已保存到下载", Toast.LENGTH_SHORT).show()
            return
        }
        val dir = context.externalCacheDir ?: context.cacheDir
        val file = File(dir, "表格-${System.currentTimeMillis()}.csv")
        file.writeText(csv)
        val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
        val share = android.content.Intent(android.content.Intent.ACTION_SEND).apply {
            type = "text/csv"
            putExtra(android.content.Intent.EXTRA_STREAM, uri)
            addFlags(android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        context.startActivity(android.content.Intent.createChooser(share, "保存表格"))
    } catch (_: Exception) {
        Toast.makeText(context, "表格没能保存", Toast.LENGTH_SHORT).show()
    }
}

private fun tableCsv(markdown: String): String {
    return markdown.lineSequence().map { it.trim() }.filter { it.contains('|') }.mapNotNull { line ->
        val cells = line.split('|').map { it.trim() }.toMutableList()
        if (line.startsWith("|") && cells.firstOrNull().isNullOrEmpty()) cells.removeAt(0)
        if (line.endsWith("|") && cells.lastOrNull().isNullOrEmpty()) cells.removeAt(cells.lastIndex)
        if (cells.isEmpty() || cells.all { tableDividerRegex.matches(it) }) {
            null
        } else {
            cells.joinToString(",") { cell ->
                val escaped = cell.replace("\"", "\"\"")
                if (escaped.any { it == ',' || it == '"' || it == '\n' }) "\"$escaped\"" else escaped
            }
        }
    }.joinToString("\n")
}
