package ai.astmora.workbench

/**
 * 工作台导航策略（工单 #28 / M1-E1）。
 *
 * 目标语义：
 * 1. 核心页切换（底栏页签 / 命令面板直达）是确定性跳转：目标即落点，切换时重置「详情回退来源栈」。
 * 2. 从核心页 X 跨页打开的浮层（服务通知 / 全局看板，宿主固定在消息页）会记录来源 X，
 *    Back 恒定回到 X，而不是固定掉回消息根（修复工单现象 2「Back 语义与切换来源不一致」）。
 * 3. 连续快速点击页签在去抖窗口内只生效第一次，不产生中间态页面跳转（工单 MVP 3）。
 *
 * 纯函数 + 纯状态机，供 [WorkbenchViewModel] 委托执行，并由
 * `WorkbenchNavigationPolicyTest` 覆盖「切换器目标计算与回栈组装」。
 */

/** 页签连续点击去抖窗口：150ms 内的后续点击一律忽略（含同目标重复点击与快速切换）。 */
internal const val WORKBENCH_TAB_DEBOUNCE_MS = 150L

/** 去抖判定：距上次「已生效」点击的间隔不足窗口则拒绝。elapsed 为负（时钟回拨）时按已满足处理。 */
internal fun shouldAcceptTabClick(elapsedMs: Long): Boolean =
    elapsedMs < 0L || elapsedMs >= WORKBENCH_TAB_DEBOUNCE_MS

/** 导航状态：核心页 + 会话浮层开关 + 浮层回退来源（回栈组装的完整输入）。 */
internal data class WorkbenchNavState(
    val section: WorkbenchSection = WorkbenchSection.Messages,
    val chatOpen: Boolean = false,
    val returnSection: WorkbenchSection? = null,
)

internal sealed interface WorkbenchNavAction {
    /** 用户直接切换核心页（底栏页签、命令面板直达、聊天内跳转等）：确定性落点。 */
    data class SelectSection(val next: WorkbenchSection) : WorkbenchNavAction

    /** 从核心页 [source] 跨页打开宿主在消息页的浮层（服务通知 / 全局看板）。 */
    data class OpenOverlayFrom(val source: WorkbenchSection) : WorkbenchNavAction

    /** 浮层 Back：回到来源核心页；无来源则停留在消息根。 */
    object ReturnToSource : WorkbenchNavAction

    /** 进入某个会话详情：明确留在消息页，来源栈失效。 */
    data class OpenAgent(val agentId: String) : WorkbenchNavAction

    object CloseChat : WorkbenchNavAction
}

/** 浮层来源计算：消息页自身打开的浮层 Back 只回消息根（来源为空）。 */
internal fun overlayReturnSection(source: WorkbenchSection): WorkbenchSection? =
    if (source == WorkbenchSection.Messages) null else source

/** 导航状态机（回栈组装）：唯一真源，[WorkbenchViewModel] 不得绕过它改动导航字段。 */
internal fun reduceNav(
    state: WorkbenchNavState,
    action: WorkbenchNavAction,
): WorkbenchNavState = when (action) {
    is WorkbenchNavAction.SelectSection -> state.copy(
        section = action.next,
        chatOpen = if (action.next == WorkbenchSection.Messages) false else state.chatOpen,
        // 核心页直接切换 = 用户已明确改目的地，重置详情回退来源栈（工单 MVP 2）。
        returnSection = null,
    )

    is WorkbenchNavAction.OpenOverlayFrom -> state.copy(
        section = WorkbenchSection.Messages,
        chatOpen = false,
        returnSection = overlayReturnSection(action.source),
    )

    WorkbenchNavAction.ReturnToSource -> {
        val target = state.returnSection
            ?: return state // 无来源：留在消息根，语义与旧行为一致。
        state.copy(
            section = target,
            chatOpen = false,
            returnSection = null,
        )
    }

    is WorkbenchNavAction.OpenAgent -> state.copy(
        section = WorkbenchSection.Messages,
        chatOpen = true,
        returnSection = null,
    )

    WorkbenchNavAction.CloseChat -> state.copy(chatOpen = false)
}
