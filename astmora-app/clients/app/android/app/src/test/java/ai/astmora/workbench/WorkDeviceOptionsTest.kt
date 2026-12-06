package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class WorkDeviceOptionsTest {
    @Test
    fun localStaysTheDefaultAndOnlyOnlineNonLocalPeersAreListed() {
        val clients = listOf(
            WorkClient(id = "ml:self", role = "moralink", name = "本机节点", online = true, isLocal = true),
            WorkClient(id = "desk", role = "hands", name = "办公机", online = true),
            WorkClient(id = "ml:pc-1", role = "moralink", name = "家里 PC", online = true),
            WorkClient(id = "acp-box", role = "acp", name = "ACP 节点", online = true),
            WorkClient(id = "gone", role = "hands", name = "旧机器", online = false),
            WorkClient(id = "phone", role = "bridge", name = "手机", online = true),
        )

        assertEquals(
            listOf(
                "local" to "本机",
                "desk" to "办公机",
                "acp-box" to "ACP 节点",
            ),
            workDeviceOptions("", clients),
        )
    }

    @Test
    fun theSelectedOfflineClientStaysVisible() {
        val clients = listOf(WorkClient(id = "gone", role = "hands", name = "旧机器", online = false))

        assertEquals("旧机器（离线）", workDeviceLabel("gone", clients))
        assertEquals(
            listOf("local" to "本机", "gone" to "旧机器（离线）"),
            workDeviceOptions("gone", clients),
        )
    }

    @Test
    fun aMissingSelectionStillShowsItsId() {
        assertEquals(
            listOf("local" to "本机", "cli-1" to "cli-1"),
            workDeviceOptions("cli-1", emptyList()),
        )
    }

    @Test
    fun localNamesStayLocal() {
        assertEquals("本机", workDeviceLabel("", emptyList()))
        assertEquals("本机", workDeviceLabel("local", emptyList()))
        assertEquals("本机", workDeviceLabel("server", emptyList()))
    }

    @Test
    fun remoteAcpPeerFiltersLocalMoraLinkAndNoAcpNodes() {
        val local = WorkClient(
            id = "dev-local",
            role = "hands",
            name = "本机",
            online = true,
            isLocal = true,
            acpAgents = listOf(AcpAgentOption(id = "codex", name = "Codex", available = true)),
        )
        val joinedPeerWithAcp = WorkClient(
            id = "dev-peer-1",
            role = "hands",
            name = "WORK-M",
            online = true,
            acpAgents = listOf(AcpAgentOption(id = "claude", name = "Claude", available = true)),
        )
        val moralinkPeer = WorkClient(
            id = "ml:peer-1",
            role = "moralink",
            name = "Mac Studio",
            online = true,
            acpAgents = listOf(AcpAgentOption(id = "claude", name = "Claude", available = true)),
        )
        val peerNoAcp = WorkClient(
            id = "dev-peer-2",
            role = "hands",
            name = "NAS",
            online = true,
            acpAgents = emptyList(),
        )
        assertFalse(isRemoteAcpPeer(local, "dev-local"))
        assertTrue(isRemoteAcpPeer(joinedPeerWithAcp, "dev-local"))
        assertFalse(isRemoteAcpPeer(moralinkPeer, "dev-local"))
        assertFalse(isRemoteAcpPeer(peerNoAcp, "dev-local"))
    }

    @Test
    fun brainHandsHelpersAndAgentParsingHandleLocalOverrideAndSplitDirections() {
        val clients = listOf(
            WorkClient(id = "dev-win", role = "hands", name = "WORK-M", online = true),
            WorkClient(id = "dev-ws", role = "hands", name = "workstation", online = true),
        )

        // Same-machine (remote inherits agent device, local has no tag)
        assertEquals("dev-win", resolveEffectiveAcpDevice("", "dev-win"))
        assertFalse(isBrainHandsSplit("dev-win", "dev-win"))
        assertEquals("WORK-M", formatBrainHandsSplitTag("dev-win", "dev-win", clients))
        assertEquals("", formatBrainHandsSplitTag("", "", clients))

        // Direction 1: Center Host Brain ("local") -> Remote Hands (WORK-M)
        assertEquals("local", resolveEffectiveAcpDevice("local", "dev-win"))
        assertTrue(isBrainHandsSplit("local", "dev-win"))
        assertEquals("本机 → WORK-M", formatBrainHandsSplitTag("local", "dev-win", clients))

        // Direction 2: Remote Brain (workstation) -> Remote Hands (WORK-M)
        assertTrue(isBrainHandsSplit("dev-ws", "dev-win"))
        assertEquals("workstation → WORK-M", formatBrainHandsSplitTag("dev-ws", "dev-win", clients))

        // Direction 3: Remote Brain (workstation) -> Center Host Hands ("")
        assertTrue(isBrainHandsSplit("dev-ws", ""))
        assertEquals("workstation → 本机", formatBrainHandsSplitTag("dev-ws", "", clients))

        // Session parsing keeps explicit "local" sentinel intact
        val summary = parseAgentSummaryJson(
            """
            {
              "agent": {
                "id": "win-coder",
                "name": "Win Coder",
                "device_id": "dev-win",
                "engine": {"type": "acp", "agent_id": "claude"}
              },
              "sessions": [
                {
                  "id": "main",
                  "acp_device": "local",
                  "target_device": "dev-win",
                  "engine": {"type": "acp", "agent_id": "claude"}
                },
                {
                  "id": "same",
                  "acp_device": "",
                  "target_device": "dev-win",
                  "engine": {"type": "acp", "agent_id": "codex"}
                }
              ]
            }
            """.trimIndent(),
        )!!
        assertEquals("local", summary.windowAcpDevices["main"])
        assertEquals("dev-win", summary.windowAcpDevices["same"])
    }
}
