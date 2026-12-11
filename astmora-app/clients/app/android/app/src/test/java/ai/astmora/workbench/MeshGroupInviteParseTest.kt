package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class MeshGroupInviteParseTest {
    @Test
    fun `parses astmora mesh-group deep link with hub and normalizes code`() {
        val parsed = parseAstmoraMeshGroupInput(
            "astmora://mesh-group?code=mg-bhkk-jhjp-5aad&hub=http%3A%2F%2F144.225.124.184%3A16990%2F",
        )
        assertNotNull(parsed)
        assertEquals("MG-BHKK-JHJP-5AAD", parsed!!.code)
        assertEquals("http://144.225.124.184:16990", parsed.hubUrl)
    }

    @Test
    fun `parses bare MG invite code ignoring surrounding whitespace`() {
        val parsed = parseAstmoraMeshGroupInput("  mg-1234-abcd-5678  ")
        assertNotNull(parsed)
        assertEquals("MG-1234-ABCD-5678", parsed!!.code)
        assertEquals("", parsed.hubUrl)
    }

    @Test
    fun `rejects unrelated or standalone remote control codes`() {
        assertNull(parseAstmoraMeshGroupInput(""))
        assertNull(parseAstmoraMeshGroupInput("RC1-AAA-BBB-CCC"))
        assertNull(parseAstmoraMeshGroupInput("astmora://mesh-pair?code=12345678"))
        assertNull(parseAstmoraMeshGroupInput("astmora://mesh-group?hub=http://example.com"))
    }
}
