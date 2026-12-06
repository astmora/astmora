package ai.astmora.workbench;

import android.content.Context;
import android.graphics.Color;
import android.graphics.Typeface;
import android.text.SpannableStringBuilder;
import android.text.Spanned;
import android.text.style.BackgroundColorSpan;
import android.text.style.ForegroundColorSpan;
import android.text.style.RelativeSizeSpan;
import android.text.style.StyleSpan;
import android.text.style.TypefaceSpan;

import java.util.LinkedHashMap;
import java.util.Map;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * 悬浮弹窗轻量级原生 Markdown 排版渲染器与多区块译文解析器。
 * 将大模型输出的标题、粗体、行内代码、代码块、引用与列表渲染为干净高对比的 Android Spannable，消除裸星号/井号干扰。
 */
public final class OverlayMarkdownRenderer {
    private static final Pattern BLOCK_HEADER_PATTERN = Pattern.compile(
        "^\\s*(?:\\[(\\d{1,3})\\]|【(\\d{1,3})】|\\((\\d{1,3})\\)|(\\d{1,3})[.)、:：])\\s*(.*)$"
    );
    private static final Pattern HEADING_PATTERN = Pattern.compile("^(#{1,4})\\s+(.+)$");
    private static final Pattern BULLET_PATTERN = Pattern.compile("^(\\s*)[-*+]\\s+(.+)$");
    private static final Pattern QUOTE_PATTERN = Pattern.compile("^>\\s?(.*)$");

    private OverlayMarkdownRenderer() {}

    public static CharSequence render(Context context, String rawMarkdown) {
        if (rawMarkdown == null || rawMarkdown.isEmpty()) {
            return "";
        }
        boolean dark = context == null || AstmoraOverlayService.OverlayTheme.dark(context);
        int brandColor = context != null
            ? AstmoraOverlayService.OverlayTheme.brandBright(context)
            : Color.rgb(124, 203, 160);
        int mutedColor = context != null
            ? AstmoraOverlayService.OverlayTheme.sidebarMutedForeground(context)
            : Color.rgb(161, 165, 164);
        int codeBgColor = dark ? Color.argb(115, 255, 255, 255) : Color.argb(28, 16, 24, 20);
        if (dark) {
            codeBgColor = Color.argb(42, 255, 255, 255);
        }
        int codeTextColor = dark ? Color.rgb(190, 242, 212) : Color.rgb(22, 101, 52);

        SpannableStringBuilder out = new SpannableStringBuilder();
        String normalized = rawMarkdown.replace("\r\n", "\n").replace('\r', '\n');
        String[] lines = normalized.split("\n", -1);

        boolean inCodeFence = false;
        StringBuilder codeBuffer = new StringBuilder();

        for (int i = 0; i < lines.length; i++) {
            String line = lines[i];
            String trimmed = line.trim();

            if (trimmed.startsWith("```")) {
                if (!inCodeFence) {
                    inCodeFence = true;
                    codeBuffer.setLength(0);
                } else {
                    inCodeFence = false;
                    appendCodeBlock(out, codeBuffer.toString(), codeBgColor, codeTextColor);
                    if (i < lines.length - 1) out.append('\n');
                }
                continue;
            }

            if (inCodeFence) {
                if (codeBuffer.length() > 0) codeBuffer.append('\n');
                codeBuffer.append(line);
                continue;
            }

            if (trimmed.matches("^[-*_]{3,}$")) {
                appendStyled(out, "────────────", new ForegroundColorSpan(mutedColor));
                if (i < lines.length - 1) out.append('\n');
                continue;
            }

            Matcher headingMatcher = HEADING_PATTERN.matcher(trimmed);
            if (headingMatcher.matches()) {
                int level = headingMatcher.group(1).length();
                String titleText = headingMatcher.group(2).trim();
                int start = out.length();
                appendInlineMarkdown(out, titleText, codeBgColor, codeTextColor, brandColor);
                int end = out.length();
                if (end > start) {
                    out.setSpan(new StyleSpan(Typeface.BOLD), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                    float scale = level == 1 ? 1.14f : (level == 2 ? 1.08f : 1.03f);
                    out.setSpan(new RelativeSizeSpan(scale), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                    if (level <= 2) {
                        out.setSpan(new ForegroundColorSpan(brandColor), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                    }
                }
                if (i < lines.length - 1) out.append('\n');
                continue;
            }

            Matcher quoteMatcher = QUOTE_PATTERN.matcher(trimmed);
            if (quoteMatcher.matches()) {
                int prefixStart = out.length();
                out.append("▎ ");
                out.setSpan(new ForegroundColorSpan(brandColor), prefixStart, out.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                int bodyStart = out.length();
                appendInlineMarkdown(out, quoteMatcher.group(1), codeBgColor, codeTextColor, brandColor);
                if (out.length() > bodyStart) {
                    out.setSpan(new ForegroundColorSpan(mutedColor), bodyStart, out.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                }
                if (i < lines.length - 1) out.append('\n');
                continue;
            }

            Matcher bulletMatcher = BULLET_PATTERN.matcher(line);
            if (bulletMatcher.matches()) {
                String indent = bulletMatcher.group(1);
                if (indent != null && indent.length() >= 2) {
                    out.append("  ");
                }
                int dotStart = out.length();
                out.append("• ");
                out.setSpan(new ForegroundColorSpan(brandColor), dotStart, out.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                appendInlineMarkdown(out, bulletMatcher.group(2), codeBgColor, codeTextColor, brandColor);
                if (i < lines.length - 1) out.append('\n');
                continue;
            }

            appendInlineMarkdown(out, line, codeBgColor, codeTextColor, brandColor);
            if (i < lines.length - 1) out.append('\n');
        }

        if (inCodeFence && codeBuffer.length() > 0) {
            appendCodeBlock(out, codeBuffer.toString(), codeBgColor, codeTextColor);
        }

        return out;
    }

    /**
     * 纯 Java 剥离 Markdown 标记，便于复制纯净文本与 JVM 单元测试。
     */
    public static String stripMarkdown(String rawMarkdown) {
        if (rawMarkdown == null || rawMarkdown.isEmpty()) return "";
        String text = rawMarkdown.replace("\r\n", "\n").replace('\r', '\n');
        StringBuilder out = new StringBuilder();
        boolean inFence = false;
        String[] lines = text.split("\n", -1);
        for (int i = 0; i < lines.length; i++) {
            String line = lines[i];
            String trimmed = line.trim();
            if (trimmed.startsWith("```")) {
                inFence = !inFence;
                continue;
            }
            if (!inFence) {
                Matcher hm = HEADING_PATTERN.matcher(trimmed);
                if (hm.matches()) {
                    line = hm.group(2).trim();
                } else {
                    Matcher bm = BULLET_PATTERN.matcher(line);
                    if (bm.matches()) {
                        line = (bm.group(1).length() >= 2 ? "  • " : "• ") + bm.group(2);
                    } else {
                        Matcher qm = QUOTE_PATTERN.matcher(trimmed);
                        if (qm.matches()) {
                            line = "▎ " + qm.group(1);
                        }
                    }
                }
                line = line
                    .replaceAll("\\*\\*(.+?)\\*\\*", "$1")
                    .replaceAll("__(.+?)__", "$1")
                    .replaceAll("`([^`]+)`", "$1")
                    .replaceAll("\\[([^\\]]+)\\]\\(([^)]+)\\)", "$1");
            }
            if (out.length() > 0 || i > 0) {
                if (i > 0) out.append('\n');
            }
            out.append(line);
        }
        return out.toString().trim();
    }

    /**
     * 解析流式画面贴译的编号译文块，例如：
     * [1] 第一段译文
     * [2] 第二段译文
     */
    public static Map<Integer, String> parseNumberedBlocks(String rawText, int maxIndex) {
        Map<Integer, String> map = new LinkedHashMap<>();
        if (rawText == null || rawText.trim().isEmpty() || maxIndex <= 0) {
            return map;
        }
        String normalized = rawText.replace("\r\n", "\n").replace('\r', '\n');
        String[] lines = normalized.split("\n");
        int currentIndex = -1;
        StringBuilder currentBuf = new StringBuilder();

        for (String rawLine : lines) {
            String trimmed = rawLine.trim();
            if (trimmed.isEmpty() || trimmed.startsWith("```")) continue;
            Matcher m = BLOCK_HEADER_PATTERN.matcher(trimmed);
            if (m.matches()) {
                int parsedIdx = -1;
                for (int g = 1; g <= 4; g++) {
                    String num = m.group(g);
                    if (num != null && !num.isEmpty()) {
                        try {
                            parsedIdx = Integer.parseInt(num);
                        } catch (NumberFormatException ignored) {}
                        break;
                    }
                }
                if (parsedIdx >= 1 && parsedIdx <= maxIndex) {
                    if (currentIndex >= 1 && currentBuf.length() > 0) {
                        map.put(currentIndex, cleanInlineMarkers(currentBuf.toString().trim()));
                    }
                    currentIndex = parsedIdx;
                    currentBuf.setLength(0);
                    String rest = m.group(5);
                    if (rest != null && !rest.trim().isEmpty()) {
                        currentBuf.append(rest.trim());
                    }
                    continue;
                }
            }
            if (currentIndex >= 1) {
                if (currentBuf.length() > 0) currentBuf.append('\n');
                currentBuf.append(trimmed);
            }
        }
        if (currentIndex >= 1 && currentBuf.length() > 0) {
            map.put(currentIndex, cleanInlineMarkers(currentBuf.toString().trim()));
        }
        return map;
    }

    private static String cleanInlineMarkers(String text) {
        return text
            .replaceAll("\\*\\*(.+?)\\*\\*", "$1")
            .replaceAll("`([^`]+)`", "$1")
            .trim();
    }

    private static void appendCodeBlock(
        SpannableStringBuilder out,
        String code,
        int codeBgColor,
        int codeTextColor
    ) {
        if (code == null || code.isEmpty()) return;
        int start = out.length();
        out.append(code);
        int end = out.length();
        out.setSpan(new TypefaceSpan("monospace"), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        out.setSpan(new ForegroundColorSpan(codeTextColor), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        out.setSpan(new BackgroundColorSpan(codeBgColor), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        out.setSpan(new RelativeSizeSpan(0.92f), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
    }

    private static void appendStyled(SpannableStringBuilder out, String text, Object span) {
        int start = out.length();
        out.append(text);
        int end = out.length();
        if (end > start && span != null) {
            out.setSpan(span, start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        }
    }

    private static void appendInlineMarkdown(
        SpannableStringBuilder out,
        String text,
        int codeBgColor,
        int codeTextColor,
        int linkColor
    ) {
        if (text == null || text.isEmpty()) return;
        int i = 0;
        int len = text.length();
        while (i < len) {
            // Inline code `...`
            if (text.charAt(i) == '`') {
                int close = text.indexOf('`', i + 1);
                if (close > i + 1) {
                    String code = text.substring(i + 1, close);
                    int start = out.length();
                    out.append(' ').append(code).append(' ');
                    int end = out.length();
                    out.setSpan(new TypefaceSpan("monospace"), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                    out.setSpan(new BackgroundColorSpan(codeBgColor), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                    out.setSpan(new ForegroundColorSpan(codeTextColor), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                    out.setSpan(new RelativeSizeSpan(0.93f), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                    i = close + 1;
                    continue;
                }
            }
            // Bold **...**
            if (i + 1 < len && text.charAt(i) == '*' && text.charAt(i + 1) == '*') {
                int close = text.indexOf("**", i + 2);
                if (close > i + 2) {
                    String boldBody = text.substring(i + 2, close);
                    int start = out.length();
                    out.append(boldBody);
                    int end = out.length();
                    out.setSpan(new StyleSpan(Typeface.BOLD), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                    i = close + 2;
                    continue;
                }
            }
            // Markdown link [label](url)
            if (text.charAt(i) == '[') {
                int closeBracket = text.indexOf(']', i + 1);
                if (closeBracket > i + 1 && closeBracket + 1 < len && text.charAt(closeBracket + 1) == '(') {
                    int closeParen = text.indexOf(')', closeBracket + 2);
                    if (closeParen > closeBracket + 2) {
                        String label = text.substring(i + 1, closeBracket);
                        int start = out.length();
                        out.append(label);
                        int end = out.length();
                        out.setSpan(new ForegroundColorSpan(linkColor), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                        out.setSpan(new StyleSpan(Typeface.BOLD), start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                        i = closeParen + 1;
                        continue;
                    }
                }
            }
            out.append(text.charAt(i));
            i++;
        }
    }
}
