package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class WorkbenchBrowserViewportTest {
    @Test
    fun parseBrowserStateJson_parsesMaxDprAndDefaultsTo2ForLegacyServers() {
        val withMaxDpr = parseBrowserStateJson(
            """
            {
              "ok": true,
              "tabs": [],
              "backend": {
                "mode": "managed",
                "cdp_url": "http://127.0.0.1:38591",
                "connected": true,
                "max_dpr": 4.0
              }
            }
            """.trimIndent(),
        )
        assertNotNull(withMaxDpr)
        assertEquals(4.0, withMaxDpr!!.backend.maxDpr, 0.001)

        val legacy = parseBrowserStateJson(
            """
            {
              "ok": true,
              "tabs": [],
              "backend": {
                "mode": "managed",
                "cdp_url": "http://127.0.0.1:38591",
                "connected": true
              }
            }
            """.trimIndent(),
        )
        assertNotNull(legacy)
        assertEquals(2.0, legacy!!.backend.maxDpr, 0.001)
    }

    @Test
    fun computeBrowserViewportRequest_autoMatchesNativeQhdDensityWhenServerAllows() {
        val oppo560 = computeBrowserViewportRequest(
            preset = BrowserViewportPreset.Auto,
            stageWidthPx = 1440,
            stageHeightPx = 2559,
            density = 3.5f,
            serverMaxDpr = 4.0,
        )
        assertNotNull(oppo560)
        assertEquals(411, oppo560!!.width)
        assertEquals(731, oppo560.height)
        assertEquals(3.5, oppo560.dpr, 0.001)
        assertTrue(oppo560.mobile)

        val oppo640 = computeBrowserViewportRequest(
            preset = BrowserViewportPreset.Auto,
            stageWidthPx = 1440,
            stageHeightPx = 2559,
            density = 4.0f,
            serverMaxDpr = 4.0,
        )
        assertNotNull(oppo640)
        assertEquals(360, oppo640!!.width)
        assertEquals(640, oppo640.height)
        assertEquals(4.0, oppo640.dpr, 0.001)
        assertTrue(oppo640.mobile)
    }

    @Test
    fun computeBrowserViewportRequest_respectsLegacyServerMaxDpr() {
        val legacy = computeBrowserViewportRequest(
            preset = BrowserViewportPreset.Auto,
            stageWidthPx = 1440,
            stageHeightPx = 2559,
            density = 3.5f,
            serverMaxDpr = 2.0,
        )
        assertNotNull(legacy)
        assertEquals(411, legacy!!.width)
        assertEquals(731, legacy.height)
        assertEquals(2.0, legacy.dpr, 0.001)
    }

    @Test
    fun computeBrowserViewportRequest_fixedPresetsUseHiDpiAndStageBounds() {
        val mobile = computeBrowserViewportRequest(
            preset = BrowserViewportPreset.Mobile,
            stageWidthPx = 1440,
            stageHeightPx = 2559,
            density = 3.5f,
            serverMaxDpr = 4.0,
        )
        assertNotNull(mobile)
        assertEquals(390, mobile!!.width)
        assertEquals(844, mobile.height)
        assertEquals(3.03, mobile.dpr, 0.001)
        assertTrue(mobile.mobile)

        val tablet = computeBrowserViewportRequest(
            preset = BrowserViewportPreset.Tablet,
            stageWidthPx = 1440,
            stageHeightPx = 2559,
            density = 3.5f,
            serverMaxDpr = 4.0,
        )
        assertNotNull(tablet)
        assertEquals(768, tablet!!.width)
        assertEquals(1024, tablet.height)
        assertEquals(2.0, tablet.dpr, 0.001)
        assertFalse(tablet.mobile)

        val desktop = computeBrowserViewportRequest(
            preset = BrowserViewportPreset.Desktop,
            stageWidthPx = 1440,
            stageHeightPx = 2559,
            density = 3.5f,
            serverMaxDpr = 4.0,
        )
        assertNotNull(desktop)
        assertEquals(1280, desktop!!.width)
        assertEquals(800, desktop.height)
        assertEquals(2.0, desktop.dpr, 0.001)
        assertFalse(desktop.mobile)
    }

    @Test
    fun computeBrowserViewportRequest_clampsOversizedStageToMaxEdgeAndSkipsTinyStage() {
        val tiny = computeBrowserViewportRequest(
            preset = BrowserViewportPreset.Auto,
            stageWidthPx = 100,
            stageHeightPx = 100,
            density = 3.5f,
            serverMaxDpr = 4.0,
        )
        assertNull(tiny)

        val oversized = computeBrowserViewportRequest(
            preset = BrowserViewportPreset.Auto,
            stageWidthPx = 4800,
            stageHeightPx = 3000,
            density = 3.5f,
            serverMaxDpr = 4.0,
        )
        assertNotNull(oversized)
        assertEquals(1280, oversized!!.width)
        assertEquals(857, oversized.height)
        assertEquals(3.0, oversized.dpr, 0.001)
    }

    @Test
    fun computeBrowserScrollStep_tracksFingerOneToOneInCssPixels() {
        val (dx, dy) = computeBrowserScrollStep(
            dragDxPx = 0f,
            dragDyPx = -350f,
            viewportHeight = 731,
            drawHeightPx = 2558.5f,
        )
        assertEquals(0.0, dx, 0.001)
        assertEquals(100.0, dy, 0.001)
    }

    @Test
    fun decayBrowserFlingVelocity_decaysMonotonicallyAndPreservesDirection() {
        val (vx1, vy1) = decayBrowserFlingVelocity(vxPxPerSec = -200f, vyPxPerSec = 1000f, dtSec = 0.016f)
        assertTrue(vx1 < 0f && vx1 > -200f)
        assertTrue(vy1 > 0f && vy1 < 1000f)

        val (vx2, vy2) = decayBrowserFlingVelocity(vxPxPerSec = vx1, vyPxPerSec = vy1, dtSec = 0.016f)
        assertTrue(vx2 > vx1 && vy2 < vy1)
    }
}
