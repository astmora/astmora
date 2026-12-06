package ai.astmora.workbench

import androidx.compose.ui.graphics.Color
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class WorkbenchApiParsingTest {
    @Test
    fun parseAgentSummaryParsesWindowsClientsAndFallbacks() {
        val body = """
            {
              "id": "hub",
              "name": "中枢智能",
              "role": {"name": "协调者"},
              "status": "running",
              "model": "doubao-pro",
              "reasoning_effort": "high",
              "coordinator_enabled": true,
              "updated_at": "2026-11-21T10:00:00Z",
              "windows": [
                {
                  "id": "user:hub",
                  "work_client": "server",
                  "title": "主会话",
                  "status": "idle",
                  "closed_at": null
                },
                {
                  "id": "user:oppo",
                  "work_client": "oppo-1",
                  "title": "手机任务",
                  "status": "running"
                },
                {
                  "id": "wf:old",
                  "work_client": "local",
                  "closed_at": "2026-11-20T09:00:00Z"
                }
              ]
            }
        """.trimIndent()

        val summary = parseAgentSummaryJson(body)
        assertNotNull(summary)
        val checked = summary!!
        assertEquals("hub", checked.id)
        assertEquals("中枢智能", checked.name)
        assertEquals("协调者", checked.role)
        assertEquals("running", checked.status)
        assertEquals("doubao-pro", checked.model)
        assertEquals("high", checked.reasoningEffort)
        assertTrue(checked.coordinatorEnabled)
        assertEquals(listOf("user:hub", "user:oppo"), checked.windows)
        assertEquals(mapOf("user:oppo" to "oppo-1"), checked.windowClients)
        assertEquals(mapOf("user:hub" to "主会话", "user:oppo" to "手机任务"), checked.windowTitles)
        assertEquals(mapOf("user:hub" to "idle", "user:oppo" to "running"), checked.windowStatuses)
    }

    @Test
    fun parseAgentSummaryFallsBackAndRejectsMalformedJson() {
        val minimal = parseAgentSummaryJson("""{"id":"planner@team"}""")
        assertNotNull(minimal)
        assertEquals("planner", minimal!!.name)
        assertEquals("stopped", minimal.status)
        assertEquals("low", minimal.reasoningEffort)
        assertEquals(listOf("main"), minimal.windows)

        assertNull(parseAgentSummaryJson("{not-json"))
    }

    @Test
    fun parseNativeServerAgentSessionsHistoryAndSseEvents() {
        val wrappedAgent = """
            {
              "agent": {
                "id": "intelligence-hub",
                "name": "智能中枢",
                "description": "全局能力锻造与编排中枢",
                "persona": "hub_orchestrator",
                "workflow": "hub_meta",
                "trigger": "event_only",
                "capability_packs": ["coding", "life-device"],
                "status": "idle",
                "model": "doubao-pro",
                "updated_at": "2026-11-25T16:00:00Z"
              },
              "sessions": [
                {"id": "main", "kind": "main", "title": "主会话", "status": "idle", "engine": "api"},
                {"id": "chat:dev", "kind": "chat", "title": "代码审查", "status": "running", "engine": "acp:codex", "acp_mode": "auto", "acp_model": "gpt-5"},
                {"id": "compact:1", "kind": "compact", "title": "整理", "status": "idle", "engine": "api"},
                {"id": "chat:old", "kind": "chat", "title": "已关闭", "status": "closed", "engine": "api"}
              ],
              "hot_memory": "# 关键记忆\n偏好极简中文回复"
            }
        """.trimIndent()

        val summary = parseAgentSummaryJson(wrappedAgent)
        assertNotNull(summary)
        assertEquals("intelligence-hub", summary!!.id)
        assertEquals("全局能力锻造与编排中枢", summary.role)
        assertEquals(listOf("main", "chat:dev"), summary.windows)
        assertEquals(mapOf("chat:dev" to "codex"), summary.windowAcpAgents)
        assertEquals(mapOf("chat:dev" to "auto"), summary.windowAcpModes)
        assertEquals(mapOf("chat:dev" to "gpt-5"), summary.windowAcpModels)

        val profile = parseAgentProfileJson(wrappedAgent, "intelligence-hub")
        assertNotNull(profile)
        assertEquals("智能中枢", profile!!.title)
        assertEquals(4, profile.windows.size)
        assertEquals(1, profile.memories.size)
        assertTrue(profile.facts.any { it.label == "能力包" && it.items == listOf("coding", "life-device") })

        val historyJson = """
            {
              "history": [
                {"seq": 2, "role": "assistant", "content": "你好！", "created_at": "2026-11-25T16:00:02Z"},
                {"seq": 1, "role": "user", "content": "你好", "created_at": "2026-11-25T16:00:01Z"}
              ]
            }
        """.trimIndent()
        val messages = parseHistoryMessagesJson(historyJson)
        assertEquals(2, messages.size)
        assertEquals("1", messages[0].id)
        assertTrue(messages[0].mine)
        assertEquals("你好", messages[0].text)
        assertEquals("2", messages[1].id)
        assertFalse(messages[1].mine)
        assertEquals("你好！", messages[1].text)

        val json = kotlinx.serialization.json.Json { ignoreUnknownKeys = true }
        val deltaObj = json.parseToJsonElement("""{"type":"content_delta","session_id":"main","delta":"分片文本"}""") as kotlinx.serialization.json.JsonObject
        val deltaEv = parseChatSseEvent(deltaObj)
        assertEquals("answer_delta", deltaEv?.event)
        assertEquals("分片文本", deltaEv?.text)

        val doneObj = json.parseToJsonElement("""{"type":"turn_done","session_id":"main","reply":"完整回答","assistant_seq":12}""") as kotlinx.serialization.json.JsonObject
        val doneEv = parseChatSseEvent(doneObj)
        assertEquals("finished", doneEv?.event)
        assertEquals("完整回答", doneEv?.content)
        assertEquals("12", doneEv?.detail)

        val extractedPaths = extractDownloadPathsFromMessage(
            "看看这张图\n附件 截屏.jpg /api/files/download?path=projects%2Fastmora%2Fshot.jpg\n![截屏](/api/files/download?path=projects%2Fastmora%2Fshot.jpg)",
        )
        assertEquals(listOf("projects/astmora/shot.jpg"), extractedPaths)

        val notices = parseServiceNoticesJson(
            """{"items":[{"id":"n1","level":"warning","attention_level":"L3","category":"choice","title":"待你决策","detail":"请选择方案","agent_id":"intelligence-hub","agent_name":"智能中枢","session_id":"main","count":1,"read":false}],"unread_count":1,"total":1}""",
        )
        assertEquals(1, notices.unreadCount)
        assertEquals("L3", notices.items.single().attentionLevel)

        val packs = parseCapabilityPacksJson(
            """{"packs":[{"id":"life-device","name":"生活管家包","version":"0.1.0","description":"手机操控","source":"app","reserved":false,"main_skills":["device-quick"],"fork_skills":["phone-autopilot"],"required_tools":["bash"],"skill_count":2}]}""",
        )
        assertEquals(1, packs.size)
        assertEquals("life-device", packs.single().id)
        assertEquals(listOf("phone-autopilot"), packs.single().forkSkills)

        val blueprints = parseCapabilityBlueprintsJson(
            """{"blueprints":[{"id":"software-lead","name":"软件项目负责人","description":"全栈研发","persona":"pragmatic_owner","workflow":"lead_engineering","trigger":"event_only","capability_packs":["coding"]}]}""",
        )
        assertEquals("software-lead", blueprints.single().id)

        val ctx = parseSessionContextJson(
            """{"budget":{"estimated_tokens":6400,"max_tokens":128000,"soft_threshold_tokens":83200},"message_count":4,"tool_names":["read","bash"]}""",
        )
        assertEquals(5, ctx?.watermarkPct)
        assertEquals(2, ctx?.toolCount)

        val migratedAgents = decodeAgentsCacheJson(
            """[{"id":"hub","name":"智能中枢","windows":["user:hub","chat:a"],"windowTitles":{"user:hub":"主会话"}}]""",
        )
        assertEquals(listOf("main", "chat:a"), migratedAgents.single().windows)
        assertEquals("主会话", migratedAgents.single().windowTitles["main"])
    }

    @Test
    fun parseTaggedObjectSessionEngineAndAgentFallbackMatchesLiveCorePayload() {
        val livePayload = """
            {
              "agent": {
                "id": "intelligence-hub",
                "name": "智能中枢",
                "description": "全局编排中枢",
                "status": "idle",
                "reasoning_effort": "max",
                "engine": {"type": "acp", "agent_id": "codex"},
                "updated_at": "2026-11-25T17:13:15Z"
              },
              "sessions": [
                {
                  "id": "main",
                  "kind": "main",
                  "status": "active",
                  "engine": {"type": "acp", "agent_id": "codex"},
                  "acp_mode": "auto",
                  "acp_model": "gpt-5.4"
                },
                {
                  "id": "chat:api-window",
                  "kind": "fork",
                  "status": "active",
                  "engine": {"type": "api"}
                }
              ]
            }
        """.trimIndent()

        val summary = parseAgentSummaryJson(livePayload)
        assertNotNull(summary)
        val checked = summary!!
        assertEquals(mapOf("main" to "codex"), checked.windowAcpAgents)
        assertEquals(mapOf("main" to "auto"), checked.windowAcpModes)
        assertEquals(mapOf("main" to "gpt-5.4"), checked.windowAcpModels)
        assertFalse(checked.windowAcpAgents.containsKey("chat:api-window"))

        val profile = parseAgentProfileJson(livePayload, "intelligence-hub")
        assertNotNull(profile)
        assertTrue(profile!!.facts.any { it.label == "引擎" && it.value == "ACP · codex" })
        val mainSession = profile.windows.first { it.id == "main" }
        assertTrue(mainSession.lines.any { it.first == "引擎" && it.second == "ACP · codex (auto · gpt-5.4)" })

        // Agent-level ACP fallback when sessions array omits explicit engine on main
        val fallbackPayload = """
            {
              "id": "intelligence-hub",
              "name": "智能中枢",
              "engine": {"type": "acp", "agent_id": "claude"},
              "sessions": [
                {"id": "main", "kind": "main", "status": "active"}
              ]
            }
        """.trimIndent()
        val fallbackSummary = parseAgentSummaryJson(fallbackPayload)!!
        assertEquals(mapOf("main" to "claude"), fallbackSummary.windowAcpAgents)

        // Model catalog single-shot parser
        val catalog = WorkbenchApi.parseModelCatalogJson(
            """
            {
              "default_model": "",
              "models": [],
              "api_providers": [],
              "acp_agents": [
                {
                  "id": "codex",
                  "name": "Codex",
                  "available": true,
                  "current_mode": "read-only",
                  "current_model": "MiniMax-M3.1-Flash",
                  "modes": [{"id": "auto", "name": "Default"}],
                  "models": [{"id": "gpt-5.4", "name": "gpt-5.4"}]
                }
              ]
            }
            """.trimIndent(),
        )
        assertTrue(catalog.models.isEmpty())
        assertEquals(1, catalog.acpAgents.size)
        assertEquals("codex", catalog.acpAgents.single().id)
        assertEquals("gpt-5.4", catalog.acpAgents.single().models.single().id)
    }

    @Test
    fun parseWorkClientsFiltersBlankIdsAndHandlesMalformedJson() {
        val clients = parseWorkClients(
            """
            {
              "clients": [
                {"id": "oppo", "role": "hands", "name": "Test Phone A", "online": true},
                {"id": " ", "role": "hands", "name": "ignored", "online": false}
              ]
            }
            """.trimIndent(),
        )
        assertEquals(1, clients.size)
        assertEquals(
            WorkClient(id = "oppo", role = "hands", name = "Test Phone A", online = true),
            clients.single(),
        )
        assertEquals(emptyList<WorkClient>(), parseWorkClients("not-json"))
    }

    @Test
    fun sharedRunFrameFoldsReasoningToolsAnswerAndDeduplicatesReplays() {
        val frames = listOf(
            """{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"hub","session":"user:hub","seq":1,"part":0,"replay":false,"event":{"type":"turn_started","session":"user:hub"}}}}""",
            """{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"hub","session":"user:hub","seq":2,"part":0,"replay":false,"event":{"type":"timeline","item":{"type":"reasoning","text":"先确认状态"}}}}}""",
            """{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"hub","session":"user:hub","seq":3,"part":0,"replay":false,"event":{"type":"timeline","item":{"type":"tool_call","status":"running","callId":"call-1","name":"device.capture","detail":"截屏识别","arguments":{"mode":"fast"}}}}}}""",
            """{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"hub","session":"user:hub","seq":4,"part":0,"replay":false,"event":{"type":"timeline","item":{"type":"tool_call","status":"completed","callId":"call-1","name":"device.capture","detail":"截屏识别","output":"exit: 0\nok"}}}}}""",
            """{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"hub","session":"user:hub","seq":5,"part":0,"replay":false,"event":{"type":"timeline","item":{"type":"tool_call","status":"failed","callId":"call-2","name":"shell.run","detail":"失败检查","output":"exit: 1\nfailed"}}}}}""",
            """{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"hub","session":"user:hub","seq":6,"part":0,"replay":false,"event":{"type":"answer_delta","text":"已完成检查"}}}}""",
            """{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"hub","session":"user:hub","seq":6,"part":0,"replay":true,"event":{"type":"answer_delta","text":"已完成检查"}}}}""",
            """{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"hub","session":"user:hub","seq":7,"part":0,"replay":false,"event":{"type":"turn_completed","content":"已完成检查","assistantEntryId":"entry-42"}}}}""",
        )

        val run = frames.fold(null as RemoteChatRun?) { current, raw ->
            val parsed = asWorkbenchRunFrame(raw)
            assertNotNull("frame should parse: $raw", parsed)
            foldSharedRun(current, parsed!!)
        }!!

        assertFalse(run.sending)
        assertEquals("已完成检查", run.liveAnswer)
        assertEquals("entry-42", run.assistantEntryId)
        assertEquals(listOf("思考已完成", "截屏识别", "失败检查", "正在回复"), run.steps.map { it.title })
        assertFalse(run.steps[1].failed)
        assertTrue(run.steps[2].failed)

        assertNull(asWorkbenchRunFrame("""{"type":"ping"}"""))
        assertNull(asWorkbenchRunFrame("{broken"))
    }

    @Test
    fun completedReplayFramesClearRemoteRunWhenEntryAlreadyInJournal() {
        val replayFrames = listOf(
            """{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"hub","session":"user:hub","seq":1,"part":0,"replay":true,"event":{"type":"turn_started","session":"user:hub"}}}}""",
            """{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"hub","session":"user:hub","seq":2,"part":0,"replay":true,"event":{"type":"timeline","item":{"type":"reasoning","text":"检查状态"}}}}}""",
            """{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"hub","session":"user:hub","seq":3,"part":0,"replay":true,"event":{"type":"answer_delta","text":"收到，已处理"}}}}""",
            """{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"hub","session":"user:hub","seq":4,"part":0,"replay":true,"event":{"type":"turn_completed","content":"收到，已处理","assistantEntryId":"entry-42"}}}}""",
        ).map { asWorkbenchRunFrame(it)!! }

        var current: RemoteChatRun? = null
        val res0 = resolveRemoteRunFrame(current, replayFrames[0], setOf("entry-42"))
        current = res0.remoteRun
        assertTrue(current?.sending == true)

        val res1 = resolveRemoteRunFrame(current, replayFrames[1], setOf("entry-42"))
        current = res1.remoteRun
        val res2 = resolveRemoteRunFrame(current, replayFrames[2], setOf("entry-42"))
        current = res2.remoteRun
        assertTrue(current?.sending == true)

        val finalRes = resolveRemoteRunFrame(current, replayFrames[3], setOf("entry-42"))
        assertNull(finalRes.remoteRun)
        assertFalse(finalRes.reloadJournal)
        assertEquals(listOf("正在思考", "正在回复"), finalRes.completedSteps?.map { it.title })

        val errorReplay = asWorkbenchRunFrame(
            """{"type":"session","message":{"type":"agent_stream","payload":{"agentId":"hub","session":"user:hub","seq":5,"part":0,"replay":true,"event":{"type":"turn_failed","error":"boom"}}}}""",
        )!!
        val errRes = resolveRemoteRunFrame(current, errorReplay, setOf("entry-42"))
        assertNull(errRes.remoteRun)
        assertNull(errRes.liveError)

        val uncachedFinish = resolveRemoteRunFrame(current, replayFrames[3].copy(replay = false), emptySet())
        assertNotNull(uncachedFinish.remoteRun)
        assertFalse(uncachedFinish.remoteRun!!.sending)
        assertEquals("entry-42", uncachedFinish.remoteRun!!.assistantEntryId)
        assertTrue(uncachedFinish.reloadJournal)
    }

    @Test
    fun workbenchThemesFaceAndAgentProfileMatchWebDesign() {
        assertFalse(WorkbenchThemeMode.Light.resolveIsDark(true))
        assertTrue(WorkbenchThemeMode.Dark.resolveIsDark(false))
        assertTrue(WorkbenchThemeMode.Terracotta.resolveIsDark(false))
        assertTrue(WorkbenchThemeMode.PureBlack.resolveIsDark(false))

        assertEquals(Color(0xFFFAFAFA), workbenchColorsFor(WorkbenchThemeMode.Light, false).card)
        assertEquals(Color(0xFFD97757), workbenchColorsFor(WorkbenchThemeMode.Terracotta, false).brand)
        assertEquals(Color(0xFF000000), workbenchColorsFor(WorkbenchThemeMode.PureBlack, false).background)
        assertEquals(Color(0xFF282C34), workbenchColorsFor(WorkbenchThemeMode.Slate, false).background)

        assertEquals("枢", faceText("智能中枢", "intelligence-hub"))
        assertEquals("助", faceText("私人助理", "personal-assistant"))
        assertEquals("路", faceText("路径程序员", "realpath-programmer"))
        assertEquals("A", faceText("astmora", "astmora"))
        assertEquals(Color(0xFF8F7838), faceColor("alpha"))
        assertEquals(Color(0xFF5179B0), faceColor("intelligence-hub"))

        val profileDoc = """
            {
              "id": "realpath-programmer",
              "name": "路径程序员",
              "role": {"name": "程序员", "description": "负责代码修改", "instructions": ["保持简洁"]},
              "status": "stopped",
              "model": "MiniMax-M3",
              "reasoning_effort": "high",
              "coordinator_enabled": true,
              "skills": ["android", "rust"],
              "windows": [{"id": "user:realpath-programmer", "title": "主会话", "status": "idle", "place": "main"}],
              "memory": {"items": [{"summary": "记住检查端口", "created_at": "2026-11-21T10:00:00Z"}]}
            }
        """.trimIndent()
        val parsed = parseAgentProfileJson(profileDoc, "realpath-programmer")
        assertNotNull(parsed)
        assertEquals("路径程序员", parsed!!.title)
        assertEquals("程序员", parsed.roleLine)
        assertEquals(1, parsed.windows.size)
        assertEquals(1, parsed.memories.size)
        assertTrue(parsed.facts.any { it.label == "技能" && it.items == listOf("android", "rust") })
        assertTrue(parsed.facts.any { it.label == "主控" && it.value == "开着" })
    }

    @Test
    fun parseWorkspaceFilesAndWorkIssuesMatchServerPayloads() {
        val filesJson = """
            {
              "path": "projects/astmora",
              "root_path": "/home/alex/workspace",
              "total": 2,
              "items": [
                {"name": "server", "path": "projects/astmora/server", "kind": "directory", "size": 0, "modified_at": "2026-11-22T04:00:00Z"},
                {"name": "README.md", "path": "projects/astmora/README.md", "kind": "file", "size": 2048, "modified_at": "2026-11-22T04:01:00Z", "revision": "r1"},
                {"name": "skip-me", "path": "x", "kind": "symlink"}
              ]
            }
        """.trimIndent()
        val listing = parseWorkspaceFileListingJson(filesJson)
        assertEquals("projects/astmora", listing.path)
        assertEquals("/home/alex/workspace", listing.rootPath)
        assertEquals(2, listing.items.size)
        assertEquals("directory", listing.items[0].kind)
        assertEquals(2048L, listing.items[1].size)

        val issuesJson = """
            {
              "items": [
                {"id": 12, "kind": "bug", "status": "open", "title": "修复语音弹窗", "detail": "排查细节", "project": "astmora", "handler": "coder"},
                {"id": 0, "kind": "bug", "status": "open", "title": "invalid"}
              ]
            }
        """.trimIndent()
        val issues = parseWorkIssuesListJson(issuesJson)
        assertEquals(1, issues.size)
        assertEquals(12, issues.single().id)
        assertEquals("open", issues.single().status)

        val detailJson = """
            {
              "item": {"id": 12, "kind": "bug", "status": "fixed", "title": "修复语音弹窗", "detail": "已完成", "project": "astmora"},
              "events": [
                {"id": 101, "issue_id": 12, "actor": "coder", "verb": "fixed", "from_status": "open", "to_status": "fixed", "note": "验证通过", "created_at": "2026-11-22T04:10:00Z"}
              ]
            }
        """.trimIndent()
        val detail = parseWorkIssueDetailJson(detailJson)
        assertNotNull(detail)
        assertEquals("fixed", detail!!.item.status)
        assertEquals(1, detail.events.size)
        assertEquals("验证通过", detail.events.single().note)
    }

    @Test
    fun threadLinesFoldInternalWakesCompressionsAndRespectToolOk() {
        val entries = listOf(
            ChatMessage(
                id = "c1",
                mine = false,
                text = "本次压缩折叠了主会话最早的 128 条记录（总结）",
                at = "2026-11-22T14:32:00Z",
                kind = "compression",
                stop = "compress",
            ),
            ChatMessage(
                id = "c2",
                mine = false,
                text = "本次压缩折叠了主会话最早的 128 条记录（总结）",
                at = "2026-11-22T14:32:01Z",
                kind = "compression",
                stop = "compress",
            ),
            ChatMessage(
                id = "w-inbox",
                mine = true,
                text = "收件箱 1 封。按队列顺序处理，处理完即从收件箱移除。\n1. 来自 auto:coordinator 收到回执",
                at = "2026-11-22T14:33:00Z",
                kind = "user",
                stop = "inbox",
            ),
            ChatMessage(
                id = "a-inbox",
                mine = false,
                text = "内部回执已处理",
                at = "2026-11-22T14:33:05Z",
                kind = "assistant",
                stop = "inbox",
            ),
            ChatMessage(
                id = "w-child",
                mine = true,
                text = "收件箱 1 封。\n1. 来自 user:abc 子窗口 `user:abc`（代码执行，已结束）汇报完成",
                at = "2026-11-22T14:33:10Z",
                kind = "user",
                stop = "inbox",
            ),
            ChatMessage(
                id = "w-human",
                mine = true,
                text = "收件箱 1 封。\n1. 来自 user 我需要看下构建日志",
                at = "2026-11-22T14:34:00Z",
                kind = "user",
                stop = "inbox",
            ),
            ChatMessage(
                id = "t-fail",
                mine = false,
                text = "shell\n{\"cmd\":\"test\"}",
                at = "2026-11-22T14:34:05Z",
                kind = "tool",
                detail = "执行 test",
                ok = false,
            ),
            ChatMessage(
                id = "a1",
                mine = false,
                text = "已完成 `{ok: true}` 检查",
                at = "2026-11-22T14:34:10Z",
                kind = "assistant",
            ),
            ChatMessage(
                id = "w-pulse",
                mine = true,
                text = "<observation>\n当前时间：2026-11-22 23:45",
                at = "2026-11-22T15:45:00Z",
                kind = "user",
                stop = "pulse",
            ),
        )

        val lines = threadLines(entries)
        assertEquals(6, lines.size)

        // Consecutive identical compression notes deduplicated + compaction flag set
        assertEquals(MessageSide.Note, lines[0].side)
        assertTrue(lines[0].compaction)
        assertEquals("上下文已压缩（128 条记录）", compactionBadgeLabel(lines[0].text))

        // auto:coordinator inbox collapsed as Note; assistant stop="inbox" skipped
        assertEquals(MessageSide.Note, lines[1].side)
        assertEquals("收到窗口消息", lines[1].wakeLabel)

        // Child window receipt label parsed
        assertEquals(MessageSide.Note, lines[2].side)
        assertEquals("子窗口回执 · 代码执行", lines[2].wakeLabel)

        // Human inbox relay kept as Mine bubble with cleaned prefix
        assertEquals(MessageSide.Mine, lines[3].side)
        assertEquals("我需要看下构建日志", lines[3].text)

        // Tool with ok=false attached to assistant reply as failed step
        assertEquals(MessageSide.Theirs, lines[4].side)
        assertEquals(1, lines[4].steps.size)
        assertTrue(lines[4].steps.single().failed)

        // Pulse observation collapsed as Note ("系统唤醒")
        assertEquals(MessageSide.Note, lines[5].side)
        assertEquals("系统唤醒", lines[5].wakeLabel)

        // Preview skips pulse and inbox, keeps real assistant JSON reply
        assertEquals("已完成 {ok: true} 检查", previewOf(entries))
        assertEquals("2026-11-22T14:34:10Z", previewAt(entries))
    }

    @Test
    fun parseSecurityApprovalsAndPolicySnapshotJson() {
        val approvals = parseSecurityApprovalsJson(
            """
            {
              "pending_count": 1,
              "items": [
                {
                  "id": "apr-1234abcd",
                  "agent_id": "software-lead",
                  "session_id": "main",
                  "tool_name": "bash",
                  "risk": "high",
                  "title": "敏感数据查询审批",
                  "source": "plugin:data-guard",
                  "category": "sensitive_data",
                  "stage_index": 1,
                  "stage_total": 2,
                  "stage_label": "DBA初审",
                  "details": {
                    "env": "prod",
                    "sql": "SELECT count(*) FROM member_user"
                  },
                  "allowed_decisions": ["allow_once", "downgrade", "deny"],
                  "downgrade_label": "降级脱敏执行",
                  "reason": "git force push requires explicit operator confirmation",
                  "summary": "git push --force origin main",
                  "approval_key": "bash_cmd:git:push",
                  "created_at": "2026-11-26T01:50:00Z"
                },
                {
                  "id": "",
                  "tool_name": "write"
                }
              ]
            }
            """.trimIndent(),
        )
        assertEquals(1, approvals.size)
        val req = approvals.single()
        assertEquals("apr-1234abcd", req.id)
        assertEquals("bash", req.toolName)
        assertEquals("high", req.risk)
        assertEquals("bash_cmd:git:push", req.approvalKey)
        assertEquals("敏感数据查询审批", req.title)
        assertEquals("plugin:data-guard", req.source)
        assertEquals(1, req.stageIndex)
        assertEquals(2, req.stageTotal)
        assertEquals("DBA初审", req.stageLabel)
        assertEquals(listOf("allow_once", "downgrade", "deny"), req.allowedDecisions)
        assertEquals("降级脱敏执行", req.downgradeLabel)
        assertEquals(listOf("env" to "prod", "sql" to "SELECT count(*) FROM member_user"), req.details)
        assertEquals(emptyList<SecurityApprovalItem>(), parseSecurityApprovalsJson("{bad"))

        val snap = parseSecurityPolicySnapshotJson(
            """
            {
              "policy": {
                "mode": "workspace_write",
                "allow_interactive_approvals": true,
                "enable_os_sandbox": true,
                "allow_approval_keys": ["bash_cmd:git:push", "write_outside:/tmp/cache"],
                "deny_rules": ["path:.env*", "bash:npm publish*"]
              },
              "sandbox": {
                "backend": "linux-landlock",
                "abi_version": 7,
                "enforced": true
              },
              "project_policy_path": "/repo/.astmora/policy.yaml",
              "loaded_files": ["/repo/.astmora/policy.yaml"],
              "hooks": [
                {
                  "id": "rustfmt-check",
                  "event": "post_tool_use",
                  "tools": ["write", "edit"],
                  "path_globs": ["*.rs"],
                  "command": "rustfmt --check",
                  "timeout_secs": 10,
                  "blocking": true
                }
              ]
            }
            """.trimIndent(),
        )
        assertNotNull(snap)
        val checked = snap!!
        assertEquals("workspace_write", checked.policy.mode)
        assertEquals(listOf("bash_cmd:git:push", "write_outside:/tmp/cache"), checked.policy.allowApprovalKeys)
        assertEquals(listOf("path:.env*", "bash:npm publish*"), checked.policy.denyRules)
        assertEquals("linux-landlock", checked.sandbox.backend)
        assertEquals(7, checked.sandbox.abiVersion)
        assertTrue(checked.sandbox.enforced)
        assertEquals("/repo/.astmora/policy.yaml", checked.projectPolicyPath)
        assertEquals(1, checked.hooks.size)
        assertEquals("rustfmt-check", checked.hooks.single().id)
        assertEquals("post_tool_use", checked.hooks.single().event)
        assertTrue(checked.hooks.single().blocking)
        assertEquals(listOf("*.rs"), checked.hooks.single().pathGlobs)
        assertNull(parseSecurityPolicySnapshotJson("not-json"))
    }

    @Test
    fun parseBoardSnapshotJsonHandlesAttentionDagsAndSchedules() {
        val snap = parseBoardSnapshotJson(
            """
            {
              "windows": [
                {
                  "agent_id": "intelligence-hub",
                  "agent_name": "智能中枢",
                  "session_id": "main",
                  "session_kind": "main",
                  "running": true,
                  "current_focus": {
                    "id": "att_1",
                    "title": "修复上线告警",
                    "started_at": "2026-11-26T10:00:00Z"
                  },
                  "deferred_stack": [
                    {
                      "id": "att_0",
                      "title": "重构 DAG 看板",
                      "started_at": "2026-11-26T09:30:00Z",
                      "switched_at": "2026-11-26T10:00:00Z"
                    }
                  ]
                }
              ],
              "active_dags": [
                {
                  "id": "dag_release",
                  "title": "发布流水线",
                  "owner_agent_id": "intelligence-hub",
                  "session_id": "main",
                  "status": "active",
                  "nodes": [
                    {
                      "dag_id": "dag_release",
                      "id": "build",
                      "title": "编译构建",
                      "depends_on": [],
                      "status": "running",
                      "window_agent_id": "software-lead",
                      "window_session_id": "fork-bld1",
                      "started_at": "2026-11-26T10:05:00Z"
                    },
                    {
                      "dag_id": "dag_release",
                      "id": "qa",
                      "title": "回归验收",
                      "depends_on": ["build"],
                      "status": "pending"
                    }
                  ]
                }
              ],
              "archived_dags": [
                {
                  "id": "dag_old",
                  "title": "历史已完成 DAG",
                  "owner_agent_id": "intelligence-hub",
                  "session_id": "main",
                  "status": "archived",
                  "archived_at": "2026-11-26T08:00:00Z",
                  "nodes": []
                }
              ],
              "schedules": [
                {
                  "id": "sch_1",
                  "agent_id": "intelligence-hub",
                  "content": "每日晨间巡检",
                  "cron": "0 9 * * *",
                  "next_fire_at": "2026-11-27T01:00:00Z"
                }
              ],
              "counts": {
                "busy_windows": 1,
                "suspended_total": 1,
                "active_dags": 1,
                "archived_dags": 1,
                "running_nodes": 1,
                "upcoming_schedules": 1
              }
            }
            """.trimIndent(),
        )
        assertNotNull(snap)
        val b = snap!!
        assertEquals(1, b.counts.busyWindows)
        assertEquals(1, b.counts.suspendedTotal)
        assertEquals(1, b.counts.activeDags)
        assertEquals(1, b.counts.archivedDags)
        assertEquals(1, b.counts.runningNodes)
        assertEquals(1, b.counts.upcomingSchedules)
        assertEquals("修复上线告警", b.windows.single().currentFocus?.title)
        assertEquals("重构 DAG 看板", b.windows.single().deferredStack.single().title)
        assertEquals("dag_release", b.activeDags.single().id)
        assertEquals("fork-bld1", b.activeDags.single().nodes[0].windowSessionId)
        assertEquals(listOf("build"), b.activeDags.single().nodes[1].dependsOn)
        assertEquals("dag_old", b.archivedDags.single().id)
        assertEquals("每日晨间巡检", b.schedules.single().content)
        assertNull(parseBoardSnapshotJson("invalid"))
    }
}
