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
}
