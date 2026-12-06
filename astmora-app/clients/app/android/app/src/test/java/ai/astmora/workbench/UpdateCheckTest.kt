package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class UpdateCheckTest {
    @Test
    fun parseReleaseCenterUpdateReturnsUpdateWithNotesAndMetadata() {
        val body = """
            {
              "app": "astmora",
              "version_code": 2026113002,
              "version_name": "1.0.20261130.2",
              "size_bytes": 29680000,
              "sha256": "deadbeef1234",
              "download_url": "https://releases.example.com/dl/astmora/stable/2026113002/android-arm64/astmora.apk",
              "notes": "支持脑手分离",
              "force_update": true
            }
        """.trimIndent()

        val parsed = parseReleaseCenterUpdateJson(
            body = body,
            baseUrl = "https://releases.example.com",
            currentCode = 2026113001L,
        )!!

        assertEquals("1.0.20261130.2", parsed.version)
        assertEquals(2026113002L, parsed.versionCode)
        assertEquals(29680000L, parsed.size)
        assertEquals("deadbeef1234", parsed.sha256)
        assertEquals(
            "https://releases.example.com/dl/astmora/stable/2026113002/android-arm64/astmora.apk",
            parsed.url,
        )
        assertEquals("支持脑手分离", parsed.notes)
        assertEquals("releases", parsed.source)
        assertTrue(parsed.forceUpdate)
    }

    @Test
    fun parseReleaseCenterUpdateResolvesRelativeDownloadUrlAndCurrentCode() {
        val body = """
            {
              "version_code": 2026113002,
              "version_name": "1.0.20261130.2",
              "size_bytes": 12345,
              "sha256": "abcd",
              "download_url": "/dl/astmora/stable/2026113002/android-arm64/astmora.apk"
            }
        """.trimIndent()

        val update = parseReleaseCenterUpdateJson(
            body = body,
            baseUrl = "https://releases.example.com/",
            currentCode = 2026113001L,
        )!!
        assertEquals(
            "https://releases.example.com/dl/astmora/stable/2026113002/android-arm64/astmora.apk",
            update.url,
        )
        assertFalse(update.forceUpdate)

        assertNull(
            parseReleaseCenterUpdateJson(
                body = body,
                baseUrl = "https://releases.example.com",
                currentCode = 2026113002L,
            ),
        )
    }

    @Test
    fun parseReleaseCenterUpdateRejectsMissingDownloadUrlAndInvalidJson() {
        val missingUrl = """{"version_code": 2026113002, "version_name": "1.0.20261130.2"}"""
        assertTrue(
            runCatching {
                parseReleaseCenterUpdateJson(missingUrl, "https://releases.example.com", 1L)
            }.isFailure,
        )
        assertTrue(
            runCatching {
                parseReleaseCenterUpdateJson("not-json", "https://releases.example.com", 1L)
            }.isFailure,
        )
    }

    @Test
    fun parseCenterManifestResolvesRelativeApkAndCurrentVersion() {
        val body = """
            {
              "version_code": 2026113002,
              "version_name": "1.0.20261130.2",
              "size": 29675634,
              "sha256": "cafebabe",
              "url": "/install/astmora.apk"
            }
        """.trimIndent()

        val update = parseCenterUpdateManifestJson(
            body = body,
            baseUrl = "http://10.0.0.110:8000/",
            currentCode = 2026113001L,
        )!!
        assertEquals("center", update.source)
        assertEquals("http://10.0.0.110:8000/install/astmora.apk", update.url)
        assertEquals(29675634L, update.size)
        assertEquals("cafebabe", update.sha256)

        assertNull(
            parseCenterUpdateManifestJson(
                body = body,
                baseUrl = "http://10.0.0.110:8000",
                currentCode = 2026113002L,
            ),
        )
    }

    @Test
    fun resolveAppUpdateWithFallbackRespectsPrimaryAndFallsBackOnlyOnFailure() {
        val releasesUpdate = AppUpdate(
            version = "1.0.20261130.2",
            versionCode = 2026113002L,
            size = 100L,
            sha256 = "abc",
            url = "https://releases.example.com/dl/astmora.apk",
            source = "releases",
        )
        val centerUpdate = AppUpdate(
            version = "1.0.20261130.2",
            versionCode = 2026113002L,
            size = 100L,
            sha256 = "def",
            url = "http://10.0.0.110:8000/install/astmora.apk",
            source = "center",
        )

        var fallbackCalled = false
        val primaryHit = resolveAppUpdateWithFallback(
            fetchReleaseCenter = { Result.success(releasesUpdate) },
            fetchCenterHost = {
                fallbackCalled = true
                Result.success(centerUpdate)
            },
        )
        assertFalse(fallbackCalled)
        assertEquals(releasesUpdate, primaryHit.getOrThrow())

        fallbackCalled = false
        val upToDate = resolveAppUpdateWithFallback(
            fetchReleaseCenter = { Result.success(null) },
            fetchCenterHost = {
                fallbackCalled = true
                Result.success(centerUpdate)
            },
        )
        assertFalse(fallbackCalled)
        assertNull(upToDate.getOrThrow())

        val fallbackToUpdate = resolveAppUpdateWithFallback(
            fetchReleaseCenter = { Result.failure(IllegalStateException("offline")) },
            fetchCenterHost = { Result.success(centerUpdate) },
        )
        assertEquals(centerUpdate, fallbackToUpdate.getOrThrow())

        val fallbackToCurrent = resolveAppUpdateWithFallback(
            fetchReleaseCenter = { Result.failure(IllegalStateException("offline")) },
            fetchCenterHost = { Result.success(null) },
        )
        assertNull(fallbackToCurrent.getOrThrow())

        val bothFailed = resolveAppUpdateWithFallback(
            fetchReleaseCenter = { Result.failure(IllegalStateException("primary down")) },
            fetchCenterHost = { Result.failure(IllegalStateException("center down")) },
        )
        assertTrue(bothFailed.isFailure)
        assertEquals("center down", bothFailed.exceptionOrNull()?.message)
    }
}
