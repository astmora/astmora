"""QQ Mail IMAP/SMTP client (stdlib only). Auth codes never logged or returned."""
from __future__ import annotations

import email
import email.header
import email.message
import email.policy
import email.utils
import imaplib
import re
import smtplib
import socket
import threading
import time
from email.message import EmailMessage
from typing import Any

MAX_RECIPIENTS = 20
MAX_BODY_BYTES = 100 * 1024
MAX_FETCH_BYTES = 1024 * 1024
MAX_TEXT_CHARS = 200 * 1024
CACHE_TTL_SECS = 25
EMAIL_RE = re.compile(r"^[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}$")
_TAG_RE = re.compile(r"<(script|style)\b[^>]*>.*?</\1>", re.I | re.S)
_ANY_TAG_RE = re.compile(r"<[^>]+>")
_EVENT_RE = re.compile(r"\son\w+\s*=\s*(\"[^\"]*\"|'[^']*'|[^\s>]+)", re.I)
_JS_RE = re.compile(r"javascript\s*:", re.I)


class MailError(Exception):
    def __init__(self, error_code: str, message: str) -> None:
        super().__init__(message)
        self.error_code = error_code
        self.message = message


def ok(data: dict[str, Any]) -> dict[str, Any]:
    return {"ok": True, "data": data}


def fail(code: str, message: str) -> dict[str, Any]:
    return {"ok": False, "error_code": code, "message": message}


def _cfg(runtime: Any, key: str, default: str = "") -> str:
    val = runtime.get_config(key, default)
    return "" if val is None else str(val)


def _secret(runtime: Any, key: str) -> str:
    val = runtime.get_secret(key)
    return "" if val is None else str(val)


def _as_int(raw: Any, default: int) -> int:
    try:
        return int(str(raw).strip())
    except (TypeError, ValueError):
        return default


def load_settings(runtime: Any) -> dict[str, Any]:
    email_addr = _cfg(runtime, "email").strip()
    auth_code = _secret(runtime, "auth_code").strip()
    return {
        "email": email_addr,
        "auth_code": auth_code,
        "configured": bool(email_addr and auth_code),
        "display_name": _cfg(runtime, "display_name").strip(),
        "imap_host": _cfg(runtime, "imap_host", "imap.qq.com").strip() or "imap.qq.com",
        "imap_port": _as_int(_cfg(runtime, "imap_port", "993"), 993),
        "smtp_host": _cfg(runtime, "smtp_host", "smtp.qq.com").strip() or "smtp.qq.com",
        "smtp_port": _as_int(_cfg(runtime, "smtp_port", "465"), 465),
        "page_size": max(1, min(50, _as_int(_cfg(runtime, "page_size", "20"), 20))),
    }


def public_status(settings: dict[str, Any]) -> dict[str, Any]:
    return {
        "configured": bool(settings.get("configured")),
        "email": settings.get("email") or "",
        "imap_host": settings.get("imap_host") or "",
        "imap_port": settings.get("imap_port") or 993,
        "smtp_host": settings.get("smtp_host") or "",
        "smtp_port": settings.get("smtp_port") or 465,
    }


def require_settings(runtime: Any) -> dict[str, Any]:
    settings = load_settings(runtime)
    if not settings["configured"]:
        raise MailError("not_configured", "尚未配置 QQ 邮箱地址或 IMAP/SMTP 授权码")
    return settings

def decode_mime_words(value: Any) -> str:
    if value is None:
        return ""
    raw = str(value)
    parts: list[str] = []
    try:
        chunks = email.header.decode_header(raw)
    except Exception:
        chunks = [(raw, None)]
    for chunk, charset in chunks:
        if isinstance(chunk, bytes):
            for enc in (charset, "utf-8", "gb18030", "gbk", "latin-1"):
                if not enc:
                    continue
                try:
                    parts.append(chunk.decode(enc, errors="strict"))
                    break
                except Exception:
                    continue
            else:
                parts.append(chunk.decode("utf-8", errors="replace"))
        else:
            parts.append(str(chunk))
    return "".join(parts).strip()


def parse_address(value: Any) -> dict[str, str]:
    text = decode_mime_words(value)
    name, addr = email.utils.parseaddr(text)
    return {"name": decode_mime_words(name), "email": (addr or "").strip()}


def parse_address_list(value: Any) -> list[dict[str, str]]:
    text = decode_mime_words(value)
    out: list[dict[str, str]] = []
    for name, addr in email.utils.getaddresses([text] if text else []):
        if not addr and not name:
            continue
        out.append({"name": decode_mime_words(name), "email": (addr or "").strip()})
    return out


def _html_to_text(raw: str) -> str:
    text = _TAG_RE.sub(" ", raw or "")
    text = _ANY_TAG_RE.sub(" ", text)
    text = (
        text.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .replace("&quot;", '"')
    )
    return re.sub(r"\s+", " ", text).strip()


def sanitize_html(raw: str) -> str:
    text = _TAG_RE.sub("", raw or "")
    text = _EVENT_RE.sub("", text)
    text = _JS_RE.sub("", text)
    text = re.sub(r"</?(script|style|iframe|object|embed)\b[^>]*>", "", text, flags=re.I)
    return text


def extract_bodies(msg: email.message.Message) -> dict[str, Any]:
    text_body = ""
    html_body = ""
    attachments: list[dict[str, Any]] = []
    truncated = False
    if msg.is_multipart():
        for part in msg.walk():
            if part.is_multipart():
                continue
            disp = (part.get_content_disposition() or "").lower()
            ctype = (part.get_content_type() or "").lower()
            payload = part.get_payload(decode=True) or b""
            filename = decode_mime_words(part.get_filename() or "")
            attach = disp == "attachment"
            plainish = ctype in ("text/plain", "text/html")
            if attach or (filename and not plainish):
                name = filename or "attachment"
                attachments.append({"name": name, "size": len(payload)})
                continue
            charset = part.get_content_charset() or "utf-8"
            try:
                decoded = payload.decode(charset, errors="replace")
            except Exception:
                decoded = payload.decode("utf-8", errors="replace")
            if ctype == "text/plain" and not text_body:
                text_body = decoded
            elif ctype == "text/html" and not html_body:
                html_body = decoded
    else:
        payload = msg.get_payload(decode=True) or b""
        charset = msg.get_content_charset() or "utf-8"
        try:
            decoded = payload.decode(charset, errors="replace")
        except Exception:
            decoded = payload.decode("utf-8", errors="replace")
        if (msg.get_content_type() or "").lower() == "text/html":
            html_body = decoded
        else:
            text_body = decoded
    if len(text_body) > MAX_TEXT_CHARS:
        text_body = text_body[:MAX_TEXT_CHARS]
        truncated = True
    if not text_body and html_body:
        text_body = _html_to_text(html_body)[:MAX_TEXT_CHARS]
    return {
        "text_body": text_body,
        "sanitized_html": sanitize_html(html_body)[:MAX_TEXT_CHARS] if html_body else "",
        "attachments": attachments,
        "body_truncated": truncated,
    }

def encode_modified_utf7(name: str) -> str:
    out: list[str] = []
    buf = bytearray()

    def flush() -> None:
        if not buf:
            return
        import base64
        b64 = base64.b64encode(bytes(buf)).decode("ascii").rstrip("=")
        out.append("&" + b64.replace("/", ",") + "-")
        buf.clear()

    for ch in name or "":
        o = ord(ch)
        if ch == "&":
            flush()
            out.append("&-")
        elif 0x20 <= o <= 0x7E:
            flush()
            out.append(ch)
        else:
            buf.extend(ch.encode("utf-16-be"))
    flush()
    return "".join(out)


def decode_modified_utf7(name: str) -> str:
    import base64
    raw, out, i = name or "", [], 0
    while i < len(raw):
        if raw[i] != "&":
            out.append(raw[i]); i += 1; continue
        end = raw.find("-", i)
        if end < 0:
            out.append(raw[i:])
            break
        token = raw[i + 1 : end]
        i = end + 1
        if token == "":
            out.append("&"); continue
        b64 = token.replace(",", "/")
        pad = "=" * ((4 - len(b64) % 4) % 4)
        try:
            data = base64.b64decode(b64 + pad)
            out.append(data.decode("utf-16-be"))
        except Exception:
            out.append("&" + token + "-")
    return "".join(out)


def _split_addrs(value: Any) -> list[str]:
    if value is None:
        return []
    items = [str(v) for v in value] if isinstance(value, (list, tuple)) else re.split(r"[,;]", str(value))
    return [x.strip() for x in items if str(x).strip()]


def validate_recipients(to: Any, cc: Any = None, bcc: Any = None) -> dict[str, list[str]]:
    groups = {"to": _split_addrs(to), "cc": _split_addrs(cc), "bcc": _split_addrs(bcc)}
    seen: set[str] = set()
    cleaned: dict[str, list[str]] = {}
    total = 0
    for key, addrs in groups.items():
        bucket: list[str] = []
        for addr in addrs:
            low = addr.lower()
            if not EMAIL_RE.match(addr):
                raise MailError("invalid_argument", f"邮箱格式不正确: {addr}")
            if low in seen:
                continue
            seen.add(low)
            bucket.append(addr)
            total += 1
        cleaned[key] = bucket
    if not cleaned["to"]:
        raise MailError("invalid_argument", "至少需要一个收件人")
    if total > MAX_RECIPIENTS:
        raise MailError("invalid_argument", f"收件人总数不能超过 {MAX_RECIPIENTS}")
    return cleaned

def build_outgoing(settings: dict[str, Any], params: dict[str, Any]) -> tuple[EmailMessage, list[str]]:
    groups = validate_recipients(params.get("to"), params.get("cc"), params.get("bcc"))
    body = str(params.get("body") or "")
    if len(body.encode("utf-8")) > MAX_BODY_BYTES:
        raise MailError("invalid_argument", "正文超过 100KB 上限")
    subject = str(params.get("subject") or "").strip()
    if not subject:
        raise MailError("invalid_argument", "主题不能为空")
    msg = EmailMessage()
    sender = settings.get("email") or ""
    display = (settings.get("display_name") or "").strip()
    msg["From"] = email.utils.formataddr((display, sender)) if display else sender
    msg["To"] = ", ".join(groups["to"])
    if groups["cc"]:
        msg["Cc"] = ", ".join(groups["cc"])
    msg["Subject"] = subject
    msg.set_content(body)
    accepted = groups["to"] + groups["cc"] + groups["bcc"]
    return msg, accepted

def _safe_message(exc: BaseException) -> str:
    text = str(exc or "")
    text = re.sub(r"(?i)(auth(?:_code)?|password|token)\s*[:=]\s*\S+", r"\1=***", text)
    return text[:300]


def map_imap_error(exc: BaseException) -> MailError:
    if isinstance(exc, MailError):
        return exc
    if isinstance(exc, (socket.timeout, TimeoutError, socket.gaierror, ConnectionError, OSError)):
        return MailError("upstream_unreachable", "无法连接 QQ 邮箱服务器，请检查网络")
    if isinstance(exc, imaplib.IMAP4.abort):
        return MailError("upstream_unreachable", "邮箱连接中断，请稍后重试")
    text = _safe_message(exc).lower()
    if any(k in text for k in ("auth", "login", "password", "credential", "authenticationfailed")):
        return MailError("auth_failed", "邮箱登录失败，请检查授权码是否正确且已开启 IMAP/SMTP")
    return MailError("upstream_error", "邮箱服务返回错误，请稍后重试")


def map_smtp_error(exc: BaseException) -> MailError:
    if isinstance(exc, MailError):
        return exc
    if isinstance(exc, (socket.timeout, TimeoutError, socket.gaierror, ConnectionError, OSError)):
        return MailError("upstream_unreachable", "无法连接发信服务器，请检查网络")
    if isinstance(exc, smtplib.SMTPAuthenticationError):
        return MailError("auth_failed", "发信登录失败，请检查授权码是否正确且已开启 SMTP")
    return MailError("upstream_error", "发信失败，请稍后重试")


def _imap_login(settings: dict[str, Any]) -> imaplib.IMAP4_SSL:
    try:
        client = imaplib.IMAP4_SSL(settings["imap_host"], int(settings["imap_port"]), timeout=20)
        client.login(settings["email"], settings["auth_code"])
        try:
            client.xatom("ID", '("name" "astmora" "version" "1.0")')
        except Exception:
            pass
        return client
    except Exception as exc:
        raise map_imap_error(exc) from exc


def _select(client: imaplib.IMAP4_SSL, folder: str, readonly: bool) -> None:
    encoded = encode_modified_utf7(folder or "INBOX")
    typ, _ = client.select(f'"{encoded}"', readonly=readonly)
    if typ != "OK":
        raise MailError("not_found", f"找不到文件夹: {folder or 'INBOX'}")


class MailClient:
    def __init__(self, runtime: Any, imap_factory: Any = None, smtp_factory: Any = None) -> None:
        self.runtime = runtime
        self._imap_factory = imap_factory or _imap_login
        self._smtp_factory = smtp_factory
        self._lock = threading.Lock()
        self._cache: dict[str, tuple[float, Any]] = {}

    def status(self) -> dict[str, Any]:
        return public_status(load_settings(self.runtime))

    def _cached(self, key: str, loader: Any) -> Any:
        now = time.time()
        with self._lock:
            hit = self._cache.get(key)
            if hit and now - hit[0] < CACHE_TTL_SECS:
                return hit[1]
        value = loader()
        with self._lock:
            self._cache[key] = (time.time(), value)
        return value

    def _invalidate(self, prefix: str = "") -> None:
        with self._lock:
            if not prefix:
                self._cache.clear()
                return
            for key in [k for k in self._cache if k.startswith(prefix)]:
                self._cache.pop(key, None)

    def _connect(self, settings: dict[str, Any]) -> Any:
        return self._imap_factory(settings)

    def folders(self) -> dict[str, Any]:
        def load() -> dict[str, Any]:
            settings = require_settings(self.runtime)
            client = self._connect(settings)
            try:
                typ, data = client.list()
                if typ != "OK":
                    raise MailError("upstream_error", "读取文件夹失败")
                folders = []
                for raw in data or []:
                    if not raw:
                        continue
                    line = raw.decode("utf-8", "replace") if isinstance(raw, bytes) else str(raw)
                    m = re.search(r'"([^"]*)"$', line) or re.search(r"\s(\S+)$", line)
                    enc_name = m.group(1) if m else "INBOX"
                    name = decode_modified_utf7(enc_name)
                    unread = 0
                    try:
                        client.select(f'"{enc_name}"', readonly=True)
                        st, found = client.uid("SEARCH", "UNSEEN")
                        if st == "OK" and found and found[0]:
                            unread = len(found[0].split())
                    except Exception:
                        unread = 0
                    folders.append({"name": name, "unread": unread})
                if not any(f["name"].upper() == "INBOX" for f in folders):
                    folders.insert(0, {"name": "INBOX", "unread": 0})
                return {"folders": folders}
            except Exception as exc:
                raise map_imap_error(exc) from exc
            finally:
                try:
                    client.logout()
                except Exception:
                    pass
        return self._cached("folders", load)

    def unread_count(self, folder: str = "INBOX") -> dict[str, Any]:
        info = self.folders()
        name = folder or "INBOX"
        for item in info.get("folders") or []:
            if item.get("name") == name:
                return {"folder": name, "unread": int(item.get("unread") or 0)}
        return {"folder": name, "unread": 0}

    def list_messages(
        self, folder: str = "INBOX", limit: int = 20,
        offset: int = 0, unread_only: bool = False,
    ) -> dict[str, Any]:
        settings = require_settings(self.runtime)
        limit = max(1, min(50, int(limit or settings["page_size"])))
        offset = max(0, int(offset or 0))
        folder = folder or "INBOX"
        key = f"list:{folder}:{limit}:{offset}:{int(bool(unread_only))}"

        def load() -> dict[str, Any]:
            client = self._connect(settings)
            try:
                _select(client, folder, readonly=True)
                crit = "UNSEEN" if unread_only else "ALL"
                typ, data = client.uid("SEARCH", crit)
                if typ != "OK":
                    raise MailError("upstream_error", "搜索邮件失败")
                uids = (data[0] or b"").split()
                uids = list(reversed(uids))
                page = uids[offset : offset + limit]
                items = [self._summary(client, uid) for uid in page]
                return {"folder": folder, "total": len(uids), "items": items}
            except Exception as exc:
                raise map_imap_error(exc) from exc
            finally:
                try:
                    client.logout()
                except Exception:
                    pass
        return self._cached(key, load)

    def _summary(self, client: Any, uid: bytes) -> dict[str, Any]:
        spec = "(FLAGS BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE)] BODY.PEEK[TEXT]<0.180>)"
        typ, data = client.uid("FETCH", uid, spec)
        raw = b""
        preview = ""
        flags = ""
        if typ == "OK":
            for part in data or []:
                if isinstance(part, tuple) and len(part) >= 2:
                    head = part[0].decode("utf-8", "replace") if isinstance(part[0], bytes) else str(part[0])
                    if "FLAGS" in head:
                        flags = head
                    blob = part[1] if isinstance(part[1], bytes) else b""
                    if b"Subject:" in blob or b"From:" in blob:
                        raw = blob
                    else:
                        preview = blob.decode("utf-8", "replace")[:120]
        msg = email.message_from_bytes(raw, policy=email.policy.default)
        sender = parse_address(msg.get("From"))
        return {
            "uid": uid.decode() if isinstance(uid, bytes) else str(uid),
            "from": sender,
            "subject": decode_mime_words(msg.get("Subject")),
            "date": decode_mime_words(msg.get("Date")),
            "preview": re.sub(r"\s+", " ", preview).strip(),
            "unread": "\\Seen" not in flags,
            "has_attachments": False,
        }

    def get_message(self, folder: str, uid: str) -> dict[str, Any]:
        if not str(uid or "").strip():
            raise MailError("invalid_argument", "缺少邮件 uid")
        settings = require_settings(self.runtime)
        folder = folder or "INBOX"
        client = self._connect(settings)
        try:
            _select(client, folder, readonly=True)
            typ, data = client.uid("FETCH", str(uid), "BODY.PEEK[]")
            if typ != "OK" or not data or data[0] is None:
                raise MailError("not_found", "找不到这封邮件")
            blob = b""
            for part in data:
                if isinstance(part, tuple) and len(part) >= 2 and isinstance(part[1], bytes):
                    blob = part[1]
                    break
            if len(blob) > MAX_FETCH_BYTES:
                blob = blob[:MAX_FETCH_BYTES]
            msg = email.message_from_bytes(blob, policy=email.policy.default)
            bodies = extract_bodies(msg)
            return {
                "uid": str(uid),
                "folder": folder,
                "from": parse_address(msg.get("From")),
                "to": parse_address_list(msg.get("To")),
                "cc": parse_address_list(msg.get("Cc")),
                "subject": decode_mime_words(msg.get("Subject")),
                "date": decode_mime_words(msg.get("Date")),
                "message_id": decode_mime_words(msg.get("Message-ID")),
                **bodies,
            }
        except Exception as exc:
            raise map_imap_error(exc) from exc
        finally:
            try:
                client.logout()
            except Exception:
                pass

    def search(self, keyword: str, folder: str = "INBOX", limit: int = 20) -> dict[str, Any]:
        word = str(keyword or "").strip().lower()
        if not word:
            raise MailError("invalid_argument", "请输入搜索关键词")
        listed = self.list_messages(folder=folder or "INBOX", limit=50, offset=0)
        items = []
        for item in listed.get("items") or []:
            blob = " ".join([
                str((item.get("from") or {}).get("email") or ""),
                str((item.get("from") or {}).get("name") or ""),
                str(item.get("subject") or ""),
                str(item.get("preview") or ""),
            ]).lower()
            if word in blob:
                items.append(item)
        cap = max(1, min(50, int(limit or 20)))
        return {"folder": folder or "INBOX", "items": items[:cap]}

    def set_read(self, folder: str, uid: str, read: bool = True) -> dict[str, Any]:
        if not str(uid or "").strip():
            raise MailError("invalid_argument", "缺少邮件 uid")
        settings = require_settings(self.runtime)
        folder = folder or "INBOX"
        client = self._connect(settings)
        try:
            _select(client, folder, readonly=False)
            flag = "+FLAGS" if read else "-FLAGS"
            typ, _ = client.uid("STORE", str(uid), flag, "\\Seen")
            if typ != "OK":
                raise MailError("upstream_error", "更新已读状态失败")
            self._invalidate()
            return {"folder": folder, "uid": str(uid), "read": bool(read)}
        except Exception as exc:
            raise map_imap_error(exc) from exc
        finally:
            try:
                client.logout()
            except Exception:
                pass

    def send(self, params: dict[str, Any]) -> dict[str, Any]:
        settings = require_settings(self.runtime)
        msg, accepted = build_outgoing(settings, params or {})
        try:
            if self._smtp_factory:
                smtp = self._smtp_factory(settings)
            else:
                smtp = smtplib.SMTP_SSL(settings["smtp_host"], int(settings["smtp_port"]), timeout=20)
            try:
                if not self._smtp_factory:
                    smtp.login(settings["email"], settings["auth_code"])
                refused = smtp.send_message(msg, to_addrs=accepted) or {}
            finally:
                try:
                    smtp.quit()
                except Exception:
                    pass
        except Exception as exc:
            raise map_smtp_error(exc) from exc
        if refused:
            raise MailError("upstream_error", "部分收件人被服务器拒绝")
        return {"message_id": msg.get("Message-ID") or "", "accepted": accepted}

    def verify(self) -> dict[str, Any]:
        settings = require_settings(self.runtime)
        imap_ok = False
        smtp_ok = False
        client = self._connect(settings)
        try:
            _select(client, "INBOX", readonly=True)
            imap_ok = True
        finally:
            try:
                client.logout()
            except Exception:
                pass
        try:
            if self._smtp_factory:
                smtp = self._smtp_factory(settings)
            else:
                smtp = smtplib.SMTP_SSL(settings["smtp_host"], int(settings["smtp_port"]), timeout=20)
                smtp.login(settings["email"], settings["auth_code"])
            smtp.noop()
            smtp_ok = True
            try:
                smtp.quit()
            except Exception:
                pass
        except Exception as exc:
            raise map_smtp_error(exc) from exc
        return {"imap": imap_ok, "smtp": smtp_ok, "email": settings["email"]}
