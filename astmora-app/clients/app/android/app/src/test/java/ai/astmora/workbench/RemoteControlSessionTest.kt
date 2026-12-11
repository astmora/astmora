package ai.astmora.workbench

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RemoteControlSessionTest {

    @Test
    fun specMatchingNormalizesBaseUrlAndMatchesDeviceIdentity() {
        val spec = RemoteSessionSpec(
            deviceId = "local",
            deviceName = "DESKTOP-SK8HL3A",
            isPhoneTarget = false,
            hostPlatform = "windows",
            h264Supported = true,
            overrideBaseUrl = "http://10.123.45.14:8000/",
            linkLabel = "局域网直连",
        )
        val sameWithDifferentCase = spec.copy(overrideBaseUrl = "HTTP://10.123.45.14:8000")
        val differentHost = spec.copy(overrideBaseUrl = "http://192.168.31.104:8000")

        assertTrue(spec.matches(sameWithDifferentCase))
        assertFalse(spec.matches(differentHost))
        assertTrue(spec.matchesDevice(controlDeviceId = null, directBaseUrl = "http://10.123.45.14:8000", name = "Other"))
        assertTrue(spec.matchesDevice(controlDeviceId = null, directBaseUrl = "", name = "desktop-sk8hl3a"))
        assertFalse(spec.matchesDevice(controlDeviceId = "other-id", directBaseUrl = "http://192.168.31.104:8000", name = "workstation"))
    }

    @Test
    fun inAppOverlayVisibilityRespectsBackgroundPipAndClosedStates() {
        val spec = RemoteSessionSpec(
            deviceId = "dev-1",
            deviceName = "workstation",
            isPhoneTarget = false,
            hostPlatform = "linux",
            h264Supported = true,
        )
        val fullscreen = RemoteSessionSnapshot(
            sessionId = 1L,
            spec = spec,
            status = RemoteStreamStatus.Live,
            inBackground = false,
            inSystemPip = false,
        )
        assertFalse(fullscreen.shouldShowInAppOverlay)

        val bgPreview = fullscreen.copy(inBackground = true, miniMode = RemoteMiniMode.PREVIEW)
        assertTrue(bgPreview.shouldShowInAppOverlay)

        val bgPill = fullscreen.copy(inBackground = true, miniMode = RemoteMiniMode.PILL)
        assertTrue(bgPill.shouldShowInAppOverlay)

        val sysPip = fullscreen.copy(inBackground = true, inSystemPip = true)
        assertFalse(sysPip.shouldShowInAppOverlay)

        val closed = bgPreview.copy(status = RemoteStreamStatus.Closed)
        assertFalse(closed.shouldShowInAppOverlay)
    }
}
