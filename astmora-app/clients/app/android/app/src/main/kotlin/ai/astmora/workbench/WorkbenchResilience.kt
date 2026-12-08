package ai.astmora.workbench

import android.content.Context
import android.util.Log
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * 韧性兜底：崩溃日志落盘 + 永远可用的返回路径。
 *
 * 背景（工单 #4 / P0）：问题详情页曾因富文本渲染异常导致整棵 Compose 树消失（黑屏），
 * 且 Back 回调随组合一起失效，用户只能强杀 App。
 *
 * 注意：Compose 编译器**禁止**在组合调用点外包 try/catch
 * （`Try catch is not supported around composable function invocations`），
 * 所以这里不提供伪 ErrorBoundary，而是采用三层真实可用的兜底：
 * 1. 源头不抛：Markdown 解析链路全部改为永不抛异常的纯函数（见 [parseMarkdownBlocks] 等）；
 * 2. 崩溃留痕：[install] 注册默认未捕获异常处理器，把崩溃栈写入 `filesDir/crash/`；
 * 3. 永远可返回：[WorkbenchBackRegistry] 让 Activity 在组合已死的情况下仍能响应系统 Back 并重建界面。
 */
internal object WorkbenchCrashLog {
    private const val TAG = "AstmoraResilience"
    private const val KEEP_FILES = 8
    private const val MAX_CHARS = 24_000
    private const val RECENT_WINDOW_MS = 60_000L

    @Volatile
    private var dir: File? = null

    @Volatile
    private var installed = false

    /** 问题详情页是否处于打开状态：崩溃日志据此标注「崩在详情页」，用于进入安全模式。 */
    @Volatile
    var detailOpen: Boolean = false

    fun install(context: Context) {
        if (installed) return
        installed = true
        val target = runCatching { File(context.filesDir, "crash").apply { mkdirs() } }.getOrNull()
        dir = target
        val previous = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { thread, throwable ->
            record("uncaught:${thread.name}", throwable)
            previous?.uncaughtException(thread, throwable)
        }
    }

    fun record(source: String, throwable: Throwable) {
        runCatching { Log.e(TAG, "captured $source", throwable) }
        val target = dir ?: return
        runCatching {
            val stamp = SimpleDateFormat("yyyyMMdd-HHmmss-SSS", Locale.US).format(Date())
            val file = File(target, "crash-$stamp.log")
            val taggedSource = if (detailOpen) "$source detail-open" else source
            val body = buildString {
                appendLine("time=$stamp")
                appendLine("source=$taggedSource")
                appendLine("thread=${Thread.currentThread().name}")
                appendLine("throwable=${throwable::class.java.name}: ${throwable.message}")
                appendLine(Log.getStackTraceString(throwable))
            }
            file.writeText(body.take(MAX_CHARS))
            val files = target.listFiles()?.sortedByDescending { it.lastModified() }.orEmpty()
            files.drop(KEEP_FILES).forEach { runCatching { it.delete() } }
        }
    }

    /** 最近一次崩溃摘要（首行 + 栈前若干行），用于降级界面展示与复测取证。 */
    fun latestSummary(maxLines: Int = 12): String {
        val file = latestFile() ?: return ""
        return runCatching { file.readText().lineSequence().take(maxLines).joinToString("\n") }.getOrDefault("")
    }

    /** 组合是否刚刚崩溃过：Activity 的 Back 兜底据此决定是否整棵树重建。 */
    fun hasRecentCrash(): Boolean {
        val file = latestFile() ?: return false
        return System.currentTimeMillis() - file.lastModified() <= RECENT_WINDOW_MS
    }

    fun latestSource(): String {
        val file = latestFile() ?: return ""
        return runCatching {
            file.readLines().firstOrNull { it.startsWith("source=") }?.removePrefix("source=").orEmpty()
        }.getOrDefault("")
    }

    /** 详情页安全模式：最近一次崩溃就发生在问题详情页时，避免再次渲染把用户重新打进黑屏。 */
    fun shouldEnterDetailSafeMode(): Boolean = hasRecentCrash() && latestSource().contains("detail-open")

    fun clearRecent() {
        val file = latestFile() ?: return
        runCatching { file.setLastModified(0L) }
    }

    private fun latestFile(): File? {
        val target = dir ?: return null
        return runCatching { target.listFiles()?.maxByOrNull { it.lastModified() } }.getOrNull()
    }
}

/**
 * Activity 级 Back 兜底注册表：详情页打开期间把「回到列表」的回调登记在这里，
 * 即使组合树异常、Compose 自己的 BackHandler 已经注销，系统 Back 依然有响应。
 */
internal object WorkbenchBackRegistry {
    @Volatile
    var onBack: (() -> Unit)? = null
}

/** 极端兜底界面：保证有背景色与可点的返回按钮，而不是黑屏。 */
@Composable
internal fun WorkbenchMinimalFallback(
    throwable: Throwable? = null,
    onBack: (() -> Unit)? = null,
) {
    val colors = LocalWorkbenchColors.current
    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
        ) {
            if (onBack != null) {
                SmallButton(label = "返回", enabled = true) { onBack() }
            }
            Text(
                text = "这个页面渲染失败，已切换到安全模式。",
                color = colors.foreground,
                fontSize = 14.sp,
            )
            if (throwable != null) {
                SelectionContainer {
                    Text(
                        text = "${throwable::class.java.simpleName}: ${throwable.message.orEmpty()}",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
            }
        }
    }
}

/** 崩溃详情面板：把最近一次崩溃栈显示出来，方便真机复测时用截图/OCR 取证。 */
@Composable
internal fun WorkbenchCrashSummaryPanel(modifier: Modifier = Modifier) {
    val colors = LocalWorkbenchColors.current
    val summary = remember { WorkbenchCrashLog.latestSummary() }
    if (summary.isBlank()) return
    Column(
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = modifier.fillMaxWidth(),
    ) {
        Text("最近一次崩溃记录", color = colors.mutedForeground, fontSize = 12.sp)
        SelectionContainer {
            Text(
                text = summary,
                color = colors.mutedForeground,
                fontSize = 10.5.sp,
                fontFamily = FontFamily.Monospace,
            )
        }
    }
}
