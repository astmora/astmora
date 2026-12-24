package ai.astmora.workbench

import android.graphics.Bitmap
import android.graphics.Canvas
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import ai.astmora.workbench.launcher.AstmoraLauncherController
import ai.astmora.workbench.launcher.LauncherAppRepository
import ai.astmora.workbench.launcher.LauncherHomeState
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class AstmoraHubLauncherInstrumentationTest {
    @Test
    fun launcherAliasToggleStartsEnabledPreviewsAndRollsBackCleanly() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val originalDefault = AstmoraLauncherController.currentDefaultHomePackage(context)
        assertFalse(
            "Default HOME should not be hijacked before user opt-in",
            originalDefault == context.packageName,
        )
        assertTrue(
            "AstmoraHomeActivity should start registered for RoleManager ROLE_HOME",
            AstmoraLauncherController.isHomeAliasEnabled(context),
        )
        assertEquals(LauncherHomeState.EnabledNotDefault, AstmoraLauncherController.getHomeState(context))

        try {
            assertTrue(AstmoraLauncherController.setHomeAliasEnabled(context, false))
            assertFalse(AstmoraLauncherController.isHomeAliasEnabled(context))
            assertEquals(LauncherHomeState.Disabled, AstmoraLauncherController.getHomeState(context))

            assertTrue(AstmoraLauncherController.setHomeAliasEnabled(context, true))
            assertTrue(AstmoraLauncherController.isHomeAliasEnabled(context))
            assertEquals(LauncherHomeState.EnabledNotDefault, AstmoraLauncherController.getHomeState(context))

            val diag = AstmoraLauncherController.diagnoseHomeRegistration(context)
            assertTrue("System PackageManager should discover AstmoraHomeActivity as HOME candidate", diag.registeredInSystemQuery)

            val apps = runBlocking { LauncherAppRepository.loadInstalledApps(context) }
            assertTrue("Should discover installed launcher apps", apps.isNotEmpty())
            val dock = LauncherAppRepository.resolveDockApps(apps, emptyList(), context.packageName, 5)
            assertTrue("Dock should contain up to 5 apps", dock.isNotEmpty() && dock.size <= 5)

            assertTrue(AstmoraLauncherController.openHomePreview(context))
            Thread.sleep(1500L)
        } finally {
            assertTrue(AstmoraLauncherController.setHomeAliasEnabled(context, true))
            assertTrue(AstmoraLauncherController.isHomeAliasEnabled(context))
        }
        assertEquals(originalDefault, AstmoraLauncherController.currentDefaultHomePackage(context))
    }

    @Test
    fun astmoraCoreCanvasDrawsEveryMoodWithoutErrorAndOverlayPrefsPersist() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val prevCore = OverlayPreferences.isCoreRobotEnabled(context)
        try {
            OverlayPreferences.setCoreRobotEnabled(context, false)
            assertFalse(OverlayPreferences.isCoreRobotEnabled(context))
            OverlayPreferences.setCoreRobotEnabled(context, true)
            assertTrue(OverlayPreferences.isCoreRobotEnabled(context))
            assertEquals("智能中枢", OverlayPreferences.actionLabel(OverlayPreferences.ACTION_HUB))

            val bmp = Bitmap.createBitmap(160, 160, Bitmap.Config.ARGB_8888)
            val canvas = Canvas(bmp)
            for (mood in AstmoraCoreMood.entries) {
                AstmoraCoreCanvasDrawer.draw(
                    canvas = canvas,
                    width = 160f,
                    height = 160f,
                    density = 3f,
                    mood = mood,
                    phase = 1.2f,
                    blink = mood == AstmoraCoreMood.Listening,
                    rms = 0.45f,
                    pressed = mood == AstmoraCoreMood.Drive,
                    unread = mood == AstmoraCoreMood.Standby,
                )
            }
            val centerPixel = bmp.getPixel(80, 80)
            assertTrue("Rendered Astmora Core canvas must contain non-transparent pixels", (centerPixel ushr 24) > 0)
            bmp.recycle()
        } finally {
            OverlayPreferences.setCoreRobotEnabled(context, prevCore)
        }
    }
}
