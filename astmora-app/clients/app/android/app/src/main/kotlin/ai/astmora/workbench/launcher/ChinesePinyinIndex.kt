package ai.astmora.workbench.launcher

import java.nio.charset.Charset
import java.util.Locale

/**
 * Lightweight zero-dependency Chinese Pinyin initial extractor for instant offline app drawer search.
 * Uses the standard GB2312 Level-1 Hanzi boundary table plus overrides for common app-name characters
 * outside Level-1 or with common brand pronunciations.
 */
internal object ChinesePinyinIndex {
    private val GB2312: Charset? = runCatching { Charset.forName("GB2312") }.getOrNull()

    private val SEC_POS_VALUES = intArrayOf(
        1601, 1637, 1833, 2078, 2274, 2302, 2433, 2594, 2787,
        3106, 3212, 3472, 3635, 3722, 3730, 3858, 4027, 4086,
        4390, 4558, 4684, 4925, 5249, 5590,
    )

    private val INITIALS = charArrayOf(
        'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'j',
        'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's',
        't', 'w', 'x', 'y', 'z',
    )

    private val CHAR_OVERRIDES: Map<Char, Char> = mapOf(
        '哔' to 'b',
        '哩' to 'l',
        '钉' to 'd',
        '抖' to 'd',
        '拼' to 'p',
        '淘' to 't',
        '饿' to 'e',
        '携' to 'x',
        '萤' to 'y',
        '讯' to 'x',
        '酷' to 'k',
        '喵' to 'm',
        '蜻' to 'q',
        '蜓' to 't',
        '麒' to 'q',
        '麟' to 'l',
        '魅' to 'm',
        '穹' to 'q',
        '炫' to 'x',
        '闲' to 'x',
        '鱼' to 'y',
        '蜓' to 't',
        '重' to 'c',
        '长' to 'c',
        '乐' to 'l',
        '藏' to 'c',
        '调' to 't',
    )

    fun charInitial(ch: Char): Char? {
        if (ch in 'a'..'z') return ch
        if (ch in 'A'..'Z') return ch.lowercaseChar()
        if (ch in '0'..'9') return ch
        CHAR_OVERRIDES[ch]?.let { return it }
        val cs = GB2312 ?: return null
        val bytes = ch.toString().toByteArray(cs)
        if (bytes.size != 2) return null
        val b0 = bytes[0].toInt() and 0xFF
        val b1 = bytes[1].toInt() and 0xFF
        if (b0 < 161 || b1 < 161) return null
        val secPos = (b0 - 160) * 100 + (b1 - 160)
        if (secPos < SEC_POS_VALUES.first() || secPos >= SEC_POS_VALUES.last()) return null
        for (i in INITIALS.indices) {
            if (secPos >= SEC_POS_VALUES[i] && secPos < SEC_POS_VALUES[i + 1]) {
                return INITIALS[i]
            }
        }
        return null
    }

    /**
     * Returns concatenated Pinyin/ASCII initials for a label.
     * Example: "支付宝" -> "zfb", "高德地图" -> "gddt", "哔哩哔哩" -> "blbl".
     */
    fun initialsOf(text: String): String {
        if (text.isBlank()) return ""
        val sb = StringBuilder(text.length)
        var prevAsciiLetter = false
        for (ch in text) {
            val isAscii = ch in 'a'..'z' || ch in 'A'..'Z'
            if (isAscii) {
                if (!prevAsciiLetter) {
                    sb.append(ch.lowercaseChar())
                }
                prevAsciiLetter = true
            } else {
                prevAsciiLetter = false
                charInitial(ch)?.let { sb.append(it) }
            }
        }
        return sb.toString()
    }

    /**
     * Returns an uppercase section bucket ('A'..'Z' or '#') for index grouping.
     */
    fun sectionLetter(label: String): String {
        val trimmed = label.trim()
        if (trimmed.isEmpty()) return "#"
        val first = charInitial(trimmed.first())
        return if (first != null && first in 'a'..'z') {
            first.uppercaseChar().toString()
        } else {
            "#"
        }
    }

    fun matchesPinyinQuery(label: String, query: String): Boolean {
        val q = query.trim().lowercase(Locale.ROOT)
        if (q.isEmpty()) return true
        val initials = initialsOf(label)
        if (initials.isEmpty()) return false
        return initials.contains(q)
    }
}
