"""Offline unit tests for qq-mail. No network and no real credentials."""
from __future__ import annotations

import email
import unittest
from email.message import EmailMessage
from unittest import mock

import mail_client as mc


class FakeRuntime:
    def __init__(self, config=None, secrets=None):
        self.config = dict(config or {})
        self.secrets = dict(secrets or {})

    def get_config(self, key, default=""):
        return self.config.get(key, default)

    def get_secret(self, key):
        return self.secrets.get(key, "")


def configured(**extra):
    cfg = {"email": "me@qq.com", "imap_host": "imap.qq.com", "imap_port": "993"}
    cfg.update(extra)
    return FakeRuntime(cfg, {"auth_code": "SECRET-CODE-123"})


class DecodeTests(unittest.TestCase):
    def test_unconfigured_status_hides_secret(self):
        rt = FakeRuntime({"email": "me@qq.com"}, {})
        status = mc.public_status(mc.load_settings(rt))
        self.assertFalse(status["configured"])
        self.assertNotIn("auth_code", status)
        self.assertNotIn("SECRET", str(status))

    def test_gbk_and_utf8_header(self):
        gbk = "=?gbk?B?suLK1A==?="  # 测试
        self.assertEqual(mc.decode_mime_words(gbk), "测试")
        self.assertEqual(mc.decode_mime_words("纯文本"), "纯文本")

    def test_encoded_word_address(self):
        raw = "=?utf-8?B?5byg5LiJ?= <a@qq.com>"
        parsed = mc.parse_address(raw)
        self.assertEqual(parsed["name"], "张三")
        self.assertEqual(parsed["email"], "a@qq.com")

    def test_plain_and_html_bodies(self):
        plain = EmailMessage()
        plain.set_content("hello plain")
        self.assertIn("hello plain", mc.extract_bodies(plain)["text_body"])
        html = EmailMessage()
        html.add_alternative("<p>你好</p>", subtype="html")
        bodies = mc.extract_bodies(html)
        self.assertIn("你好", bodies["text_body"])

    def test_sanitize_script_and_handlers(self):
        raw = '<div onclick="evil()">x</div><script>alert(1)</script><a href="javascript:steal">y</a>'
        clean = mc.sanitize_html(raw)
        self.assertNotIn("script", clean.lower())
        self.assertNotIn("onclick", clean.lower())
        self.assertNotIn("javascript:", clean.lower())

    def test_modified_utf7_roundtrip(self):
        name = "已发送"
        encoded = mc.encode_modified_utf7(name)
        self.assertTrue(encoded.startswith("&"))
        self.assertEqual(mc.decode_modified_utf7(encoded), name)
        self.assertEqual(mc.decode_modified_utf7("INBOX"), "INBOX")
        self.assertEqual(mc.decode_modified_utf7("&-"), "&")


class FakeImap:
    def __init__(self, settings):
        self.settings = settings
        self.store = []
        self.closed = False

    def uid(self, cmd, *args):
        cmd = cmd.upper()
        if cmd == "SEARCH":
            if args and args[0] == "UNSEEN":
                return "OK", [b"8"]
            return "OK", [b"9 8"]
        if cmd == "FETCH" and "BODY.PEEK[]" in args[-1]:
            if args[0] == "404":
                return "OK", [None]
            raw = (
                b"From: a@qq.com\r\nSubject: Hello\r\nDate: Mon, 1 Jan 2024 00:00:00 +0800\r\n"
                b"To: me@qq.com\r\nMessage-ID: <m@qq.com>\r\n\r\nbody"
            )
            return "OK", [(b"1 FETCH", raw)]
        if cmd == "FETCH":
            header = b"From: a@qq.com\r\nSubject: Hello\r\nDate: Mon, 1 Jan 2024 00:00:00 +0800\r\n"
            return "OK", [(b"1 FETCH (FLAGS (\\Seen)", header), (b"TEXT", b"preview text")]
        if cmd == "STORE":
            self.store.append(args)
            return "OK", [b"done"]
        return "NO", [b"bad"]

    def list(self):
        return "OK", [b'(\\HasNoChildren) "/" "INBOX"']

    def select(self, mailbox, readonly=True):
        return "OK", [b"1"]

    def logout(self):
        self.closed = True


class ListTests(unittest.TestCase):
    def test_list_page_and_unread_flag(self):
        client = mc.MailClient(configured(), imap_factory=FakeImap)
        page = client.list_messages(limit=1, offset=0)
        self.assertTrue(page["ok"] if "ok" in page else True)
        self.assertEqual(page["total"], 2)
        self.assertEqual(len(page["items"]), 1)
        self.assertIn("unread", page["items"][0])
        self.assertIn("from", page["items"][0])

    def test_get_not_found(self):
        client = mc.MailClient(configured(), imap_factory=FakeImap)
        with self.assertRaises(mc.MailError) as ctx:
            client.get_message("INBOX", "404")
        self.assertEqual(ctx.exception.error_code, "not_found")

    def test_get_parses_headers(self):
        client = mc.MailClient(configured(), imap_factory=FakeImap)
        msg = client.get_message("INBOX", "9")
        self.assertEqual(msg["subject"], "Hello")
        self.assertEqual(msg["from"]["email"], "a@qq.com")
        self.assertNotIn("SECRET-CODE", str(msg))

    def test_folders_include_inbox(self):
        client = mc.MailClient(configured(), imap_factory=FakeImap)
        data = client.folders()
        names = [f["name"] for f in data["folders"]]
        self.assertIn("INBOX", names)


class SendTests(unittest.TestCase):
    def test_send_rejects_bad_email(self):
        with self.assertRaises(mc.MailError) as ctx:
            mc.validate_recipients("not-an-email")
        self.assertEqual(ctx.exception.error_code, "invalid_argument")

    def test_send_dedup_and_limit(self):
        cleaned = mc.validate_recipients(["A@qq.com", "a@qq.com"], cc="b@qq.com")
        self.assertEqual(cleaned["to"], ["A@qq.com"])
        self.assertEqual(cleaned["cc"], ["b@qq.com"])
        many = [f"u{i}@qq.com" for i in range(21)]
        with self.assertRaises(mc.MailError):
            mc.validate_recipients(many)

    def test_body_limit_and_emailmessage(self):
        settings = mc.load_settings(configured(display_name="我"))
        msg, accepted = mc.build_outgoing(settings, {
            "to": "a@qq.com", "subject": "你好", "body": "正文",
        })
        self.assertIsInstance(msg, EmailMessage)
        self.assertEqual(msg.get_content().strip(), "正文")
        self.assertEqual(accepted, ["a@qq.com"])
        with self.assertRaises(mc.MailError):
            mc.build_outgoing(settings, {"to": "a@qq.com", "subject": "x", "body": "y" * 120000})

    def test_auth_and_network_mapping_redacts_secret(self):
        secret = "SECRET-CODE-123"
        err = mc.map_imap_error(Exception(f"authenticationfailed auth_code={secret}"))
        self.assertEqual(err.error_code, "auth_failed")
        self.assertNotIn(secret, err.message)
        net = mc.map_smtp_error(TimeoutError("timed out"))
        self.assertEqual(net.error_code, "upstream_unreachable")

    def test_send_uses_smtp_and_returns_accepted(self):
        sent = {}

        class FakeSmtp:
            def __init__(self, settings):
                sent["email"] = settings["email"]
            def send_message(self, msg, to_addrs=None):
                sent["to"] = list(to_addrs or [])
                sent["subject"] = msg["Subject"]
                return {}
            def quit(self):
                sent["quit"] = True

        client = mc.MailClient(configured(), smtp_factory=FakeSmtp)
        result = client.send({"to": "a@qq.com", "subject": "Hi", "body": "yo"})
        self.assertEqual(result["accepted"], ["a@qq.com"])
        self.assertEqual(sent["to"], ["a@qq.com"])
        self.assertNotIn("SECRET-CODE", str(result))

    def test_cache_second_list_skips_connect(self):
        calls = {"n": 0}

        def factory(settings):
            calls["n"] += 1
            return FakeImap(settings)

        client = mc.MailClient(configured(), imap_factory=factory)
        client.list_messages(limit=1, offset=0)
        client.list_messages(limit=1, offset=0)
        self.assertEqual(calls["n"], 1)


if __name__ == "__main__":
    unittest.main()
