package ai.astmora.workbench

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.TimeZone

class WorkbenchParityTest {

    @Test
    fun parseSessionContextJsonReadsRealServerBudgetFields() {
        val raw = """
            {
              "agent_id": "intelligence-hub",
              "session_id": "main",
              "message_count": 27,
              "tool_names": ["read", "glob", "grep", "workbench_browser"],
              "budget": {
                "total_tokens": 24601,
                "context_tokens": 200000,
                "soft_threshold_tokens": 129999,
                "hard_threshold_tokens": 180000,
                "hot_memory_tokens": 728,
                "pruned_saved_tokens": 4120,
                "entries_tokens": 14696,
                "tools_tokens": 6437,
                "system_static_tokens": 1444,
                "soft_exceeded": false,
                "hard_exceeded": false,
                "usage_ratio": 0.123005
              }
            }
        """.trimIndent()

        val telemetry = parseSessionContextJson(raw)
        assertNotNull(telemetry)
        assertEquals(24601L, telemetry!!.estimatedTokens)
        assertEquals(200000L, telemetry.maxTokens)
        assertEquals(129999L, telemetry.softThresholdTokens)
        assertEquals(180000L, telemetry.hardThresholdTokens)
        assertEquals(728L, telemetry.hotMemoryTokens)
        assertEquals(4120L, telemetry.prunedSavedTokens)
        assertEquals(27, telemetry.messageCount)
        assertEquals(4, telemetry.toolCount)
        assertEquals(12, telemetry.watermarkPct)
        assertFalse(telemetry.softExceeded)
    }

    @Test
    fun parseSessionContextJsonKeepsLegacyFieldFallback() {
        val raw = """
            {
              "message_count": 10,
              "tool_names": ["read"],
              "budget": {
                "estimated_tokens": 64000,
                "max_tokens": 128000,
                "soft_threshold_tokens": 83200
              }
            }
        """.trimIndent()
        val telemetry = parseSessionContextJson(raw)
        assertNotNull(telemetry)
        assertEquals(64000L, telemetry!!.estimatedTokens)
        assertEquals(128000L, telemetry.maxTokens)
        assertEquals(50, telemetry.watermarkPct)
    }

    @Test
    fun parseChatSseEventHandlesDoneAndBrowserOpen() {
        val doneRow = Json.parseToJsonElement(
            """{"type":"done","agent_id":"intelligence-hub","session_id":"main","assistant_seq":42,"content":"已处理完毕"}""",
        ) as JsonObject
        val doneEv = parseChatSseEvent(doneRow)
        assertNotNull(doneEv)
        assertEquals("finished", doneEv!!.event)
        assertEquals("已处理完毕", doneEv.content)
        assertEquals("42", doneEv.detail)

        val browserRow = Json.parseToJsonElement(
            """{"type":"browser_open","session_id":"main","url":"http://127.0.0.1:3000","display_url":"http://127.0.0.1:3000","title":"Astmora"}""",
        ) as JsonObject
        val browserEv = parseChatSseEvent(browserRow)
        assertNotNull(browserEv)
        assertEquals("browser_open", browserEv!!.event)
        assertEquals("http://127.0.0.1:3000", browserEv.content)
        assertEquals("Astmora", browserEv.detail)
    }

    @Test
    fun parseWorkspaceFilePreviewAcceptsServerPayloadWithoutKindField() {
        val raw = """
            {
              "path": "README.md",
              "content": "# Astmora\nHello",
              "revision": "1795718335449:16",
              "size": 16,
              "truncated": false,
              "writable": true
            }
        """.trimIndent()
        val parsed = parseWorkspaceFilePreviewJson(raw)
        assertTrue(parsed is WorkspaceFilePreview.Text)
        val txt = parsed as WorkspaceFilePreview.Text
        assertEquals("# Astmora\nHello", txt.content)
        assertEquals("1795718335449:16", txt.revision)
        assertTrue(txt.writable)

        assertTrue(isPreviewableImagePath("screenshots/app.PNG"))
        assertTrue(isPreviewableImagePath("photo.webp"))
        assertFalse(isPreviewableImagePath("src/main.rs"))
    }

    @Test
    fun browserParsersAndUrlNormalizationWorkCorrectly() {
        assertEquals("http://127.0.0.1:3000", normalizeBrowserAddress(":3000"))
        assertEquals("http://localhost:8000/health", normalizeBrowserAddress("localhost:8000/health"))
        assertEquals("https://example.com", normalizeBrowserAddress("example.com"))
        assertEquals("/tmp/index.html", normalizeBrowserAddress("/tmp/index.html"))
        assertEquals("", normalizeBrowserAddress("javascript:alert(1)"))
        assertEquals(
            listOf("ws://10.0.0.110:8000/api/browser/stream"),
            browserStreamUrlsForCandidates(listOf("ws://10.0.0.110:8000/ws")),
        )

        val stateRaw = """
            {
              "ok": true,
              "tabs": [
                {"id": "t1", "url": "http://127.0.0.1:3000/board", "title": "Board", "active": true, "consoleErrors": 1, "networkFailed": 2}
              ],
              "control": {"mode": "human_requested", "owner": "agent", "reason": "请扫码登录", "active_action": "browser_click"},
              "backend": {"mode": "managed", "cdp_url": "http://127.0.0.1:9322", "connected": true},
              "policy": {"mode": "local_only"},
              "telemetry": {"consoleErrors": 1, "consoleWarnings": 3, "consoleTotal": 10, "networkFailed": 2, "networkTotal": 40}
            }
        """.trimIndent()
        val state = parseBrowserStateJson(stateRaw)
        assertNotNull(state)
        assertEquals(1, state!!.tabs.size)
        assertEquals("t1", state.active?.id)
        assertEquals("human_requested", state.control.mode)
        assertEquals("local_only", state.policyMode)
        assertEquals(2, state.telemetry.networkFailed)

        val inspectRaw = """
            {
              "ok": true,
              "element": {
                "tag": "button",
                "id": "submit-btn",
                "classes": ["btn", "primary"],
                "selector": "#submit-btn",
                "text": "提交订单",
                "rect": {"x": 20, "y": 40, "width": 120, "height": 36},
                "styles": {"color": "rgb(255, 255, 255)"},
                "url": "http://127.0.0.1:3000/"
              }
            }
        """.trimIndent()
        val inspected = parseBrowserInspectJson(inspectRaw)
        assertNotNull(inspected)
        assertEquals("#submit-btn", inspected!!.selector)
        val formatted = formatInspectedElementContext(inspected)
        assertTrue(formatted.contains("#submit-btn"))
        assertTrue(formatted.contains("提交订单"))
    }

    @Test
    fun mcpAndServerHistoryParsersAndTimezoneFormatting() {
        val mcpRaw = """
            {
              "mcp_servers": [
                {"id": "fs-mcp", "name": "Filesystem", "transport": "stdio", "command": "npx mcp-fs", "enabled": true}
              ]
            }
        """.trimIndent()
        val servers = parseMcpServersJson(mcpRaw)
        assertEquals(1, servers.size)
        assertEquals("fs-mcp", servers[0].id)

        val probe = parseMcpProbeJson("""{"ok":true,"probe":{"ok":true,"tools":[{"name":"a"},{"name":"b"}]}}""")
        assertTrue(probe.ok)
        assertEquals(2, probe.toolsCount)

        val searchRaw = """
            {
              "results": [
                {"agent_id": "game-lead", "session_id": "main", "role": "assistant", "content": "测试通过", "created_at": "2026-11-26T17:10:09Z", "seq": 642}
              ]
            }
        """.trimIndent()
        val hits = parseServerHistorySearchJson(searchRaw)
        assertEquals(1, hits.size)
        assertEquals("game-lead", hits[0].agentId)
        assertEquals(642L, hits[0].seq)

        val shanghai = TimeZone.getTimeZone("GMT+08:00")
        assertEquals("10:05", formatLocalShortClock("2026-11-27T02:05:30Z", shanghai))
        assertEquals("11-27 10:05", formatLocalShortDateTime("2026-11-27T02:05:30Z", shanghai))

        val baseMs = parseIsoTimestampMillis("2026-11-27T02:00:00Z")!!
        assertEquals("5m 后", formatScheduleCountdown("2026-11-27T02:05:00Z", baseMs))
        assertEquals("即将触发", formatScheduleCountdown("2026-11-27T01:59:00Z", baseMs))
        assertEquals("2m 15s", formatDurationSpan("2026-11-27T02:00:00Z", "2026-11-27T02:02:15Z"))
    }
}
