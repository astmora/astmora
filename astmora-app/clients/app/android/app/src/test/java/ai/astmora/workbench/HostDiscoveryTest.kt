package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class HostDiscoveryTest {
    @Test
    fun `parses UDP discovery reply into LAN host using sender IP and advertised port`() {
        val raw = """{"service":"astmora","proto":1,"daemon_id":"d-123","name":"Studio PC","port":8100,
            "version":"0.1.0","os":"linux","arch":"x86_64","require_remote_auth":true}"""
        val host = parseDiscoveredLanHost(raw, "/192.168.1.20", latencyMs = 12)!!
        assertEquals("d-123", host.daemonId)
        assertEquals("Studio PC", host.name)
        assertEquals("http://192.168.1.20:8100", host.baseUrl)
        assertEquals(HostDiscoverySource.Lan, host.source)
        assertTrue(host.requireAuth)
        assertEquals(12L, host.latencyMs)
    }

    @Test
    fun `rejects replies without service tag or daemon id`() {
        assertNull(parseDiscoveredLanHost("""{"daemon_id":"d"}""", "10.0.0.2"))
        assertNull(parseDiscoveredLanHost("""{"service":"astmora"}""", "10.0.0.2"))
        assertNull(parseDiscoveredLanHost("not json", "10.0.0.2"))
        // daemon/info payloads have no service tag but are accepted when explicitly allowed.
        val info = parseDiscoveredLanHost("""{"daemon_id":"d","name":"","port":8000}""", "10.0.0.2", requireServiceTag = false)!!
        assertEquals("http://10.0.0.2:8000", info.baseUrl)
        assertEquals("d", info.name)
        assertFalse(info.requireAuth)
    }

    @Test
    fun `subnet scan targets cover the local slash 24 excluding self`() {
        val targets = subnetScanTargets("192.168.1.7")
        assertEquals(253, targets.size)
        assertFalse(targets.contains("192.168.1.7"))
        assertTrue(targets.contains("192.168.1.1"))
        assertTrue(targets.contains("192.168.1.254"))
        assertTrue(subnetScanTargets("bad").isEmpty())
    }

    @Test
    fun `computes directed broadcast address`() {
        assertEquals("192.168.1.255", ipv4BroadcastAddress("192.168.1.7", 24))
        assertEquals("10.0.255.255", ipv4BroadcastAddress("10.0.3.4", 16))
        assertEquals("172.16.0.127", ipv4BroadcastAddress("172.16.0.10", 25))
        assertNull(ipv4BroadcastAddress("192.168.1.1", 32))
    }

    @Test
    fun `merge keeps fastest route per daemon and lists LAN before Mesh`() {
        val merged = mergeDiscoveredHosts(
            listOf(
                DiscoveredHost("mesh:n1", "Zeta", HostDiscoverySource.Mesh, meshNodeId = "n1"),
                DiscoveredHost("d1", "Beta", HostDiscoverySource.Lan, baseUrl = "http://10.0.0.5:8000", latencyMs = 40),
                DiscoveredHost("d1", "Beta", HostDiscoverySource.Lan, baseUrl = "http://10.0.0.6:8000", latencyMs = 8),
                DiscoveredHost("d2", "Alpha", HostDiscoverySource.Lan, baseUrl = "http://10.0.0.9:8000", latencyMs = 20),
            ),
        )
        assertEquals(listOf("d2", "d1", "mesh:n1"), merged.map { it.daemonId })
        assertEquals("http://10.0.0.6:8000", merged[1].baseUrl)
    }

    @Test
    fun `parses acp agents and node id from replies`() {
        val udp = parseDiscoveredLanHost(
            """{"service":"astmora","daemon_id":"d","port":8000,"acp_agents":["claude","codex"]}""",
            "10.0.0.2",
        )!!
        assertEquals(listOf("claude", "codex"), udp.acpAgents)
        val info = parseDiscoveredLanHost(
            """{"daemon_id":"d","node_id":"n9","acp_agents":["gemini"]}""",
            "10.0.0.2",
            requireServiceTag = false,
        )!!
        assertEquals("n9", info.meshNodeId)
        assertEquals(listOf("gemini"), info.acpAgents)
    }

    @Test
    fun `merge fills node id across replies and drops mesh duplicate of a LAN host`() {
        val merged = mergeDiscoveredHosts(
            listOf(
                DiscoveredHost("d1", "PC", HostDiscoverySource.Lan, baseUrl = "http://10.0.0.5:8000", latencyMs = 3),
                DiscoveredHost("d1", "PC", HostDiscoverySource.Lan, baseUrl = "http://10.0.0.5:8000", latencyMs = 30,
                    meshNodeId = "n1", acpAgents = listOf("claude")),
                DiscoveredHost("mesh:n1", "PC", HostDiscoverySource.Mesh, meshNodeId = "n1"),
            ),
        )
        assertEquals(1, merged.size)
        assertEquals("n1", merged[0].meshNodeId)
        assertEquals(listOf("claude"), merged[0].acpAgents)
    }

    @Test
    fun `matches shared ACP devices to discovered hosts by node id, IP, then unique name`() {
        val lan = DiscoveredHost("d1", "Studio-PC", HostDiscoverySource.Lan, baseUrl = "http://192.168.1.20:8000",
            latencyMs = 5, acpAgents = listOf("claude"))
        val mesh = DiscoveredHost("mesh:n2", "Laptop", HostDiscoverySource.Mesh, meshNodeId = "n2", acpAgents = listOf("codex"))
        val hosts = listOf(lan, mesh)
        fun client(id: String, name: String = "", address: String = "", node: String = "") =
            WorkClient(id = id, role = "acp", name = name, online = true, address = address, meshNodeId = node)

        assertEquals(mesh, matchDiscoveredHost(client("a", node = "n2"), hosts))
        assertEquals(lan, matchDiscoveredHost(client("b", address = "192.168.1.20:53211"), hosts))
        assertEquals(lan, matchDiscoveredHost(client("c", name = "studio pc.local".replace(" ", "-")), hosts))
        assertNull(matchDiscoveredHost(client("d", name = "Other"), hosts))

        assertTrue(discoveredRouteRank(lan) < discoveredRouteRank(mesh))
        assertTrue(discoveredRouteRank(mesh) < discoveredRouteRank(null))

        // d1 is shared (client b), mesh:n2 is not; the current host is excluded.
        val unshared = unsharedAcpHosts(hosts, listOf(client("b", address = "192.168.1.20")), currentDaemonId = "")
        assertEquals(listOf("mesh:n2"), unshared.map { it.daemonId })
        assertTrue(unsharedAcpHosts(hosts, emptyList(), currentDaemonId = "mesh:n2").none { it.daemonId == "mesh:n2" })
        assertEquals("局域网 · 5 ms", discoveredRouteLabel(lan))
    }
}
