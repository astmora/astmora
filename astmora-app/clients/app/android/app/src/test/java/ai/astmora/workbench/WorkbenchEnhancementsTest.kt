package ai.astmora.workbench

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.max
import kotlin.math.min

class WorkbenchEnhancementsTest {
    private fun wcagContrast(a: Color, b: Color): Float {
        val la = a.luminance()
        val lb = b.luminance()
        return (max(la, lb) + 0.05f) / (min(la, lb) + 0.05f)
    }

    @Test
    fun parsePluginsCatalogAndMarketHandlesValidEmptyAndMalformedJson() {
        val catalogJson = """
            {
              "summary": {"total": 3, "enabled": 2, "online": 2, "attention_total": 1},
              "plugins": [
                {
                  "manifest": {
                    "id": "demo-search",
                    "name": "Demo Search",
                    "version": "1.2.0",
                    "category": "search",
                    "description": "Search plugin",
                    "origin": "market",
                    "removable": true,
                    "capabilities": ["web_search"],
                    "tools": ["search_web"]
                  },
                  "status": {
                    "enabled": true,
                    "configured": true,
                    "connected": true,
                    "tone": "online",
                    "summary": "Connected",
                    "subtitle": "Ready to query",
                    "error": ""
                  }
                }
              ]
            }
        """.trimIndent()
        val catalog = parsePluginsCatalogJson(catalogJson)
        assertEquals(3, catalog.summary.total)
        assertEquals(2, catalog.summary.enabled)
        assertEquals(1, catalog.summary.attentionTotal)
        assertEquals(1, catalog.plugins.size)
        val firstPlugin = catalog.plugins.first()
        assertEquals("demo-search", firstPlugin.id)
        assertEquals("market", firstPlugin.origin)
        assertTrue(firstPlugin.removable)
        assertTrue(firstPlugin.connected)
        assertEquals(listOf("web_search"), firstPlugin.capabilities)
        assertEquals(listOf("search_web"), firstPlugin.tools)

        val marketJson = """
            {
              "sources": [{"id": "official", "name": "Official", "builtin": true, "last_synced_at": "2026-11-29T06:00:00Z"}],
              "plugins": [{"id": "p1", "source_id": "official", "source_name": "Official", "name": "Plugin One", "version": "0.9.1", "category": "dev", "tags": ["git"], "installed": true, "installed_version": "0.9.1"}],
              "sops": [{"id": "sop1", "source_id": "official", "name": "Release SOP", "main_plugins": ["p1"], "fork_plugins": [], "missing_plugins": [], "installed": false}],
              "blueprints": [{"id": "bp1", "source_id": "official", "name": "Reviewer", "requires_sops": ["sop1"], "requires_plugins": ["p1"], "installed": false}]
            }
        """.trimIndent()
        val market = parsePluginMarketJson(marketJson)
        assertEquals(1, market.sources.size)
        assertEquals("official", market.sources.first().id)
        assertEquals(1, market.plugins.size)
        assertTrue(market.plugins.first().installed)
        assertEquals(1, market.sops.size)
        assertEquals(listOf("p1"), market.sops.first().mainPlugins)
        assertEquals(1, market.blueprints.size)
        assertEquals(listOf("sop1"), market.blueprints.first().requiresSops)

        assertEquals(PluginsCatalogData(), parsePluginsCatalogJson("{}"))
        assertEquals(PluginsCatalogData(), parsePluginsCatalogJson("not-json"))
        assertEquals(PluginMarketData(), parsePluginMarketJson(""))
        assertEquals(PluginMarketData(), parsePluginMarketJson("{broken"))
    }

    @Test
    fun slashCommandsMatchPrefixesAliasesArgumentsAndEscapes() {
        assertEquals(ANDROID_SLASH_COMMANDS.size, matchAndroidSlashCommands("/").size)
        val modMatches = matchAndroidSlashCommands("/mod")
        assertTrue(modMatches.any { it.id == "model" })
        assertTrue(modMatches.any { it.id == "mode" })
        assertTrue(matchAndroidSlashCommands("//mode").isEmpty())
        assertTrue(matchAndroidSlashCommands("/new custom").isEmpty())

        assertNotNull(findAndroidSlashCommand("/acp"))
        assertEquals("model", findAndroidSlashCommand("/engine")?.id)

        val cmd = parseAndroidSlashCommand(" /new   修复登录问题 ")
        assertTrue(cmd is ParsedAndroidSlashCommand.Command)
        cmd as ParsedAndroidSlashCommand.Command
        assertEquals("new", cmd.spec.id)
        assertEquals("修复登录问题", cmd.arg)

        val escaped = parseAndroidSlashCommand("//model keep literal")
        assertTrue(escaped is ParsedAndroidSlashCommand.Escaped)
        assertEquals("/model keep literal", (escaped as ParsedAndroidSlashCommand.Escaped).text)

        val unknown = parseAndroidSlashCommand("/doesnotexist arg1")
        assertTrue(unknown is ParsedAndroidSlashCommand.Unknown)
        assertEquals("/doesnotexist", (unknown as ParsedAndroidSlashCommand.Unknown).rawCmd)

        assertTrue(parseAndroidSlashCommand("hello world") is ParsedAndroidSlashCommand.None)
    }

    @Test
    fun allThemeModesMaintainWcagBrandContrastAndStatusWarningToken() {
        for (mode in WorkbenchThemeMode.entries) {
            for (systemDark in listOf(false, true)) {
                val colors = workbenchColorsFor(mode, systemDark)
                val contrast = wcagContrast(colors.brand, colors.onBrand)
                assertTrue(
                    "Theme ${mode.name} (systemDark=$systemDark) brand/onBrand contrast=$contrast < 3.0",
                    contrast >= 3.0f,
                )
                assertTrue(
                    "Theme ${mode.name} (systemDark=$systemDark) statusWarning must be opaque",
                    colors.statusWarning.alpha == 1.0f,
                )
            }
        }
    }

    @Test
    fun highlightCodeSyntaxTreatsCssHexColorsAsNumbersAndKeepsHashCommentsAsComments() {
        val sample = "color: #FF5733;\n# py comment"
        val highlighted = highlightCodeSyntax(sample, language = "css", dark = true)
        assertEquals(sample, highlighted.text)

        val hexStart = sample.indexOf("#FF5733")
        val hexEnd = hexStart + "#FF5733".length
        val commentStart = sample.indexOf("# py comment")
        val commentEnd = commentStart + "# py comment".length

        val hexSpan = highlighted.spanStyles.firstOrNull { it.start == hexStart && it.end == hexEnd }
        assertNotNull("Expected #FF5733 span", hexSpan)
        assertEquals(Color(0xFF79C0FF), hexSpan!!.item.color)
        assertFalse(hexSpan.item.color == Color(0xFF8B949E))

        val commentSpan = highlighted.spanStyles.firstOrNull { it.start == commentStart && it.end == commentEnd }
        assertNotNull("Expected # py comment span", commentSpan)
        assertEquals(Color(0xFF8B949E), commentSpan!!.item.color)
    }
}
