package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ServerEndpointConfigTest {
    @Test
    fun `normalizeServerBaseUrl accepts bare IP, explicit port, schemes, ws URLs, and IPv6`() {
        assertEquals("http://192.168.1.110:8000", normalizeServerBaseUrl("192.168.1.110"))
        assertEquals("http://192.168.1.110:9000", normalizeServerBaseUrl("192.168.1.110:9000/"))
        assertEquals("https://astmora.example.com", normalizeServerBaseUrl("https://astmora.example.com/"))
        assertEquals("http://astmora.example.com", normalizeServerBaseUrl("http://astmora.example.com"))
        assertEquals("http://10.0.0.110:8000", normalizeServerBaseUrl("ws://10.0.0.110:8000/ws"))
        assertEquals("https://astmora.example.com", normalizeServerBaseUrl("wss://astmora.example.com/ws/"))
        assertEquals("http://[fd00::1]:8000", normalizeServerBaseUrl("[fd00::1]"))
        assertEquals("http://[fd00::1]:9000", normalizeServerBaseUrl("[fd00::1]:9000/"))

        assertNull(normalizeServerBaseUrl(""))
        assertNull(normalizeServerBaseUrl("   "))
        assertNull(normalizeServerBaseUrl("http://"))
        assertNull(normalizeServerBaseUrl("bad host with spaces"))
        assertNull(normalizeServerBaseUrl("ftp://192.168.1.10"))
        assertNull(normalizeServerBaseUrl("http://user:pass@192.168.1.10:8000"))
        assertNull(normalizeServerBaseUrl("https://example.com?foo=bar"))
    }

    @Test
    fun `websocketUrlForBase and httpBaseFromWebSocketUrl round trip`() {
        val lanHttp = "http://192.168.1.110:8000"
        val lanWs = websocketUrlForBase(lanHttp)
        assertEquals("ws://192.168.1.110:8000/ws", lanWs)
        assertEquals(lanHttp, httpBaseFromWebSocketUrl(lanWs))

        val publicHttps = "https://astmora.example.com"
        val publicWss = websocketUrlForBase(publicHttps)
        assertEquals("wss://astmora.example.com/ws", publicWss)
        assertEquals(publicHttps, httpBaseFromWebSocketUrl(publicWss))
    }

    @Test
    fun `inferServerNetworkKind distinguishes LAN and Public hosts`() {
        assertEquals(ServerNetworkKind.Lan, inferServerNetworkKind("192.168.1.110"))
        assertEquals(ServerNetworkKind.Lan, inferServerNetworkKind("10.0.0.2"))
        assertEquals(ServerNetworkKind.Lan, inferServerNetworkKind("172.20.1.5"))
        assertEquals(ServerNetworkKind.Lan, inferServerNetworkKind("nas.local"))
        assertEquals(ServerNetworkKind.Lan, inferServerNetworkKind("localhost"))
        assertEquals(ServerNetworkKind.Lan, inferServerNetworkKind("[fd00::1]"))

        assertEquals(ServerNetworkKind.Public, inferServerNetworkKind("203.0.113.30"))
        assertEquals(ServerNetworkKind.Public, inferServerNetworkKind("https://astmora.example.com"))
        assertEquals(ServerNetworkKind.Public, inferServerNetworkKind("http://172.32.0.1:8000"))
    }

    @Test
    fun `resolveCandidateEndpoints respects Wi-Fi priority, cooldown failover, cellular public priority, and Wi-Fi failback`() {
        val lan = ServerEndpoint(
            id = "lan-1",
            label = "家里局域网",
            baseUrl = "http://192.168.1.110:8000",
            kind = ServerNetworkKind.Lan,
            enabled = true,
        )
        val publicBackup = ServerEndpoint(
            id = "pub-1",
            label = "公网备用",
            baseUrl = "https://astmora.example.com",
            kind = ServerNetworkKind.Public,
            enabled = true,
        )
        val disabled = ServerEndpoint(
            id = "lan-off",
            label = "停用",
            baseUrl = "http://10.0.0.8:8000",
            kind = ServerNetworkKind.Lan,
            enabled = false,
        )
        val all = listOf(lan, publicBackup, disabled)
        val now = 100_000L

        // Wi-Fi respects [LAN, Public] order and filters out disabled entries
        assertEquals(
            listOf(lan, publicBackup),
            resolveCandidateEndpoints(
                endpoints = all,
                activeBaseUrl = lan.baseUrl,
                activeOnLocalTransport = true,
                hasLocalTransport = true,
                recentFailures = emptyMap(),
                nowMs = now,
            ),
        )

        // Failure cooldown demotes failed #1 LAN behind #2 Public
        assertEquals(
            listOf(publicBackup, lan),
            resolveCandidateEndpoints(
                endpoints = all,
                activeBaseUrl = lan.baseUrl,
                activeOnLocalTransport = true,
                hasLocalTransport = true,
                recentFailures = mapOf(lan.baseUrl to now - 5_000L),
                nowMs = now,
            ),
        )

        // When all enabled endpoints are in cooldown, base ordering is preserved
        assertEquals(
            listOf(lan, publicBackup),
            resolveCandidateEndpoints(
                endpoints = all,
                activeBaseUrl = lan.baseUrl,
                activeOnLocalTransport = true,
                hasLocalTransport = true,
                recentFailures = mapOf(
                    lan.baseUrl to now - 5_000L,
                    publicBackup.baseUrl to now - 2_000L,
                ),
                nowMs = now,
            ),
        )

        // Cellular automatically puts Public ahead of LAN even if activeBaseUrl was LAN on Wi-Fi
        assertEquals(
            listOf(publicBackup, lan),
            resolveCandidateEndpoints(
                endpoints = all,
                activeBaseUrl = lan.baseUrl,
                activeOnLocalTransport = true,
                hasLocalTransport = false,
                recentFailures = emptyMap(),
                nowMs = now,
            ),
        )

        // Returning from Cellular (activeOnLocalTransport == false) to Wi-Fi fails back to higher-priority LAN
        assertEquals(
            listOf(lan, publicBackup),
            resolveCandidateEndpoints(
                endpoints = all,
                activeBaseUrl = publicBackup.baseUrl,
                activeOnLocalTransport = false,
                hasLocalTransport = true,
                recentFailures = emptyMap(),
                nowMs = now,
            ),
        )

        // If Public was explicitly used/selected on Wi-Fi (activeOnLocalTransport == true), keep Public first
        assertEquals(
            listOf(publicBackup, lan),
            resolveCandidateEndpoints(
                endpoints = all,
                activeBaseUrl = publicBackup.baseUrl,
                activeOnLocalTransport = true,
                hasLocalTransport = true,
                recentFailures = emptyMap(),
                nowMs = now,
            ),
        )
    }

    @Test
    fun `endpoints json round trips cleanly`() {
        val original = listOf(
            ServerEndpoint(
                id = "lan-1",
                label = "家里 \"Wi-Fi\"",
                baseUrl = "http://192.168.1.110:8000",
                kind = ServerNetworkKind.Lan,
                enabled = true,
                daemonId = "dm_abc123",
                daemonName = "Home Linux",
                deviceToken = "tok_secret_1",
            ),
            ServerEndpoint(
                id = "pub-1",
                label = "公网域名",
                baseUrl = "https://astmora.example.com",
                kind = ServerNetworkKind.Public,
                enabled = false,
            ),
        )
        val json = serializeEndpointsJson(original)
        val decoded = parseEndpointsJson(json)
        assertEquals(original, decoded)
    }

    @Test
    fun `groupEndpointsByHostSpace groups routes and isolates failover within active space`() {
        val aLan = ServerEndpoint(
            id = "a-1",
            label = "Linux (局域网)",
            baseUrl = "http://192.168.1.10:8000",
            kind = ServerNetworkKind.Lan,
            enabled = true,
            daemonId = "dm_linux",
            daemonName = "Linux Host",
            deviceToken = "tok_a",
        )
        val bLan = ServerEndpoint(
            id = "b-1",
            label = "Windows (局域网)",
            baseUrl = "http://192.168.1.20:8000",
            kind = ServerNetworkKind.Lan,
            enabled = true,
            daemonId = "dm_win",
            daemonName = "Windows PC",
            deviceToken = "tok_b",
        )
        val bMesh = ServerEndpoint(
            id = "b-2",
            label = "Windows (Astmora Mesh)",
            baseUrl = "http://10.0.0.9:8000",
            kind = ServerNetworkKind.Lan,
            enabled = true,
            daemonId = "dm_win",
            daemonName = "Windows PC",
            deviceToken = "tok_b",
        )
        val all = listOf(aLan, bLan, bMesh)

        val spaces = groupEndpointsByHostSpace(all, bLan.baseUrl)
        assertEquals(2, spaces.size)
        assertEquals("Linux Host", spaces[0].name)
        assertEquals(false, spaces[0].active)
        assertEquals("Windows PC", spaces[1].name)
        assertEquals(true, spaces[1].active)
        assertEquals(2, spaces[1].endpoints.size)

        // When Windows PC LAN route fails, failover stays strictly inside dm_win routes and never spills to Linux Host
        val now = 200_000L
        assertEquals(
            listOf(bMesh, bLan),
            resolveCandidateEndpoints(
                endpoints = all,
                activeBaseUrl = bLan.baseUrl,
                activeOnLocalTransport = true,
                hasLocalTransport = true,
                recentFailures = mapOf(bLan.baseUrl to now - 3_000L),
                nowMs = now,
            ),
        )
    }

    @Test
    fun `groupEndpointsByHostSpace sanitizes repeated Mesh suffixes from legacy saved endpoints`() {
        val ep = ServerEndpoint(
            id = "mesh-1",
            label = "workstation (Mesh) (Mesh) (Mesh)",
            baseUrl = "http://127.0.0.1:38085",
            kind = ServerNetworkKind.Lan,
            enabled = true,
            daemonId = "mesh:node-ws",
            daemonName = "workstation (Mesh) (Mesh) (Mesh)",
        )
        val spaces = groupEndpointsByHostSpace(listOf(ep), ep.baseUrl)
        assertEquals(1, spaces.size)
        assertEquals("workstation", spaces[0].name)
    }

    @Test
    fun `websocketUrlWithToken and httpBaseFromWebSocketUrl round trip with query token`() {
        val base = "http://192.168.1.110:8000"
        val authedWs = websocketUrlWithToken(base, "dev_tok_123")
        assertEquals("ws://192.168.1.110:8000/ws?token=dev_tok_123", authedWs)
        assertEquals(base, httpBaseFromWebSocketUrl(authedWs))

        val plainWs = websocketUrlWithToken(base, "")
        assertEquals("ws://192.168.1.110:8000/ws", plainWs)
    }

    @Test
    fun `parseAstmoraPairingUri parses valid URI and rejects malformed URIs`() {
        val rawUrls = """["http://192.168.1.110:8000/","http://10.0.0.4:8000"]"""
        val b64Urls = java.util.Base64.getUrlEncoder().withoutPadding()
            .encodeToString(rawUrls.toByteArray(Charsets.UTF_8))
        val uri = "astmora://pair?v=1&id=dm_xyz789&name=Home%20Linux&code=PAIR4321&urls=$b64Urls"

        val parsed = parseAstmoraPairingUri(uri)!!
        assertEquals("dm_xyz789", parsed.daemonId)
        assertEquals("Home Linux", parsed.name)
        assertEquals("PAIR4321", parsed.code)
        assertEquals(
            listOf("http://192.168.1.110:8000", "http://10.0.0.4:8000"),
            parsed.urls,
        )

        assertNull(parseAstmoraPairingUri("https://example.com"))
        assertNull(parseAstmoraPairingUri("astmora://pair?id=dm_only"))
        assertNull(parseAstmoraPairingUri("astmora://pair?v=1&id=dm_1&code=ABC&urls=not_base64!!"))
    }

    @Test
    fun `isLoopbackServerUrl identifies loopback hosts and keeps loopback reachable on cellular`() {
        assertTrue(isLoopbackServerUrl("http://127.0.0.1:8000"))
        assertTrue(isLoopbackServerUrl("http://localhost:8000"))
        assertTrue(isLoopbackServerUrl("http://[::1]:8000"))
        assertFalse(isLoopbackServerUrl("http://192.168.1.110:8000"))
        assertFalse(isLoopbackServerUrl("https://astmora.example.com"))

        val localRoot = ServerEndpoint(
            id = "local-root",
            label = "本机内核 (127.0.0.1:8000)",
            baseUrl = "http://127.0.0.1:8000",
            kind = ServerNetworkKind.Lan,
            enabled = true,
        )
        val publicBackup = ServerEndpoint(
            id = "pub-1",
            label = "公网备用",
            baseUrl = "https://astmora.example.com",
            kind = ServerNetworkKind.Public,
            enabled = true,
        )
        val lanRemote = ServerEndpoint(
            id = "lan-remote",
            label = "家里局域网",
            baseUrl = "http://192.168.1.110:8000",
            kind = ServerNetworkKind.Lan,
            enabled = true,
        )
        val now = 300_000L

        assertEquals(
            listOf(localRoot, publicBackup),
            resolveCandidateEndpoints(
                endpoints = listOf(localRoot, publicBackup),
                activeBaseUrl = localRoot.baseUrl,
                activeOnLocalTransport = false,
                hasLocalTransport = false,
                recentFailures = emptyMap(),
                nowMs = now,
            ),
        )

        assertEquals(
            listOf(localRoot, publicBackup, lanRemote),
            resolveCandidateEndpoints(
                endpoints = listOf(lanRemote, localRoot, publicBackup),
                activeBaseUrl = localRoot.baseUrl,
                activeOnLocalTransport = false,
                hasLocalTransport = false,
                recentFailures = emptyMap(),
                nowMs = now,
            ),
        )

        val isolatedLocalRoot = localRoot.copy(
            daemonId = LOCAL_ROOT_DAEMON_ID,
            daemonName = LOCAL_ROOT_DAEMON_NAME,
        )
        assertEquals(
            listOf(isolatedLocalRoot),
            resolveCandidateEndpoints(
                endpoints = listOf(lanRemote, isolatedLocalRoot, publicBackup),
                activeBaseUrl = isolatedLocalRoot.baseUrl,
                activeOnLocalTransport = false,
                hasLocalTransport = false,
                recentFailures = emptyMap(),
                nowMs = now,
            ),
        )
    }
}
