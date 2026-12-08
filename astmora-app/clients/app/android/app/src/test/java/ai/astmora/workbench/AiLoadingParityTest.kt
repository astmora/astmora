package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject

/**
 * #74 Android 聊天体验升级「正在思考」对齐系统端：
 * PixelWave 计时格式、SSE usage 事件解析与摘要格式（对齐 ai-primitives.tsx / runtime-stream.ts）。
 */
class AiLoadingParityTest {
    @Test
    fun `elapsed formats tenths like the web formatElapsed`() {
        assertEquals("0.0s", formatElapsedTenths(0))
        assertEquals("0.1s", formatElapsedTenths(1))
        assertEquals("2.7s", formatElapsedTenths(27))
        assertEquals("59.9s", formatElapsedTenths(599))
        assertEquals("1m 0.0s", formatElapsedTenths(600))
        assertEquals("1m 2.3s", formatElapsedTenths(623))
        assertEquals("12m 4.0s", formatElapsedTenths(7240))
    }

    @Test
    fun `negative elapsed clamps to zero`() {
        assertEquals("0.0s", formatElapsedTenths(-5))
    }

    private fun usageJson(raw: String): JsonObject = Json.parseToJsonElement(raw).jsonObject

    @Test
    fun `sse usage event parses into turn token usage`() {
        val row = usageJson(
            """{"type":"usage","session_id":"s1","usage":{"prompt_tokens":1180,"completion_tokens":342,"total_tokens":1522,"cached_tokens":750,"reasoning_tokens":0}}""",
        )
        val event = parseChatSseEvent(row)
        assertEquals("usage", event?.event)
        assertEquals(1180L, event?.usage?.promptTokens)
        assertEquals(342L, event?.usage?.completionTokens)
        assertEquals(1522L, event?.usage?.totalTokens)
        assertEquals(750L, event?.usage?.cachedTokens)
    }

    @Test
    fun `usage event without payload stays null`() {
        val row = usageJson("""{"type":"usage","session_id":"s1"}""")
        assertNull(parseChatSseEvent(row)?.usage)
    }

    @Test
    fun `usage payload with all zero counters is dropped`() {
        val row = usageJson(
            """{"type":"usage","usage":{"prompt_tokens":0,"completion_tokens":0,"total_tokens":0}}""",
        )
        assertNull(parseChatSseEvent(row)?.usage)
    }

    @Test
    fun `summary matches the web formatUsageSummary wording`() {
        val summary = formatTurnUsageSummary(
            TurnTokenUsage(
                promptTokens = 1180,
                completionTokens = 342,
                totalTokens = 1522,
                cachedTokens = 750,
                reasoningTokens = 5100,
            ),
        )
        assertEquals("上下文 1.2k · 输出 342 · 缓存 64% · 思考 5.1k", summary)
    }

    @Test
    fun `summary stays empty for null or zero usage`() {
        assertEquals("", formatTurnUsageSummary(null))
        assertEquals("", formatTurnUsageSummary(TurnTokenUsage()))
    }

    @Test
    fun `token counts format like the web formatTokenCount`() {
        assertEquals("0", formatTurnTokenCount(0))
        assertEquals("342", formatTurnTokenCount(342))
        assertEquals("1.2k", formatTurnTokenCount(1180))
        assertEquals("100k", formatTurnTokenCount(100_000))
        assertEquals("1.2M", formatTurnTokenCount(1_180_000))
    }

    @Test
    fun `remote run folds usage frames without touching steps`() {
        val run = RemoteChatRun(sending = true, steps = emptyList())
        val frame = WorkbenchRunFrame(
            agentId = "hub",
            session = "s1",
            seq = 42L,
            part = 0,
            replay = false,
            event = ChatStreamEvent(event = "usage", usage = TurnTokenUsage(promptTokens = 60, completionTokens = 12)),
        )
        val folded = foldSharedRun(run, frame)
        assertEquals(60L, folded.usage?.promptTokens)
        assertTrue(folded.sending)
        assertTrue(folded.steps.isEmpty())
        assertEquals(listOf(42000L), folded.seen)
    }
}
