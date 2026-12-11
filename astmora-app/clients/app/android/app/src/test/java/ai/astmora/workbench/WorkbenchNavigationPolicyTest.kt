package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * 工单 #28 / M1-E1：顶栏页签切换器落点确定性与 Back 分层回退语义的单测。
 *
 * 覆盖验收标准第 4 条：「如有新增单测请覆盖切换器目标计算与回栈组装」。
 */
class WorkbenchNavigationPolicyTest {

    // ---- 切换器目标计算：确定性落点，不循环、不漂移 ----

    @Test
    fun selectingASectionAlwaysLandsOnThatSection() {
        val state = WorkbenchNavState(section = WorkbenchSection.Contacts)
        for (target in WorkbenchSection.entries) {
            val next = reduceNav(state, WorkbenchNavAction.SelectSection(target))
            assertEquals("点击『$target』必须落在『$target』页", target, next.section)
        }
    }

    @Test
    fun repeatedClicksOnTheSameTabNeverDrift() {
        var state = WorkbenchNavState(section = WorkbenchSection.Messages)
        repeat(5) {
            state = reduceNav(state, WorkbenchNavAction.SelectSection(WorkbenchSection.Contacts))
        }
        assertEquals(WorkbenchSection.Contacts, state.section)
    }

    @Test
    fun switchingCoreSectionsResetsTheReturnStack() {
        val opened = reduceNav(
            WorkbenchNavState(section = WorkbenchSection.Contacts),
            WorkbenchNavAction.OpenOverlayFrom(WorkbenchSection.Contacts),
        )
        assertEquals(WorkbenchSection.Contacts, opened.returnSection)
        val switched = reduceNav(opened, WorkbenchNavAction.SelectSection(WorkbenchSection.Files))
        assertEquals(WorkbenchSection.Files, switched.section)
        assertNull("核心页切换必须重置详情回退来源栈", switched.returnSection)
    }

    @Test
    fun openingChatFromAnotherSectionResetsTheReturnStack() {
        val opened = reduceNav(
            WorkbenchNavState(section = WorkbenchSection.Contacts),
            WorkbenchNavAction.OpenOverlayFrom(WorkbenchSection.Contacts),
        )
        val afterChat = reduceNav(opened, WorkbenchNavAction.OpenAgent("agent-1"))
        assertEquals(WorkbenchSection.Messages, afterChat.section)
        assertTrue(afterChat.chatOpen)
        assertNull("进入会话详情后来源栈失效，Back 只关聊天", afterChat.returnSection)
    }

    // ---- 回栈组装：浮层 Back 回来源核心页，不跨页漂移 ----

    @Test
    fun overlayBackReturnsToTheOriginatingCoreSection() {
        val state = reduceNav(
            WorkbenchNavState(section = WorkbenchSection.Contacts),
            WorkbenchNavAction.OpenOverlayFrom(WorkbenchSection.Contacts),
        )
        assertEquals(WorkbenchSection.Messages, state.section) // 浮层宿主在消息页
        assertEquals(WorkbenchSection.Contacts, state.returnSection)
        val back = reduceNav(state, WorkbenchNavAction.ReturnToSource)
        assertEquals("从服务通知 Back 应回『问题』列表", WorkbenchSection.Contacts, back.section)
        assertNull(back.returnSection)
        assertFalse(back.chatOpen)
    }

    @Test
    fun overlayOpenedFromMessagesKeepsLegacyBackToMessagesRoot() {
        val state = reduceNav(
            WorkbenchNavState(section = WorkbenchSection.Messages),
            WorkbenchNavAction.OpenOverlayFrom(WorkbenchSection.Messages),
        )
        assertNull("消息页原地打开的浮层来源为空", state.returnSection)
        val back = reduceNav(state, WorkbenchNavAction.ReturnToSource)
        assertEquals(WorkbenchSection.Messages, back.section)
    }

    @Test
    fun returnWithoutSourceIsANoOp() {
        val state = WorkbenchNavState(section = WorkbenchSection.Messages, returnSection = null)
        val back = reduceNav(state, WorkbenchNavAction.ReturnToSource)
        assertEquals(state, back)
    }

    @Test
    fun overlayReturnSectionHelperMapsMessagesToNull() {
        assertNull(overlayReturnSection(WorkbenchSection.Messages))
        assertEquals(WorkbenchSection.Files, overlayReturnSection(WorkbenchSection.Files))
    }

    // ---- 去抖：150ms 窗口内连续快速点击只生效第一次 ----

    @Test
    fun tabClickWithinDebounceWindowIsRejected() {
        assertFalse("150ms 内的第二次点击必须被忽略", shouldAcceptTabClick(149L))
        assertFalse(shouldAcceptTabClick(0L))
    }

    @Test
    fun tabClickAfterDebounceWindowIsAccepted() {
        assertTrue(shouldAcceptTabClick(150L))
        assertTrue(shouldAcceptTabClick(300L))
        assertTrue("时钟回拨按已满足处理", shouldAcceptTabClick(-5L))
    }

    @Test
    fun debounceWindowIs150ms() {
        assertEquals(150L, WORKBENCH_TAB_DEBOUNCE_MS)
    }
}
