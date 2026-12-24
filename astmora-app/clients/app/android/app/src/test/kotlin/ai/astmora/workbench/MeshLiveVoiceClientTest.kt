package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class MeshLiveVoiceClientTest {
    @Test
    fun resolveTargetKeyHandlesDirectTunnelAndStandardTargets() {
        // Direct Mesh tunnel from MeshSettingsCard sets deviceId = "local" and overrideBaseUrl != "".
        assertEquals(
            "workstation",
            MeshLiveProtocol.resolveTargetKey(
                deviceId = "local",
                deviceName = "workstation",
                overrideBaseUrl = "http://127.0.0.1:41234",
            ),
        )
        assertEquals(
            "node-abc",
            MeshLiveProtocol.resolveTargetKey(
                deviceId = "node-abc",
                deviceName = "WORK-M",
                overrideBaseUrl = "",
            ),
        )
        assertEquals(
            "local",
            MeshLiveProtocol.resolveTargetKey(
                deviceId = "",
                deviceName = "",
                overrideBaseUrl = "",
            ),
        )
    }

    @Test
    fun buildsLiveWebSocketUrlsAndOrdersHubBeforeOverride() {
        assertEquals(
            "wss://hub.example.com/api/live-control/ws?device_id=workstation&token=tok123",
            MeshLiveProtocol.buildLiveWsUrl("https://hub.example.com/", "workstation", "tok123"),
        )
        assertEquals(
            listOf("http://192.168.31.110:8000", "http://10.0.0.2:8000", "http://127.0.0.1:41000"),
            MeshLiveProtocol.resolveOrderedHubUrls(
                activeBaseUrl = "http://192.168.31.110:8000/",
                candidateBaseUrls = listOf("http://192.168.31.110:8000", "http://10.0.0.2:8000"),
                overrideBaseUrl = "http://127.0.0.1:41000",
            ),
        )
    }

    @Test
    fun parsesLiveWsFramesAcrossInitStepResultAndConfirm() {
        val initEvents = MeshLiveProtocol.parseLiveWsFrame(
            """
            {
              "type": "init",
              "device_id": "a52e",
              "controlState": { "control_mode": "dry_run", "human_takeover": false },
              "pendingConfirms": [
                {
                  "confirm_id": "c-1",
                  "device_id": "a52e",
                  "category": "payment",
                  "summary": "确认提交表单",
                  "command": "click 120 300",
                  "timeout_secs": 30,
                  "expires_at_ms": 1700000000000
                }
              ]
            }
            """.trimIndent(),
        )
        assertEquals(1, initEvents.size)
        val init = initEvents[0] as MeshLiveServerEvent.Init
        assertEquals("a52e", init.deviceId)
        assertEquals(MeshLiveMode.Background, init.mode)
        assertEquals(1, init.pendingConfirms.size)
        assertEquals("c-1", init.pendingConfirms[0].confirmId)

        val stepEvents = MeshLiveProtocol.parseLiveWsFrame(
            """
            {
              "type": "planner_event",
              "event": {
                "type": "status",
                "message": "正在打开 Chrome 查天气"
              }
            }
            """.trimIndent(),
        )
        val step = stepEvents[0] as MeshLiveServerEvent.PlannerEvent
        assertEquals("status", step.eventType)
        assertEquals("正在打开 Chrome 查天气", step.message)

        val resultEvents = MeshLiveProtocol.parseLiveWsFrame(
            """
            {
              "type": "command_result",
              "ok": true,
              "result": {
                "source": "mesh_browser_agent",
                "reply": "北京今天晴，气温 12°C",
                "target_device_id": "node-104",
                "target_device_name": "workstation",
                "target_switched": true,
                "clocks": { "total_ms": 840 }
              }
            }
            """.trimIndent(),
        )
        val res = resultEvents[0] as MeshLiveServerEvent.CommandResult
        assertTrue(res.ok)
        assertTrue(res.targetSwitched)
        assertEquals("workstation", res.targetDeviceName)
        assertEquals(840L, res.totalMs)
        assertEquals("[→ workstation] 北京今天晴，气温 12°C", MeshLiveProtocol.summarizeCommandResult(res))
        assertEquals("北京今天晴，气温 12°C", MeshLiveProtocol.prepareTtsText("[→ workstation] 北京今天晴，气温 12°C · 840ms"))

        val modeEvents = MeshLiveProtocol.parseLiveWsFrame(
            """
            {
              "type": "takeover_changed",
              "controlState": { "control_mode": "background", "human_takeover": true }
            }
            """.trimIndent(),
        )
        val state = modeEvents[0] as MeshLiveServerEvent.StateChanged
        assertEquals(MeshLiveMode.Background, state.mode)
        assertTrue(state.humanTakeover)
        assertFalse(MeshLiveProtocol.prepareTtsText("  ").isNotEmpty())
    }

    @Test
    fun defaultsToIsolationScreenModeAndOnlyExposesTwoFixedModes() {
        assertEquals(listOf(MeshLiveMode.Background, MeshLiveMode.Drive), MeshLiveMode.entries)
        assertEquals("隔离屏", MeshLiveMode.Background.label)
        assertEquals("主屏幕", MeshLiveMode.Drive.label)
        assertEquals(MeshLiveMode.Background, MeshLiveUiState().mode)
        assertEquals(MeshLiveMode.Background, MeshLiveMode.fromWire("guide"))
        assertEquals(MeshLiveMode.Background, MeshLiveMode.fromWire("dry_run"))
        assertEquals(MeshLiveMode.Drive, MeshLiveMode.fromWire("drive"))

        val virtualWsPayload = MeshLiveProtocol.buildCommandPayloadJson(
            text = "打开百度查北京天气",
            mode = MeshLiveMode.Background,
            displayId = 0,
        )
        assertTrue(virtualWsPayload.contains("\"display\":\"@virtual\""))
        assertTrue(virtualWsPayload.contains("\"type\":\"command\""))

        val driveWsPayload = MeshLiveProtocol.buildCommandPayloadJson(
            text = "向下滚",
            mode = MeshLiveMode.Drive,
            displayId = 0,
        )
        assertFalse(driveWsPayload.contains("@virtual"))

        val virtualHttpPayload = MeshLiveProtocol.buildHttpCommandPayloadJson(
            deviceId = "workstation",
            text = "打开微信",
            mode = MeshLiveMode.Background,
        )
        assertTrue(virtualHttpPayload.contains("\"display\":\"@virtual\""))
        assertTrue(virtualHttpPayload.contains("\"device_id\":\"workstation\""))

        val driveHttpPayload = MeshLiveProtocol.buildHttpCommandPayloadJson(
            deviceId = "workstation",
            text = "切到主屏幕操作",
            mode = MeshLiveMode.Drive,
        )
        assertFalse(driveHttpPayload.contains("@virtual"))
    }
}
