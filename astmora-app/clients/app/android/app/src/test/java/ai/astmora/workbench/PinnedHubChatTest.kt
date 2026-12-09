package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * 工单 #90：智能中枢（intelligence-hub）聊天全局置顶单测。
 *
 * 覆盖：
 * 1. splitPinnedHubAgent 提取 intelligence-hub 到首位且 remainingVisible 去重；
 * 2. 不存在 intelligence-hub、空列表、仅含中枢等边界；
 * 3. sortConversations 恒定将 intelligence-hub 排在最前；
 * 4. filterVisibleAgents 在搜索与 Running / Active 筛选下与置顶拆分协同正确。
 */
class PinnedHubChatTest {

    private fun agent(
        id: String,
        name: String = id,
        role: String = "工程师",
        status: String = "idle",
        updatedAt: String = "2026-12-08T10:00:00Z",
        coordinatorEnabled: Boolean = id == INTELLIGENCE_HUB_AGENT_ID,
    ): AgentSummary = AgentSummary(
        id = id,
        name = name,
        role = role,
        status = status,
        model = "gpt-5",
        reasoningEffort = "medium",
        coordinatorEnabled = coordinatorEnabled,
        updatedAt = updatedAt,
        windows = listOf("main"),
    )

    @Test
    fun splitPinnedHubAgentExtractsHubAndDeduplicatesRemaining() {
        val alpha = agent(id = "agent-alpha", name = "Alpha", updatedAt = "2026-12-08T15:00:00Z")
        val hub = agent(id = INTELLIGENCE_HUB_AGENT_ID, name = "智能中枢", updatedAt = "2026-12-08T08:00:00Z")
        val beta = agent(id = "agent-beta", name = "Beta", updatedAt = "2026-12-08T14:00:00Z")

        val (pinned, remaining) = splitPinnedHubAgent(listOf(alpha, hub, beta))

        assertNotNull(pinned)
        assertEquals(INTELLIGENCE_HUB_AGENT_ID, pinned?.id)
        assertEquals(listOf("agent-alpha", "agent-beta"), remaining.map { it.id })
        assertFalse(remaining.any { it.id == INTELLIGENCE_HUB_AGENT_ID })
    }

    @Test
    fun splitPinnedHubAgentRemovesDuplicateHubEntriesFromRemaining() {
        val hubFirst = agent(id = INTELLIGENCE_HUB_AGENT_ID, name = "智能中枢")
        val hubDup = agent(id = INTELLIGENCE_HUB_AGENT_ID, name = "智能中枢副本")
        val worker = agent(id = "worker-1", name = "Worker")

        val (pinned, remaining) = splitPinnedHubAgent(listOf(worker, hubFirst, hubDup))

        assertEquals(hubFirst, pinned)
        assertEquals(listOf("worker-1"), remaining.map { it.id })
    }

    @Test
    fun splitPinnedHubAgentReturnsNullWhenHubAbsent() {
        val input = listOf(
            agent(id = "agent-1", name = "一号"),
            agent(id = "agent-2", name = "二号"),
        )

        val (pinned, remaining) = splitPinnedHubAgent(input)

        assertNull(pinned)
        assertEquals(listOf("agent-1", "agent-2"), remaining.map { it.id })
    }

    @Test
    fun splitPinnedHubAgentHandlesEmptyListSafely() {
        val (pinned, remaining) = splitPinnedHubAgent(emptyList())

        assertNull(pinned)
        assertTrue(remaining.isEmpty())
    }

    @Test
    fun splitPinnedHubAgentWhenOnlyHubPresentYieldsEmptyRemaining() {
        val hub = agent(id = INTELLIGENCE_HUB_AGENT_ID, name = "智能中枢")

        val (pinned, remaining) = splitPinnedHubAgent(listOf(hub))

        assertEquals(hub, pinned)
        assertTrue(remaining.isEmpty())
    }

    @Test
    fun sortConversationsAlwaysRanksIntelligenceHubFirstRegardlessOfActivityTime() {
        val hub = agent(id = INTELLIGENCE_HUB_AGENT_ID, name = "智能中枢", updatedAt = "2026-12-01T00:00:00Z")
        val newer = agent(id = "agent-newer", name = "最新会话", updatedAt = "2026-12-08T15:59:00Z")
        val older = agent(id = "agent-older", name = "较早会话", updatedAt = "2026-12-07T12:00:00Z")
        val previews = mapOf(
            "agent-newer" to RosterPreview(text = "刚刚回复", at = "2026-12-08T16:00:00Z"),
            INTELLIGENCE_HUB_AGENT_ID to RosterPreview(text = "早期消息", at = "2026-12-02T00:00:00Z"),
        )

        val sorted = sortConversations(listOf(older, newer, hub), previews)

        assertEquals(listOf(INTELLIGENCE_HUB_AGENT_ID, "agent-newer", "agent-older"), sorted.map { it.id })
    }

    @Test
    fun filterVisibleAgentsRespectsSearchAndFilterSemanticsWithPinnedSplit() {
        val hubIdle = agent(id = INTELLIGENCE_HUB_AGENT_ID, name = "智能中枢", role = "全局调度", status = "idle")
        val hubRunning = hubIdle.copy(status = "running")
        val frontend = agent(id = "agent-fe", name = "前端工程师", role = "Web", status = "running")
        val backend = agent(id = "agent-be", name = "后端工程师", role = "Server", status = "idle")
        val previews = mapOf<String, RosterPreview?>(
            "agent-fe" to RosterPreview(text = "正在编译", at = "2026-12-08T15:00:00Z"),
        )

        // 1. 默认「全部」且无搜索词：智能中枢置顶且 remaining 中无重复
        val allSorted = sortConversations(listOf(frontend, backend, hubIdle), emptyMap())
        val (allPinned, allRemaining) = splitPinnedHubAgent(
            filterVisibleAgents(allSorted, previews, query = "", filter = MessageFilter.All),
        )
        assertEquals(INTELLIGENCE_HUB_AGENT_ID, allPinned?.id)
        assertFalse(allRemaining.any { it.id == INTELLIGENCE_HUB_AGENT_ID })

        // 2. 搜索无关关键词：智能中枢不强行占位
        val (unmatchedPinned, unmatchedRemaining) = splitPinnedHubAgent(
            filterVisibleAgents(allSorted, previews, query = "后端", filter = MessageFilter.All),
        )
        assertNull(unmatchedPinned)
        assertEquals(listOf("agent-be"), unmatchedRemaining.map { it.id })

        // 3. 搜索匹配关键词「中枢」：智能中枢置顶且不重复
        val (matchedPinned, matchedRemaining) = splitPinnedHubAgent(
            filterVisibleAgents(allSorted, previews, query = "中枢", filter = MessageFilter.All),
        )
        assertEquals(INTELLIGENCE_HUB_AGENT_ID, matchedPinned?.id)
        assertTrue(matchedRemaining.isEmpty())

        // 4. Running 筛选：中枢空闲时不强行置顶；中枢运行中时置顶且不重复
        val (runningIdlePinned, runningIdleRemaining) = splitPinnedHubAgent(
            filterVisibleAgents(allSorted, previews, query = "", filter = MessageFilter.Running),
        )
        assertNull(runningIdlePinned)
        assertEquals(listOf("agent-fe"), runningIdleRemaining.map { it.id })

        val runningSorted = sortConversations(listOf(frontend, backend, hubRunning), emptyMap())
        val (runningHubPinned, runningHubRemaining) = splitPinnedHubAgent(
            filterVisibleAgents(runningSorted, previews, query = "", filter = MessageFilter.Running),
        )
        assertEquals(INTELLIGENCE_HUB_AGENT_ID, runningHubPinned?.id)
        assertEquals(listOf("agent-fe"), runningHubRemaining.map { it.id })
    }
}
