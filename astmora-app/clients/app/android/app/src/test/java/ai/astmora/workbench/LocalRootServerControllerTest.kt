package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class LocalRootServerControllerTest {
    @Test
    fun `localRootBaseUrl validates port and formats loopback URL`() {
        assertEquals("http://127.0.0.1:8000", localRootBaseUrl())
        assertEquals("http://127.0.0.1:9100", localRootBaseUrl(9100))
        assertEquals("http://127.0.0.1:8000", localRootBaseUrl(0))
        assertEquals("http://127.0.0.1:8000", localRootBaseUrl(70000))
    }

    @Test
    fun `parseLocalRootStatusJson parses running status even with extra output lines`() {
        val raw = """
            some preamble warning from shell
            {"installed":true,"rootfs_ready":true,"binary_ready":true,"mounted":true,"sdcard_mounted":true,"running":true,"pid":4321,"port":8000,"bind":"127.0.0.1:8000","health_ok":true,"auto_start":true,"version":"v1.0.0"}
            trailing info
        """.trimIndent()

        val parsed = parseLocalRootStatusJson(raw, rootAvailable = true)
        assertTrue(parsed.rootAvailable)
        assertTrue(parsed.moduleInstalled)
        assertTrue(parsed.rootfsReady)
        assertTrue(parsed.binaryReady)
        assertTrue(parsed.mounted)
        assertTrue(parsed.sdcardMounted)
        assertTrue(parsed.running)
        assertEquals(4321, parsed.pid)
        assertEquals(8000, parsed.port)
        assertEquals("127.0.0.1:8000", parsed.bind)
        assertTrue(parsed.healthOk)
        assertTrue(parsed.autoStart)
        assertEquals("v1.0.0", parsed.version)
        assertEquals("", parsed.error)
    }

    @Test
    fun `parseLocalRootStatusJson handles stopped, missing module, and non-root fallback`() {
        val stopped = parseLocalRootStatusJson(
            """{"installed":true,"rootfs_ready":true,"binary_ready":false,"mounted":false,"sdcard_mounted":false,"running":false,"pid":null,"port":8080,"bind":"127.0.0.1:8080","health_ok":false,"auto_start":false,"version":"v1.0.0"}""",
            rootAvailable = true,
        )
        assertTrue(stopped.moduleInstalled)
        assertTrue(stopped.rootfsReady)
        assertFalse(stopped.binaryReady)
        assertFalse(stopped.running)
        assertNull(stopped.pid)
        assertEquals(8080, stopped.port)
        assertFalse(stopped.autoStart)

        val noModule = parseLocalRootStatusJson("__ASTMORA_NO_MODULE__", rootAvailable = true)
        assertTrue(noModule.rootAvailable)
        assertFalse(noModule.moduleInstalled)

        val denied = parseLocalRootStatusJson("Permission denied", rootAvailable = false)
        assertFalse(denied.rootAvailable)
        assertFalse(denied.moduleInstalled)
        assertEquals("Permission denied", denied.error)

        val malformed = parseLocalRootStatusJson("not valid json", rootAvailable = true)
        assertTrue(malformed.rootAvailable)
        assertFalse(malformed.moduleInstalled)
        assertEquals("not valid json", malformed.error)
    }

    @Test
    fun `friendlyRootError maps unrooted su errors to friendly Chinese hint`() {
        val expected = "设备未开启 Root 或未在 KernelSU 中授权 Astmora"
        assertEquals(expected, friendlyRootError("Cannot run program \"su\": error=13, Permission denied"))
        assertEquals(expected, friendlyRootError("Cannot run program \"su\": error=2, No such file or directory"))
        assertEquals(expected, friendlyRootError("   "))
        assertEquals("模块脚本校验失败：端口 8000 被占用", friendlyRootError("模块脚本校验失败：端口 8000 被占用"))
    }
}
