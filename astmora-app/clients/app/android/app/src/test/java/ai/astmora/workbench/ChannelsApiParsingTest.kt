package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ChannelsApiParsingTest {
    @Test
    fun parseChannelsListExtractsMaskedSecretsStatusAndWebhookPath() {
        val raw = """
            {
              "ok": true,
              "channels": [
                {
                  "id": "ch-wx-1",
                  "kind": "wechat_ilink",
                  "kind_label": "个人微信 (OpeniLink)",
                  "name": "我的微信",
                  "enabled": true,
                  "default_agent_id": "coder",
                  "require_binding": false,
                  "allowed_peers": ["oUser1"],
                  "session_mode": "per_peer",
                  "config": {
                    "has_bot_token": true,
                    "ilink_bot_id": "bot@im.bot"
                  },
                  "status": {
                    "state": "connected",
                    "connected_account": "bot@im.bot",
                    "inbound_count": 3,
                    "outbound_count": 2
                  }
                },
                {
                  "id": "ch-fs-1",
                  "kind": "feishu",
                  "kind_label": "飞书 / Lark",
                  "name": "飞书助手",
                  "enabled": true,
                  "default_agent_id": "intelligence-hub",
                  "require_binding": true,
                  "allowed_peers": [],
                  "session_mode": "main",
                  "webhook_path": "/api/channels/feishu/ch-fs-1/webhook",
                  "config": {
                    "app_id": "cli_123",
                    "has_app_secret": true,
                    "has_encrypt_key": false
                  },
                  "status": {
                    "state": "connected",
                    "inbound_count": 0,
                    "outbound_count": 0
                  }
                }
              ]
            }
        """.trimIndent()

        val list = parseChannelsListJson(raw)
        assertEquals(2, list.size)

        val wx = list[0]
        assertEquals("ch-wx-1", wx.id)
        assertEquals("wechat_ilink", wx.kind)
        assertEquals("我的微信", wx.name)
        assertTrue(wx.enabled)
        assertEquals("coder", wx.defaultAgentId)
        assertEquals(listOf("oUser1"), wx.allowedPeers)
        assertTrue(wx.hasSecret("bot_token"))
        assertEquals("bot@im.bot", wx.configStrings["ilink_bot_id"])
        assertEquals("connected", wx.state)
        assertEquals(3L, wx.inboundCount)
        assertEquals(2L, wx.outboundCount)

        val fs = list[1]
        assertEquals("/api/channels/feishu/ch-fs-1/webhook", fs.webhookPath)
        assertEquals("cli_123", fs.configStrings["app_id"])
        assertTrue(fs.hasSecret("app_secret"))
        assertFalse(fs.hasSecret("encrypt_key"))
        assertEquals("main", fs.sessionMode)
    }

    @Test
    fun parseChannelBindingsAndLegacyOpeniLinkBindings() {
        val raw = """
            {
              "ok": true,
              "bindings": [
                {
                  "id": "cb-1",
                  "channel_id": "ch-wx-1",
                  "external_user_id": "o123",
                  "agent_id": "coder",
                  "user_alias": "Max"
                }
              ],
              "legacy_openilink_bindings": [
                {
                  "open_id": "oOld1",
                  "agent_id": "intelligence-hub",
                  "user_alias": "OldMax"
                }
              ]
            }
        """.trimIndent()

        val bundle = parseChannelBindingsJson(raw)
        assertEquals(1, bundle.bindings.size)
        assertEquals("cb-1", bundle.bindings[0].id)
        assertEquals("Max", bundle.bindings[0].userAlias)
        assertEquals(1, bundle.legacyOpeniLinkBindings.size)
        assertEquals("oOld1", bundle.legacyOpeniLinkBindings[0].openId)
    }

    @Test
    fun parseWechatQrAndWeComAiBotStatus() {
        val qrRaw = """
            {
              "ok": true,
              "qr": {
                "status": "wait",
                "qrcode_token": "tok-1",
                "qr_content": "https://weixin.qq.com/x/tok-1",
                "message": "请使用手机微信扫码"
              }
            }
        """.trimIndent()
        val qr = parseWechatQrJson(qrRaw)
        assertNotNull(qr)
        assertEquals("wait", qr!!.status)
        assertEquals("https://weixin.qq.com/x/tok-1", qr.qrContent)

        val botRaw = """
            {
              "enabled": true,
              "configured": true,
              "credential_saved": true,
              "connected": true,
              "authenticated": true,
              "state": "connected",
              "bot_id": "aibot_1",
              "ws_url": "wss://openws.work.weixin.qq.com",
              "default_agent_id": "intelligence-hub",
              "messages_received": 5,
              "messages_replied": 5
            }
        """.trimIndent()
        val bot = parseWeComAiBotStatusJson(botRaw)
        assertNotNull(bot)
        assertTrue(bot!!.authenticated)
        assertEquals("aibot_1", bot.botId)
        assertEquals(5L, bot.messagesReplied)
    }
}
