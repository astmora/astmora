package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * 工单 #84（要点 3）：长消息默认折叠阈值与预览截断回归测试。
 * 单聊（用户侧/智能体侧）与群聊智能体卡片共用同一组纯函数：
 * - [shouldCollapseLongMessage]：超过 360 字符或超过 9 行即折叠
 * - [collapsePreview]：取前 7 行、截断到 320 字符并加省略号
 */
class LongMessageCollapseTest {

    @Test
    fun `short message never collapses`() {
        assertFalse(shouldCollapseLongMessage("你好"))
        assertFalse(shouldCollapseLongMessage("一行短回复".repeat(30))) // 150 字符 < 360
    }

    @Test
    fun `message over 360 chars collapses`() {
        val text = "a".repeat(361)
        assertTrue(shouldCollapseLongMessage(text))
        assertFalse(shouldCollapseLongMessage("a".repeat(360)))
    }

    @Test
    fun `message over 9 lines collapses even if short`() {
        val text = (1..10).joinToString("\n") { "第 $it 行" }
        assertTrue(shouldCollapseLongMessage(text))
        assertFalse(shouldCollapseLongMessage((1..9).joinToString("\n") { "第 $it 行" }))
    }

    @Test
    fun `preview takes first 7 lines and 320 chars with ellipsis`() {
        val text = (1..12).joinToString("\n") { "行内容 $it" }
        val preview = collapsePreview(text)
        assertTrue(preview.endsWith("…"))
        assertEquals(7, preview.removeSuffix("…").lines().size)
        assertEquals("行内容 7", preview.removeSuffix("…").lines().last())
    }

    @Test
    fun `long single line preview is capped at 320 chars plus ellipsis`() {
        val text = "x".repeat(500)
        val preview = collapsePreview(text)
        assertEquals(320 + 1, preview.length)
        assertTrue(preview.endsWith("…"))
    }

    @Test
    fun `collapse threshold is consistent between user and assistant sides`() {
        // 单聊用户侧、智能体侧与群聊智能体卡片共用同一阈值（同一纯函数），
        // 这里锁定阈值本身，防止后续某侧单独改动造成体验不一致。
        val exactlyAtThreshold = "y".repeat(360)
        val justOver = "y".repeat(361)
        assertFalse(shouldCollapseLongMessage(exactlyAtThreshold))
        assertTrue(shouldCollapseLongMessage(justOver))
        assertEquals(321, collapsePreview("z".repeat(360)).length)
    }

    // ---- 工单 #84（要点 1）：底栏消息未读角标判定（loudUnreadCount）----

    @Test
    fun `loud unread count sums unread across groups and skips muted`() {
        val meta = GroupListMetaData(
            groups = listOf(
                GroupItemData(id = "g1", name = "g1", latestSeq = 10),
                GroupItemData(id = "g2", name = "g2", latestSeq = 7),
                GroupItemData(id = "g3", name = "g3", latestSeq = 100),
            ),
            readSeqs = mapOf("g1" to 8L, "g2" to 7L, "g3" to 90L),
            mutedGroups = setOf("g3"),
        )
        // g1 未读 2 条，g2 已读清零，g3 被静音不计入 → 底栏角标 = 2
        assertEquals(2, meta.loudUnreadCount())
    }

    @Test
    fun `loud unread count never goes negative when read seq is ahead`() {
        val meta = GroupListMetaData(
            groups = listOf(GroupItemData(id = "g1", name = "g1", latestSeq = 5)),
            readSeqs = mapOf("g1" to 99L),
        )
        assertEquals(0, meta.loudUnreadCount())
    }

    @Test
    fun `loud unread count updates when new reply arrives`() {
        var meta = GroupListMetaData(
            groups = listOf(GroupItemData(id = "g1", name = "g1", latestSeq = 1)),
            readSeqs = mapOf("g1" to 1L),
        )
        assertEquals(0, meta.loudUnreadCount())
        // 新回复到来：latestSeq 前进而 readSeq 未动 → 角标肉眼可见地变为 1
        meta = meta.copy(groups = meta.groups.map { it.copy(latestSeq = 2) })
        assertEquals(1, meta.loudUnreadCount())
    }
}
