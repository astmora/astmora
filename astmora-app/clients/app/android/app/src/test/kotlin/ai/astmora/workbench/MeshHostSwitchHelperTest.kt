package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class MeshHostSwitchHelperTest {

    private fun meshSpace(nodeId: String = "a52e12ff", url: String = "http://127.0.0.1:38085") =
        ServerHostSpace(
            key = "mesh:$nodeId",
            daemonId = "mesh:$nodeId",
            name = "workstation (Mesh)",
            endpoints = listOf(
                ServerEndpoint(
                    id = "ep-1",
                    label = "workstation (Mesh)",
                    baseUrl = url,
                    kind = ServerNetworkKind.Public,
                    daemonId = "mesh:$nodeId",
                    daemonName = "workstation (Mesh)",
                ),
            ),
            active = false,
        )

    private fun lanSpace(url: String = "http://192.168.31.110:8000") =
        ServerHostSpace(
            key = "daemon-lan",
            daemonId = "daemon-lan",
            name = "局域网",
            endpoints = listOf(
                ServerEndpoint(
                    id = "ep-lan",
                    label = "局域网",
                    baseUrl = url,
                    kind = ServerNetworkKind.Lan,
                    daemonId = "daemon-lan",
                    daemonName = "局域网",
                ),
            ),
            active = false,
        )

    @Test
    fun extractMeshNodeIdFromSpace_detectsMeshSpacesOnly() {
        assertEquals("a52e12ff", extractMeshNodeIdFromSpace(meshSpace("a52e12ff")))
        assertNull(extractMeshNodeIdFromSpace(lanSpace()))
    }

    @Test
    fun isLoopbackEndpointUrl_detectsLocalhostVariants() {
        assertTrue(isLoopbackEndpointUrl("http://127.0.0.1:38085"))
        assertTrue(isLoopbackEndpointUrl("127.0.0.1:44977"))
        assertTrue(isLoopbackEndpointUrl("http://localhost:8000"))
        assertFalse(isLoopbackEndpointUrl("http://192.168.31.110:8000"))
    }

    @Test
    fun formatSpaceSubtitleAddr_hidesEphemeralLoopbackPortForMeshSpaces() {
        assertEquals("跨网隧道", formatSpaceSubtitleAddr(meshSpace(), "127.0.0.1:38085"))
        assertEquals("192.168.31.110:8000", formatSpaceSubtitleAddr(lanSpace(), "192.168.31.110:8000"))
    }

    @Test
    fun sanitizeHostDisplayName_stripsRepeatedMeshSuffixes() {
        assertEquals("workstation", sanitizeHostDisplayName("workstation (Mesh) (Mesh) (Mesh)"))
        assertEquals("DESKTOP-SK8HL3A", sanitizeHostDisplayName("DESKTOP-SK8HL3A (Mesh) (Mesh)"))
        assertEquals("home-server", sanitizeHostDisplayName("home-server（Mesh）"))
        assertEquals("本机内核 (Root)", sanitizeHostDisplayName("本机内核 (Root)"))
    }

    @Test
    fun buildQuickSwitchHostOptions_filtersOfflineDeduplicatesDevicesAndSkipsPhones() {
        val homeMeshActive = ServerHostSpace(
            key = "mesh:node-home",
            daemonId = "mesh:node-home",
            name = "home-server (Mesh)",
            endpoints = listOf(
                ServerEndpoint(
                    id = "ep-home-mesh",
                    label = "home-server (Mesh)",
                    baseUrl = "http://127.0.0.1:38081",
                    kind = ServerNetworkKind.Lan,
                    daemonId = "mesh:node-home",
                    daemonName = "home-server (Mesh)",
                ),
            ),
            active = true,
        )
        val desktopMeshDup = ServerHostSpace(
            key = "mesh:node-win",
            daemonId = "mesh:node-win",
            name = "DESKTOP-SK8HL3A (Mesh) (Mesh)",
            endpoints = listOf(
                ServerEndpoint(
                    id = "ep-win-mesh",
                    label = "DESKTOP-SK8HL3A (Mesh) (Mesh)",
                    baseUrl = "http://127.0.0.1:38082",
                    kind = ServerNetworkKind.Lan,
                    daemonId = "mesh:node-win",
                    daemonName = "DESKTOP-SK8HL3A (Mesh) (Mesh)",
                ),
            ),
            active = false,
        )
        val workstationOffline = ServerHostSpace(
            key = "mesh:node-ws",
            daemonId = "mesh:node-ws",
            name = "workstation (Mesh) (Mesh) (Mesh)",
            endpoints = listOf(
                ServerEndpoint(
                    id = "ep-ws-mesh",
                    label = "workstation (Mesh) (Mesh) (Mesh)",
                    baseUrl = "http://127.0.0.1:38083",
                    kind = ServerNetworkKind.Lan,
                    daemonId = "mesh:node-ws",
                    daemonName = "workstation (Mesh) (Mesh) (Mesh)",
                ),
            ),
            active = false,
        )
        val localRootStopped = ServerHostSpace(
            key = LOCAL_ROOT_DAEMON_ID,
            daemonId = LOCAL_ROOT_DAEMON_ID,
            name = LOCAL_ROOT_DAEMON_NAME,
            endpoints = listOf(
                ServerEndpoint(
                    id = "local-root",
                    label = "本机内核 (127.0.0.1:8000)",
                    baseUrl = "http://127.0.0.1:8000",
                    kind = ServerNetworkKind.Lan,
                    daemonId = LOCAL_ROOT_DAEMON_ID,
                    daemonName = LOCAL_ROOT_DAEMON_NAME,
                ),
            ),
            active = false,
        )
        val genericLanDupOfHome = ServerHostSpace(
            key = MANUAL_SPACE_KEY,
            daemonId = "",
            name = "局域网",
            endpoints = listOf(
                ServerEndpoint(
                    id = "ep-lan-manual",
                    label = "局域网",
                    baseUrl = "http://192.168.1.10:8000",
                    kind = ServerNetworkKind.Lan,
                ),
            ),
            active = false,
        )
        val astmoraDevOffline = ServerHostSpace(
            key = "dm_dev",
            daemonId = "dm_dev",
            name = "astmora-dev",
            endpoints = listOf(
                ServerEndpoint(
                    id = "ep-dev",
                    label = "astmora-dev",
                    baseUrl = "http://192.168.1.20:8000",
                    kind = ServerNetworkKind.Lan,
                    daemonId = "dm_dev",
                    daemonName = "astmora-dev",
                ),
            ),
            active = false,
        )
        val homeDiscoveredLan = DiscoveredHost(
            daemonId = "dm_home",
            name = "home-server",
            source = HostDiscoverySource.Lan,
            baseUrl = "http://192.168.1.10:8000",
            meshNodeId = "node-home",
            os = "linux",
            latencyMs = 4L,
        )
        val meshPeers = listOf(
            MeshNodeItem(nodeId = "node-self", name = "MyPhone", os = "android", online = true, relation = "self"),
            MeshNodeItem(nodeId = "node-other-phone", name = "PKU110-VPN", os = "android", online = true, relation = "self"),
            MeshNodeItem(nodeId = "node-home", name = "home-server", os = "linux", online = true, relation = "self"),
            MeshNodeItem(nodeId = "node-win", name = "DESKTOP-SK8HL3A", os = "windows", online = true, relation = "self"),
            MeshNodeItem(nodeId = "node-ws", name = "workstation", os = "linux", online = false, relation = "self"),
            MeshNodeItem(nodeId = "node-workm", name = "WORK-M", os = "windows", online = true, relation = "self"),
        )

        val options = buildQuickSwitchHostOptions(
            spaces = listOf(
                homeMeshActive,
                desktopMeshDup,
                workstationOffline,
                localRootStopped,
                genericLanDupOfHome,
                astmoraDevOffline,
            ),
            probes = mapOf(
                homeMeshActive.key to ServerEndpointProbe(true, 10L),
                desktopMeshDup.key to ServerEndpointProbe(false),
                workstationOffline.key to ServerEndpointProbe(false),
                localRootStopped.key to ServerEndpointProbe(false),
                genericLanDupOfHome.key to ServerEndpointProbe(true, 4L),
                astmoraDevOffline.key to ServerEndpointProbe(false),
            ),
            discovered = listOf(homeDiscoveredLan),
            meshPeers = meshPeers,
            meshSelfNodeId = "node-self",
            localMeshReady = true,
            localMeshBase = "http://127.0.0.1:8000",
        )

        assertEquals(listOf("home-server", "DESKTOP-SK8HL3A", "WORK-M"), options.map { it.deviceName })
        assertTrue(options[0].active)
        assertFalse(options[1].active)
        assertFalse(options[2].active)
        assertTrue(options.all { !it.deviceName.contains("(Mesh)") })
    }
}
