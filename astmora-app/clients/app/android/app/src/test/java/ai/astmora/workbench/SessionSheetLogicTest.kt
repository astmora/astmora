package ai.astmora.workbench

import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionSheetLogicTest {

    @Test
    fun partitionAndroidSessionWindowsCategorizesAndOrdersBuckets() {
        val windows = listOf(
            "main",
            "review",
            "guardian",
            "chat-old",
            "chat-new",
            "chat-run",
            "chat-ret",
            "brain-ops",
            "brain-forge",
            "brain-action",
            "brain-dispatch",
            "brain-research",
            "task-123456",
            "group-lgrp_abc",
            "wecom-group-xyz",
        )
        val titles = mapOf(
            "chat-old" to "旧会话",
            "chat-new" to "新会话",
            "chat-run" to "运行中会话",
            "chat-ret" to "已迁走会话",
            "task-123456" to "[Task #1] 后台任务",
            "group-lgrp_abc" to "群聊接待主窗口 · 测试群",
            "wecom-group-xyz" to "企业微信 · group:xyz",
        )
        val statuses = mapOf(
            "chat-run" to "running",
            "chat-ret" to "retired",
        )
        val meta = mapOf(
            "main" to SessionWindowMeta(kind = "main", updatedAt = "2026-12-08T01:00:00Z", entryCount = 5, status = "active"),
            "chat-old" to SessionWindowMeta(kind = "main", updatedAt = "2026-12-07T08:00:00Z", entryCount = 3, status = "active"),
            "chat-new" to SessionWindowMeta(kind = "main", updatedAt = "2026-12-08T09:00:00Z", entryCount = 1, status = "active"),
            "chat-run" to SessionWindowMeta(kind = "main", updatedAt = "2026-12-06T08:00:00Z", entryCount = 8, status = "running"),
            "chat-ret" to SessionWindowMeta(kind = "main", updatedAt = "2026-12-08T10:00:00Z", entryCount = 12, status = "retired"),
            "brain-ops" to SessionWindowMeta(kind = "background", updatedAt = "2026-12-08T05:00:00Z", status = "active"),
            "brain-forge" to SessionWindowMeta(kind = "background", updatedAt = "2026-12-08T05:30:00Z", status = "active"),
            "brain-action" to SessionWindowMeta(kind = "background", updatedAt = "2026-12-08T06:00:00Z", status = "active"),
            "brain-dispatch" to SessionWindowMeta(kind = "background", updatedAt = "2026-12-08T04:00:00Z", status = "active"),
            "brain-research" to SessionWindowMeta(kind = "background", updatedAt = "2026-12-08T03:30:00Z", status = "active"),
            "task-123456" to SessionWindowMeta(kind = "fork", updatedAt = "2026-12-08T07:00:00Z", status = "active"),
            "group-lgrp_abc" to SessionWindowMeta(kind = "main", updatedAt = "2026-12-08T02:00:00Z", status = "active"),
            "wecom-group-xyz" to SessionWindowMeta(kind = "main", updatedAt = "2026-12-08T03:00:00Z", status = "active"),
        )

        val partitioned = partitionAndroidSessionWindows(
            agentId = "intelligence-hub",
            windows = windows,
            titles = titles,
            statuses = statuses,
            meta = meta,
            activeSessionId = "main",
        )

        assertEquals(listOf("main", "chat-run", "chat-new", "chat-old"), partitioned.userSessions)
        assertEquals(
            listOf("brain-research", "brain-dispatch", "brain-action", "brain-forge", "brain-ops", "task-123456"),
            partitioned.systemSessions,
        )
        assertEquals(listOf("wecom-group-xyz", "group-lgrp_abc"), partitioned.groupSessions)
        assertEquals(listOf("chat-ret"), partitioned.retiredSessions)
        assertFalse(partitioned.systemSessions.contains("review"))
        assertFalse(partitioned.systemSessions.contains("guardian"))

        val withActiveTriad = partitionAndroidSessionWindows(
            agentId = "intelligence-hub",
            windows = windows,
            titles = titles,
            statuses = statuses,
            meta = meta,
            activeSessionId = "review",
        )
        assertTrue(withActiveTriad.systemSessions.contains("review"))
    }

    @Test
    fun visibleActiveSessionCountExcludesTriadAndRetiredWithFloorOne() {
        val summary = AgentSummary(
            id = "proj-astmora",
            name = "Astmora",
            role = "Lead",
            status = "idle",
            model = "gpt-5",
            reasoningEffort = "medium",
            coordinatorEnabled = false,
            updatedAt = "",
            windows = listOf("main", "chat-1", "review", "guardian", "chat-retired"),
            windowStatuses = mapOf("chat-retired" to "retired"),
        )
        assertEquals(2, visibleActiveSessionCount(summary))

        val empty = summary.copy(windows = emptyList(), windowStatuses = emptyMap())
        assertEquals(1, visibleActiveSessionCount(empty))
    }

    @Test
    fun sessionLabelBadgeAndMetaSubtitleCoverAllKinds() {
        assertEquals("守门会话", sessionLabel("hub", "guardian", emptyMap()))
        assertEquals("实作会话", sessionLabel("hub", "builder", emptyMap()))
        assertEquals("复盘教练", sessionLabel("hub", "coach", emptyMap()))
        assertEquals("群聊 lgrp_1", sessionLabel("hub", "group-lgrp_1234", emptyMap()))
        assertEquals("任务 abc123", sessionLabel("hub", "task-abc12345", emptyMap()))
        assertEquals("企业微信会话", sessionLabel("hub", "wecom-user-1", emptyMap()))

        assertEquals("默认", sessionBadge("hub", "main", "主会话"))
        assertEquals("常驻脑", sessionBadge("hub", "brain-dispatch", "交付调度脑"))
        assertEquals("已归档", sessionBadge("hub", "chat-1", "旧", SessionWindowMeta(status = "retired")))
        assertEquals("群聊", sessionBadge("hub", "group-1", "群聊接待主窗口 · A"))
        assertEquals("分叉", sessionBadge("hub", "fork-1", "分支", SessionWindowMeta(kind = "fork")))
        assertEquals("渠道", sessionBadge("hub", "chat-2", "个人微信 · Maxen"))
        assertNull(sessionBadge("hub", "chat-3", "普通讨论", SessionWindowMeta(kind = "main")))

        assertEquals("正在回复", sessionMetaSubtitle(SessionWindowMeta(entryCount = 4), running = true))
        assertEquals("4 条消息", sessionMetaSubtitle(SessionWindowMeta(entryCount = 4), running = false))
        assertEquals("新会话", sessionMetaSubtitle(SessionWindowMeta(entryCount = 0), running = false))
        assertEquals("", sessionMetaSubtitle(null, running = false))
    }

    @Test
    fun deriveAutoSessionTitleCleansMarkdownSkipsSystemAndTruncates() {
        assertEquals("", deriveAutoSessionTitle("   "))
        assertEquals("", deriveAutoSessionTitle("[Delegation Completed] done"))
        assertEquals("", deriveAutoSessionTitle("[System focus] ignored"))
        assertEquals("排查手机新建会话问题 附带说明", deriveAutoSessionTitle("## > - 排查手机新建会话问题\n附带说明"))

        val longText = "一二三四五六七八九十甲乙丙丁戊己庚辛壬癸子丑寅卯辰巳午未申酉戌亥超长内容"
        val derived = deriveAutoSessionTitle(longText)
        assertEquals(33, derived.length)
        assertTrue(derived.endsWith("…"))
    }

    @Test
    fun asAgentCapturesWindowMetaAndTitlePriorityAndFindOpenWindowMatchesGoal() {
        val raw = """
            {
              "agent": {
                "id": "proj-astmora",
                "name": "Astmora 负责人",
                "status": "idle"
              },
              "sessions": [
                {
                  "id": "main",
                  "kind": "main",
                  "status": "active",
                  "entry_count": 12,
                  "updated_at": "2026-12-08T10:00:00Z"
                },
                {
                  "id": "chat-11112222",
                  "kind": "main",
                  "title": "显式标题",
                  "goal": "目标文案",
                  "capability": "coding",
                  "entry_count": 5,
                  "status": "active",
                  "updated_at": "2026-12-08T11:00:00Z"
                },
                {
                  "id": "chat-33334444",
                  "kind": "fork",
                  "goal": "目标兜底标题",
                  "entry_count": 0,
                  "status": "retired",
                  "updated_at": "2026-12-08T09:00:00Z"
                }
              ]
            }
        """.trimIndent()
        val parsed = parseAgentSummaryJson(raw)
        assertNotNull(parsed)
        assertEquals("显式标题", parsed!!.windowTitles["chat-11112222"])
        assertEquals("目标兜底标题", parsed.windowTitles["chat-33334444"])
        assertEquals(5, parsed.windowMeta["chat-11112222"]?.entryCount)
        assertEquals("coding", parsed.windowMeta["chat-11112222"]?.capability)
        assertEquals("fork", parsed.windowMeta["chat-33334444"]?.kind)
        assertEquals("retired", parsed.windowMeta["chat-33334444"]?.status)

        val goalSessionResp = """
            {
              "session": {
                "id": "chat-99998888",
                "goal": "按目标匹配",
                "status": "active"
              }
            }
        """.trimIndent()
        assertEquals("chat-99998888", findOpenWindowByTitle(goalSessionResp, "按目标匹配"))
    }

    @Test
    fun cacheCodecRoundTripsWindowMetaAndDecodesLegacyJsonWithoutWindowMeta() {
        val agents = listOf(
            AgentSummary(
                id = "coder",
                name = "Coder",
                role = "Dev",
                status = "idle",
                model = "gpt-5",
                reasoningEffort = "medium",
                coordinatorEnabled = false,
                updatedAt = "2026-12-08T12:00:00Z",
                windows = listOf("user:coder", "chat-abc"),
                windowTitles = mapOf("chat-abc" to "修 Bug"),
                windowStatuses = mapOf("chat-abc" to "active"),
                windowMeta = mapOf(
                    "chat-abc" to SessionWindowMeta(
                        kind = "main",
                        capability = "coding",
                        updatedAt = "2026-12-08T12:00:00Z",
                        entryCount = 7,
                        status = "active",
                    ),
                ),
            ),
        )
        val decoded = decodeAgentsCacheJson(encodeAgentsCacheJson(agents))
        assertEquals(1, decoded.size)
        assertEquals(listOf("main", "chat-abc"), decoded[0].windows)
        assertEquals(7, decoded[0].windowMeta["chat-abc"]?.entryCount)
        assertEquals("coding", decoded[0].windowMeta["chat-abc"]?.capability)

        val legacyJson = """
            [
              {
                "id": "coder",
                "name": "Coder",
                "role": "Dev",
                "status": "idle",
                "model": "gpt-5",
                "reasoningEffort": "medium",
                "coordinatorEnabled": false,
                "updatedAt": "",
                "windows": ["main", "chat-legacy"],
                "windowTitles": {"chat-legacy": "旧缓存标题"}
              }
            ]
        """.trimIndent()
        val legacyDecoded = decodeAgentsCacheJson(legacyJson)
        assertEquals(1, legacyDecoded.size)
        assertEquals("旧缓存标题", legacyDecoded[0].windowTitles["chat-legacy"])
        assertTrue(legacyDecoded[0].windowMeta.isEmpty())
    }
}
