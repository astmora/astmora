package ai.astmora.workbench

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NetworkManagementParsingTest {
    private val json = Json { ignoreUnknownKeys = true; isLenient = true }

    @Test
    fun parseNetworkStatusParsesConfigCandidatesSubnetsAndJumps() {
        val raw = """
            {
              "ok": true,
              "mesh_ready": true,
              "self_node_id": "self-node-1",
              "config": {
                "advertise_exit": true,
                "advertise_routes": ["192.168.31.0/24"],
                "accept_routes": true,
                "allow_jump_lan": true,
                "exit_proxy_enabled": true,
                "tun_exit_enabled": true,
                "exit_proxy_bind": "0.0.0.0",
                "exit_proxy_port": 10890,
                "exit_node_id": "exit-184",
                "auto_select_exit": false,
                "bypass_lan": true,
                "bypass_china_ips": true,
                "exclude_routes": ["10.20.0.0/16", ".corp.local"]
              },
              "effective_exit_node_id": "exit-184",
              "effective_exit_node_name": "server-184",
              "proxy_active": true,
              "proxy_addr": "0.0.0.0:10890",
              "proxy_traffic": {
                "active_connections": 3,
                "total_connections": 42,
                "bytes_tx": 1536,
                "bytes_rx": 2097152
              },
              "tun_exit_active": true,
              "tun_exit_traffic": {
                "active_connections": 5,
                "total_connections": 18,
                "bytes_tx": 4096,
                "bytes_rx": 65536
              },
              "local_physical_subnets": ["192.168.31.0/24"],
              "available_exit_nodes": [
                {
                  "node_id": "exit-184",
                  "name": "server-184",
                  "mesh_ip": "10.123.45.10",
                  "os": "linux",
                  "arch": "x86_64",
                  "online": true,
                  "advertise_exit": true,
                  "allow_jump_lan": true,
                  "advertise_routes": ["10.0.0.0/24"],
                  "active": true
                }
              ],
              "active_subnet_routes": [
                {
                  "cidr": "10.0.0.0/24",
                  "node_id": "exit-184",
                  "node_name": "server-184",
                  "active": true,
                  "skipped_local_conflict": false
                }
              ],
              "jump_rules": [
                {
                  "id": "jump-rdp",
                  "name": "办公室 RDP",
                  "kind": "tcp_forward",
                  "jump_node_id": "exit-184",
                  "jump_node_name": "server-184",
                  "local_bind": "127.0.0.1",
                  "local_port": 13389,
                  "remote_host": "192.168.1.50",
                  "remote_port": 3389,
                  "enabled": true,
                  "jump_node_online": true,
                  "active": true,
                  "bound_addr": "127.0.0.1:13389",
                  "traffic": { "active_connections": 1, "total_connections": 2, "bytes_tx": 512, "bytes_rx": 1024 }
                }
              ],
              "bypass_rule_errors": ["line 2: unsupported rule 'BAD,1.2.3.4'"]
            }
        """.trimIndent()

        val obj = json.parseToJsonElement(raw) as JsonObject
        val status = MeshNetworkClient.parseNetworkStatus(obj)

        assertTrue(status.meshReady)
        assertTrue(status.proxyActive)
        assertTrue(status.config.tunExitEnabled)
        assertTrue(status.tunExitActive)
        assertEquals(5L, status.tunExitTraffic.activeConnections)
        assertEquals("4.0 KB", formatNetworkBytes(status.tunExitTraffic.bytesTx))
        assertEquals("64.0 KB", formatNetworkBytes(status.tunExitTraffic.bytesRx))
        assertEquals(NetworkTakeoverMode.SYSTEM_VPN, NetworkTakeoverMode.fromPrefValue("system_vpn"))
        assertEquals(NetworkTakeoverMode.ROOT_TRANSPARENT, NetworkTakeoverMode.fromPrefValue("root_transparent"))
        assertEquals(NetworkTakeoverMode.ROOT_TRANSPARENT, NetworkTakeoverMode.fromPrefValue(null))
        assertEquals("server-184", status.effectiveExitNodeName)
        assertEquals("127.0.0.1:10890", displayNetworkProxyHost(status.proxyAddr))
        assertEquals("1.5 KB", formatNetworkBytes(status.proxyTraffic.bytesTx))
        assertEquals("2.0 MB", formatNetworkBytes(status.proxyTraffic.bytesRx))
        assertEquals(listOf("192.168.31.0/24"), status.config.advertiseRoutes)
        assertEquals(listOf("10.20.0.0/16", ".corp.local"), status.config.excludeRoutes)
        assertEquals(1, status.availableExitNodes.size)
        assertTrue(status.availableExitNodes[0].advertiseExit)
        assertEquals("10.123.45.10", status.availableExitNodes[0].meshIp)
        assertEquals(1, status.activeSubnetRoutes.size)
        assertEquals(1, status.jumpRules.size)
        assertEquals("办公室 RDP", status.jumpRules[0].name)
        assertEquals(3389, status.jumpRules[0].remotePort)
        assertEquals(listOf("line 2: unsupported rule 'BAD,1.2.3.4'"), status.bypassRuleErrors)
    }

    @Test
    fun parseNetworkStatusParsesExitHealthAndDegradeReason() {
        val raw = """
            {
              "ok": true,
              "mesh_ready": true,
              "self_node_id": "self-node-1",
              "config": {
                "exit_node_id": "relay-130",
                "auto_select_exit": true,
                "exit_health_failover": true,
                "exit_rtt_threshold_ms": 1200
              },
              "effective_exit_node_id": "exit-184",
              "effective_exit_node_name": "server-184",
              "exit_health": {
                "failover_enabled": true,
                "rtt_threshold_ms": 1200,
                "probe_interval_secs": 20,
                "min_bad_probes": 3,
                "sustain_secs": 45,
                "recover_good_probes": 3,
                "cooldown_secs": 180,
                "degraded": true,
                "degraded_node_id": "relay-130",
                "degraded_reason": "首选出口节点「relay-130」连续 3 次健康探测失败（最近一次：Mesh Ping 超时（8s））",
                "degraded_at": "2026-12-14T02:00:00Z",
                "cooldown_until": "2026-12-14T02:03:00Z",
                "nodes": [
                  {
                    "node_id": "relay-130",
                    "name": "relay-130",
                    "ok": false,
                    "error": "Mesh Ping 超时（8s）",
                    "last_probe_at": "2026-12-14T02:00:00Z",
                    "consecutive_bad": 3,
                    "unhealthy_secs": 60
                  },
                  {
                    "node_id": "exit-184",
                    "name": "server-184",
                    "ok": true,
                    "rtt_ms": 171,
                    "path": "direct:144.225.124.184:16993",
                    "last_probe_at": "2026-12-14T02:00:05Z",
                    "consecutive_bad": 0
                  }
                ]
              }
            }
        """.trimIndent()

        val status = MeshNetworkClient.parseNetworkStatus(json.parseToJsonElement(raw) as JsonObject)

        assertTrue(status.config.exitHealthFailover)
        assertEquals(1200L, status.config.exitRttThresholdMs)

        val health = status.exitHealth
        assertTrue(health.failoverEnabled)
        assertTrue(health.degraded)
        assertEquals("relay-130", health.degradedNodeId)
        assertTrue(health.degradedReason.contains("连续 3 次"))
        assertEquals(180L, health.cooldownSecs)
        assertEquals(3, health.recoverGoodProbes)
        assertEquals(2, health.nodes.size)

        val degradedNode = health.nodes.first { it.nodeId == "relay-130" }
        assertFalse(degradedNode.ok)
        assertFalse(degradedNode.hasRtt)
        assertEquals(3, degradedNode.consecutiveBad)
        assertEquals(60L, degradedNode.unhealthySecs)

        val healthyNode = health.nodes.first { it.nodeId == "exit-184" }
        assertTrue(healthyNode.ok)
        assertTrue(healthyNode.hasRtt)
        assertEquals(171L, healthyNode.rttMs)

        // Older daemons without `exit_health` must still parse with safe defaults.
        val bare = MeshNetworkClient.parseNetworkStatus(
            json.parseToJsonElement("""{"ok":true,"config":{}}""") as JsonObject,
        )
        assertFalse(bare.exitHealth.degraded)
        assertTrue(bare.exitHealth.nodes.isEmpty())
        assertTrue(bare.config.exitHealthFailover)
        assertEquals(1500L, bare.config.exitRttThresholdMs)
    }

    @Test
    fun parseTunStatusHandlesRunningAndIdleStates() {
        val raw = """
            {
              "enabled": true,
              "running": true,
              "interface_name": "astmora0",
              "mesh_ip": "10.123.45.1",
              "cidr": "10.123.45.0/24",
              "mtu": 1280,
              "peer_count": 4,
              "tx_packets": 100,
              "rx_packets": 200,
              "tx_bytes": 4096,
              "rx_bytes": 8192
            }
        """.trimIndent()
        val tun = MeshNetworkClient.parseTunStatus(json.parseToJsonElement(raw) as JsonObject)
        assertTrue(tun.enabled)
        assertTrue(tun.running)
        assertEquals("astmora0", tun.interfaceName)
        assertEquals("10.123.45.1", tun.meshIp)
        assertEquals(4, tun.peerCount)
        assertEquals("4.0 KB", formatNetworkBytes(tun.txBytes))
        assertFalse(formatNetworkBytes(0).isEmpty())
    }

    @Test
    fun normalizeVpnAllowedPackagesFiltersSelfInvalidAndDuplicates() {
        val cleaned = normalizeVpnAllowedPackages(
            raw = listOf(
                "  com.datalink.miyi  ",
                "ai.astmora",
                "ai.astmora.pinselftest",
                "com.datalink.miyi",
                "",
                "bad_no_dot",
                "123.invalid.pkg",
                "com.foo.bar;rm",
            ),
            selfPackage = "ai.astmora",
        )
        assertEquals(listOf("com.datalink.miyi", "ai.astmora.pinselftest"), cleaned)
        assertTrue(normalizeVpnAllowedPackages(listOf("ai.astmora.dev"), "ai.astmora.dev").isEmpty())
    }
}
