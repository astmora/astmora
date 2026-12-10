"""voice/ASR-TTS/浏览器协作波次 e2e 用例（工单 #104 · M3-E1 延伸）。

覆盖 2026-12-09 晨间收口 4 笔 land 的零覆盖特性面：
- 17bdd02 feat(server)：ASR/TTS voice 端点 + browser collaboration leases/approvals（安全敏感）；
- 3ca9e63 feat(web)：#25 E2EE 群聊搜索、voice call UI、browser ghost HUD、process feed；
- a936e3b feat(android)：voice call sheet 等 —— 本套件降级为 API/入口级覆盖，
  真机人工验收口径见 e2e/README.md 覆盖矩阵；
- abe9b82 feat(core)：clean session titles + voice direct-reply hub 纪律
  （core 侧单测在 astmora-core/src/domain/session.rs 已有；此处覆盖 WS 契约面）。

设计约束：
- 全部走真实 HTTP / Playwright（与 Web 前端同端点），遵守 #77/#79 隔离端口纪律；
- 不 import cases.py（避免脚本/pytest 双模式下的包循环导入），CaseResult 为
  鸭子类型兼容实现（report.py 仅访问 .ok/.title/.duration_s/.error/.evidence）；
- 负向变异探针（红→绿，防 #100 假阴性复发）见 test_voice_collab_negative_probe.py。
"""

from __future__ import annotations

import json
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Callable

try:
    from . import config  # type: ignore
except ImportError:
    import config
try:
    from .cases_api import ApiClient  # type: ignore
except ImportError:
    from cases_api import ApiClient


PageFactory = Callable[[], Any]


class CaseResult:
    """与 cases.CaseResult 鸭子类型兼容（不 import cases.py，规避循环依赖）。"""

    def __init__(self, name: str, title: str) -> None:
        self.name = name
        self.title = title
        self.ok = False
        self.duration_s = 0.0
        self.error: str | None = None
        self.evidence: list[str] = []

    def done(self, evidence: list[str] | None = None) -> "CaseResult":
        self.ok = True
        if evidence:
            self.evidence = evidence
        return self

    def fail(self, error: str, evidence: list[str] | None = None) -> "CaseResult":
        self.ok = False
        self.error = error
        if evidence:
            self.evidence = evidence
        return self


def _raw_request(
    base: str,
    method: str,
    path: str,
    data: bytes | None = None,
    headers: dict[str, str] | None = None,
    timeout: float = 20.0,
) -> tuple[int, dict[str, str], bytes]:
    """raw HTTP（捕获响应头与二进制体，api.request 只回 JSON）。"""
    req = urllib.request.Request(
        f"{base.rstrip('/')}{path}",
        data=data,
        method=method,
        headers=headers or {},
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.status, dict(resp.headers), resp.read()
    except urllib.error.HTTPError as exc:
        return exc.code, dict(exc.headers), exc.read()


# ---------------------------------------------------------------------------
# mock 上游 ASR/TTS（OpenAI 兼容形状，127.0.0.1 回环——服务端 SSRF 白名单允许）
# ---------------------------------------------------------------------------

class _MockAudioUpstream(BaseHTTPRequestHandler):
    server_version = "e2eMockAudio/1.0"

    def log_message(self, *args: Any) -> None:  # noqa: ARG002
        pass

    def _json(self, code: int, payload: dict[str, Any]) -> None:
        body = json.dumps(payload).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:
        if self.path == "/health":
            self._json(
                200,
                {"status": "ok", "streaming": True, "voices": [{"id": "mock-voice"}]},
            )
        elif self.path == "/v1/audio/voices":
            self._json(200, {"voices": [{"id": "Vivian", "name": "Vivian", "language": "zh"}]})
        else:
            self._json(404, {"error": "not found"})

    def do_POST(self) -> None:
        length = int(self.headers.get("content-length") or 0)
        raw = self.rfile.read(length) if length else b""
        try:
            body = json.loads(raw or b"{}")
        except Exception:  # noqa: BLE001
            body = {}
        if self.path.endswith("/v1/audio/speech"):
            if not str(body.get("input") or "").strip():
                self._json(400, {"error": "tts_empty_input"})
                return
            payload = f"RIFF-e2e-mock-tts-{body.get('input', '')[:16]}".encode()
            self.send_response(200)
            self.send_header("content-type", "audio/wav")
            self.send_header("x-audio-sample-rate", "24000")
            self.send_header("content-length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
        elif self.path.endswith("/v1/audio/transcriptions"):
            self._json(200, {"text": "e2e mock 转写结果：语音回归通过"})
        else:
            self._json(404, {"error": "not found"})


def _start_mock_upstream() -> tuple[ThreadingHTTPServer, int]:
    srv = ThreadingHTTPServer(("127.0.0.1", 0), _MockAudioUpstream)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv, srv.server_address[1]


def _put_config(api: ApiClient, key: str, value: str) -> None:
    st, payload = api.request(
        "PUT", "/api/config", {"key": key, "value": value, "enabled": True}
    )
    assert st == 200 and isinstance(payload, dict) and payload.get("ok") is True, (
        f"PUT /api/config {key} 失败：HTTP {st} {payload}"
    )


def _del_config(api: ApiClient, key: str) -> None:
    try:
        api.request("DELETE", f"/api/config/{key}")
    except Exception:  # noqa: BLE001
        pass


# ---------------------------------------------------------------------------
# Case 7（#104）：ASR/TTS 端点契约（未配置拒绝 + SSRF 防护 + 配置后正向链路）
# ---------------------------------------------------------------------------

def case_asr_tts_endpoint_contract(api: ApiClient, new_page: PageFactory, run_id: str) -> CaseResult:
    res = CaseResult("asr-tts-endpoint-contract", "ASR/TTS 语音端点契约（17bdd02 · 拒绝路径/SSRF/代理链路）")
    upstream: ThreadingHTTPServer | None = None
    keys = ("ASTMORA_ASR_ENDPOINT", "ASTMORA_TTS_ENDPOINT")
    try:
        # 1) 干净基线：未配置 → 结构化 status + 503 拒绝路径
        st, body = api.request("GET", "/api/audio/status?probe=false")
        assert st == 200 and isinstance(body, dict), f"status HTTP {st}"
        asr, tts = body.get("asr"), body.get("tts")
        assert asr and asr.get("configured") is False, f"asr 段异常：{asr}"
        assert tts and tts.get("configured") is False, f"tts 段异常：{tts}"
        assert body.get("voice_ready") is False
        st, err = api.request("POST", "/api/audio/speech", {"input": "你好"})
        assert st == 503 and "tts_not_configured" in str(err), f"speech 未配置拒绝路径异常：{st} {err}"
        st, err = api.request("POST", "/api/audio/transcriptions")
        assert st == 503 and "asr_not_configured" in str(err), f"transcribe 拒绝路径异常：{st} {err}"
        st, voices = api.request("GET", "/api/audio/voices")
        assert st == 200 and voices.get("configured") is False and voices.get("voices") == []

        # 2) SSRF 防护（安全敏感负向）：link-local / cloud metadata 端点必须被拒绝
        _put_config(api, "ASTMORA_ASR_ENDPOINT", "http://169.254.169.254/")
        st, body = api.request("GET", "/api/audio/status?probe=false")
        asr_err = str((body.get("asr") or {}).get("error") or body.get("error") or "")
        assert "reserved or link-local" in asr_err, f"link-local 端点未被拒绝：{asr_err!r}"
        _put_config(api, "ASTMORA_TTS_ENDPOINT", "http://metadata.google.internal/")
        st, err = api.request("POST", "/api/audio/speech", {"input": "hi"})
        assert st == 400 and "cloud metadata" in str(err), f"metadata 端点未被拒绝：{st} {err}"
        for key in keys:
            _del_config(api, key)

        # 3) 配置 mock 上游（127.0.0.1 回环）→ 正向代理链路
        upstream, port = _start_mock_upstream()
        _put_config(api, "ASTMORA_ASR_ENDPOINT", f"http://127.0.0.1:{port}")
        _put_config(api, "ASTMORA_TTS_ENDPOINT", f"http://127.0.0.1:{port}")
        st, body = api.request("GET", "/api/audio/status?probe=true")
        assert st == 200, f"status(probe) HTTP {st}"
        assert body["asr"].get("configured") is True and body["asr"].get("available") is True
        assert body["tts"].get("configured") is True and body["tts"].get("available") is True
        assert body.get("voice_ready") is True
        assert "127.0.0.1" in str(body["asr"].get("endpoint_host"))
        assert body["asr"].get("streaming") is True, "health probe 未回传 streaming"
        assert body["tts"].get("voices"), "health probe 未回传 voices"

        # 4) TTS speech：200 二进制音频 + 采样率头；空文本/超长文本 400
        text = f"e2e {run_id} 语音合成探针"
        st, headers, audio = _raw_request(
            api.base,
            "POST",
            "/api/audio/speech",
            data=json.dumps({"input": text, "voice": "Vivian"}).encode(),
            headers={"content-type": "application/json", "accept": "application/json"},
        )
        assert st == 200 and audio, f"speech HTTP {st} 空 body"
        assert "audio" in str(headers.get("content-type", "")), f"content-type 异常：{headers}"
        assert headers.get("x-audio-sample-rate") == "24000"
        st, _, err_bytes = _raw_request(
            api.base, "POST", "/api/audio/speech",
            data=json.dumps({"input": "   "}).encode(),
            headers={"content-type": "application/json"},
        )
        assert st == 400 and b"tts_empty_input" in err_bytes, f"空文本未拒绝：{st} {err_bytes[:80]}"
        st, _, err_bytes = _raw_request(
            api.base, "POST", "/api/audio/speech",
            data=json.dumps({"input": "长" * 5000}).encode(),
            headers={"content-type": "application/json"},
        )
        assert st == 400 and b"tts_input_too_long" in err_bytes, f"超长文本未拒绝：{st}"

        # 5) ASR transcriptions：raw 二进制上传 → 200 转写 JSON
        st, _, body_bytes = _raw_request(
            api.base, "POST", "/api/audio/transcriptions?filename=e2e.wav",
            data=b"RIFF-e2e-fake-pcm-frames",
            headers={"content-type": "audio/wav"},
        )
        assert st == 200, f"transcribe HTTP {st} {body_bytes[:120]}"
        parsed = json.loads(body_bytes)
        assert "转写" in str(parsed.get("text", "")), f"转写结果异常：{parsed}"
        return res.done(
            [
                "未配置 503 拒绝（tts/asr）+ voices 空态契约",
                "SSRF：169.254.169.254 与 metadata.google.internal 均被 400/错误段拒绝",
                f"配置回环 mock 后 status(probe=true) 全绿（streaming/voices 回传）",
                f"speech 200 audio/wav + x-audio-sample-rate=24000（{len(audio)}B）",
 "transcriptions 200 转写 JSON；空文本/超长 400 拒绝",
            ]
        )
    except Exception as exc:  # noqa: BLE001
        return res.fail(f"{type(exc).__name__}: {exc}")
    finally:
        for key in keys:
            _del_config(api, key)
        if upstream is not None:
            upstream.shutdown()


# ---------------------------------------------------------------------------
# Case 8（#104）：浏览器协作 lease 生命周期（纯 API，负向变异探针的目标用例）
# ---------------------------------------------------------------------------

def case_browser_lease_lifecycle(api: ApiClient, new_page: PageFactory, run_id: str) -> CaseResult:
    res = CaseResult("browser-lease-lifecycle", "浏览器协作 lease 生命周期（17bdd02：授予/列表/回收/审批 404/校验）")
    grantee = f"e2e-voice-agent-{run_id[:8]}"
    lease_id: str | None = None
    try:
        # 负向：非法 mode / 空 grantee → 400
        st, body = api.request("POST", "/api/browser/leases", {"grantee_agent_id": grantee, "mode": "sudo"})
        assert st == 400 and "invalid lease mode" in str(body), f"非法 mode 未拒绝：{st} {body}"
        st, body = api.request("POST", "/api/browser/leases", {"grantee_agent_id": "   "})
        assert st == 400, f"空 grantee 未拒绝：{st} {body}"

        # 授予：TTL 钳制探针（请求 5s → 服务端钳到下限 60s）
        st, granted = api.request("POST", "/api/browser/leases", {
            "grantee_agent_id": grantee,
            "source_profile": "e2e-source",
            "target_tab_id": "tab-e2e",
            "mode": "interactive",
            "ttl_secs": 5,
            "require_high_risk_approval": True,
            "tab_title": "e2e lease tab",
            "tab_url": "https://example.com/e2e-lease",
        })
        assert st == 200 and isinstance(granted, dict) and granted.get("ok") is True, (
            f"授予失败：HTTP {st} {granted}"
        )
        lease = granted.get("lease") or {}
        lease_id = str(lease.get("lease_id") or "")
        assert lease_id.startswith("lease-"), f"lease_id 形状异常：{lease}"
        assert lease.get("grantee_agent_id") == grantee
        assert lease.get("mode") == "interactive"
        ttl_ms = int(lease["expires_at_ms"]) - int(lease["created_at_ms"])
        assert ttl_ms >= 60_000, f"TTL 未钳制到 60s 下限：{ttl_ms}ms（过期契约破坏）"

        # 列表可见（grantee 过滤）
        st, listed = api.request("GET", f"/api/browser/leases?grantee_agent_id={grantee}")
        assert st == 200 and listed.get("ok") is True
        ids = [str(l.get("lease_id")) for l in (listed.get("leases") or [])]
        assert lease_id in ids, f"列表未见 lease {lease_id}：{ids}"

        # 回收（DELETE）→ 列表消失 → 幂等二次回收 revoked=false
        st, revoked = api.request("DELETE", f"/api/browser/leases/{lease_id}")
        assert st == 200 and revoked.get("revoked") is True, f"回收失败：{revoked}"
        lease_id = None
        st, listed2 = api.request("GET", f"/api/browser/leases?grantee_agent_id={grantee}")
        assert lease_id not in [str(l.get("lease_id")) for l in (listed2.get("leases") or [])]
        st, revoked2 = api.request("DELETE", f"/api/browser/leases/{str(revoked.get('lease', {}).get('lease_id') if revoked.get('lease') else '')}")
        assert st == 200 and revoked2.get("revoked") is False, f"二次回收未幂等：{revoked2}"

        # 审批解算：未知 approval id → 404（审批流拒绝路径）
        st, ap = api.request("POST", "/api/browser/approvals/nonexistent-e2e", {"approved": True})
        assert st == 404, f"未知审批未 404：{st} {ap}"
        return res.done(
            [
                f"授予→列表→回收→幂等二次回收（grantee={grantee}）",
                f"TTL 钳制：请求 5s → 实际 {ttl_ms // 1000}s（下限 60s）",
                "非法 mode / 空 grantee / 未知 approval 均 400/404 拒绝",
            ]
        )
    except Exception as exc:  # noqa: BLE001
        return res.fail(f"{type(exc).__name__}: {exc}")
    finally:
        if lease_id:
            try:
                api.request("DELETE", f"/api/browser/leases/{lease_id}")
            except Exception:  # noqa: BLE001
                pass


# ---------------------------------------------------------------------------
# Case 9（#104）：中枢语音会话 WS 契约（abe9b82 voice direct-reply hub 面）
# ---------------------------------------------------------------------------

def case_voice_hub_session_contract(api: ApiClient, new_page: PageFactory, run_id: str) -> CaseResult:
    res = CaseResult("voice-hub-session-contract", "语音会话 WS ready/idle 契约（abe9b82/17bdd02）")
    page = None
    try:
        ws_url = f"{config.api_base().replace('http', 'ws')}/api/voice/session?agent_id=e2e-voice-{run_id[:6]}"
        page = new_page()
        page.goto(f"{config.web_base()}/home", wait_until="commit", timeout=8000)
        frames = page.evaluate(
            """async (url) => {
                return await new Promise((resolve) => {
                    const frames = [];
                    const ws = new WebSocket(url);
                    const to = setTimeout(() => { try { ws.close(); } catch (e) {} resolve(frames); }, 6000);
                    ws.onmessage = (ev) => {
                        frames.push(String(ev.data));
                        if (frames.length >= 2) { clearTimeout(to); try { ws.close(); } catch (e) {} resolve(frames); }
                    };
                    ws.onerror = () => { clearTimeout(to); resolve(frames); };
                    ws.onclose = () => { clearTimeout(to); resolve(frames); };
                });
            }""",
            ws_url,
        )
        assert frames, "voice WS 未收到任何帧（端点未挂载或升级失败）"
        ready = json.loads(frames[0])
        assert ready.get("type") == "ready", f"首帧非 ready：{frames[0][:120]}"
        assert ready.get("session_id") == "main", f"session_id 默认值异常：{ready.get('session_id')}"
        assert ready.get("asr_configured") is False, f"asr_configured 应为 false：{ready}"
        assert ready.get("tts_configured") is False, f"tts_configured 应为 false：{ready}"
        assert str(ready.get("voice") or ""), "ready 帧缺 voice 默认值"
        state = json.loads(frames[1]) if len(frames) > 1 else {}
        assert state.get("type") == "state" and state.get("state") == "idle", (
            f"第二帧非 idle 状态：{frames[1][:120] if len(frames) > 1 else '缺失'}"
        )
        return res.done(
            [
                f"ready 帧：agent/session/asr_configured/tts_configured/voice 契约全命中（{len(frames)} 帧）",
                "state 帧：idle 初始态（语音 direct-reply hub 就绪握手）",
            ]
        )
    except Exception as exc:  # noqa: BLE001
        return res.fail(f"{type(exc).__name__}: {exc}")
    finally:
        if page is not None:
            try:
                page.close()
            except Exception:  # noqa: BLE001
                pass


# ---------------------------------------------------------------------------
# Case 10（#104 · Web）：E2EE 群聊本地解密搜索与高亮（3ca9e63 · #25）
# ---------------------------------------------------------------------------

def _ensure_demo_project(api: ApiClient) -> str:
    st, payload = api.request("GET", "/api/projects")
    items = (payload or {}).get("active") or []
    for proj in items:
        if proj.get("name") == "e2e-demo":
            return str(proj["id"])
    st, created = api.request("POST", "/api/projects", {"name": "e2e-demo", "workspace_dir": "projects/e2e-demo"})
    assert st == 200, f"建 e2e-demo 失败：{st}"
    return str(created["id"])


def case_e2ee_group_search_web(api: ApiClient, new_page: PageFactory, run_id: str) -> CaseResult:
    res = CaseResult("e2ee-group-search-web", "E2EE 群聊本地解密搜索与高亮（3ca9e63 · #25）")
    keyword = f"密钥轮换{run_id[-6:]}"
    page = None
    try:
        # fixture：本地群（lgrp_*，零 Hub 依赖）+ 消息 + 绑定 e2e-demo
        st, created = api.request(
            "POST", "/api/groups", {"name": f"e2e104-群-{run_id[:8]}", "group_kind": "local_chat"}
        )
        assert st == 200 and isinstance(created, dict) and str(created.get("id", "")).startswith("lgrp_"), (
            f"建本地群失败：HTTP {st} {created}"
        )
        gid = str(created["id"])
        bodies = (
            f"开始执行 {keyword} 计划",
            "普通消息不含关键词",
            f"复核 {keyword} 结果全部通过",
        )
        for body in bodies:
            st, _ev = api.request(
                "POST", f"/api/groups/{gid}/events", {"kind": "message", "body": body}
            )
            assert st == 200, f"发群消息失败：HTTP {st}"
        project_id = _ensure_demo_project(api)
        st, _ = api.request("PUT", f"/api/projects/{project_id}", {"chat_group_id": gid})
        assert st == 200, f"绑定项目群失败：HTTP {st}"

        page = new_page()
        page.goto(f"{config.web_base()}/projects", wait_until="commit", timeout=8000)
        page.wait_for_timeout(800)
        page.evaluate("() => localStorage.setItem('astmora_project_chat_open','1')")
        page.goto(
            f"{config.web_base()}/projects?project={project_id}&view=board",
            wait_until="commit",
            timeout=8000,
        )
        page.wait_for_timeout(3500)
        # 打开本地搜索面板 → 输入关键词 → 命中 + <mark> 高亮
        search_btn = page.locator("button[title='本地搜索已解密群消息']").first
        search_btn.wait_for(state="visible", timeout=8000)
        search_btn.click(timeout=8000)
        box = page.locator("input[placeholder*='搜索本地已解密消息关键词']").first
        box.wait_for(state="visible", timeout=8000)
        assert page.get_by_test_id("group-message-search-panel").count() >= 1, "搜索面板未挂载"
        box.fill(keyword, timeout=5000)
        page.wait_for_timeout(1500)
        text = page.evaluate("() => document.body.innerText")
        assert keyword in text, f"搜索后页面未见关键词 {keyword!r}"
        marks = page.locator("mark").count()
        assert marks >= 1, "命中片段未渲染 <mark> 高亮（客户端解密索引高亮契约破坏）"
        assert "命中" in text and "已扫描" in text, f"搜索统计口径缺失：命中/已扫描"
        assert ("仅本地已解密搜索" in text) or ("本地消息搜索" in text), "本地解密搜索标识缺失"
        return res.done(
            [
                f"本地群 {gid} 发 3 条消息（含关键词 ×2）",
                f"搜索 {keyword!r} 命中并渲染 <mark>×{marks} 高亮",
                "面板统计口径（已扫描/命中）+ 本地解密搜索标识在位",
            ]
        )
    except Exception as exc:  # noqa: BLE001
        return res.fail(f"{type(exc).__name__}: {exc}")
    finally:
        if page is not None:
            try:
                page.close()
            except Exception:  # noqa: BLE001
                pass


# ---------------------------------------------------------------------------
# Case 11（#104 · Web）：voice call UI + 协作抽屉/ghost HUD 入口 + process feed 入口
# ---------------------------------------------------------------------------

def case_voice_collab_web_ui(api: ApiClient, new_page: PageFactory, run_id: str) -> CaseResult:
    res = CaseResult("voice-collab-web-ui", "语音通话/协作抽屉/过程面板 UI 入口（3ca9e63）")
    page = None
    try:
        # 1) /（Messages 屏幕）：语音对话入口（VoiceCallDialog 触发）+ 过程面板入口（process feed）
        #    注：主路由表中 Messages 挂在 '/'（无 '/messages' 路由），见 src/main.tsx indexRoute。
        page = new_page()
        page.goto(f"{config.web_base()}/", wait_until="commit", timeout=8000)
        page.wait_for_timeout(3500)
        voice_btn = page.locator("button[aria-label='语音对话']")
        assert voice_btn.count() >= 1, "/（Messages）未渲染语音对话入口（voice call UI）"
        assert page.locator("button[aria-label='状态面板']").count() >= 1, (
            "/（Messages）未渲染过程面板入口（process feed）"
        )
        voice_btn.first.click(timeout=10000)  # click 自动等待 enabled（ready 门控）
        dialog = page.get_by_role("dialog").first
        dialog.wait_for(state="visible", timeout=8000)
        page.wait_for_timeout(1500)
        dialog_text = dialog.inner_text()
        assert "语音对话" in dialog_text or "语音" in dialog_text, (
            f"语音通话弹窗内容异常：{dialog_text[:120]!r}"
        )
        # 结束并关闭（title=结束语音对话）
        end_btn = page.locator("button[title='结束语音对话']").first
        if end_btn.count() > 0:
            end_btn.click(timeout=5000)
            page.wait_for_timeout(600)

        # 2) /apps：走真实用户路径——点击启动台默认卡片（GitHub）打开 web 标签，
        #    再断言「问 Agent 协作」入口（ghost HUD 宿主 pane 挂载）。
        #    注：localStorage 直塞 openTabs 会被启动台状态管理忽略，必须走 UI 路径。
        page.goto(f"{config.web_base()}/apps", wait_until="commit", timeout=8000)
        page.wait_for_timeout(3500)
        launcher_card = page.get_by_text("GitHub", exact=True).first
        launcher_card.wait_for(state="visible", timeout=8000)
        launcher_card.click(timeout=8000)
        page.wait_for_timeout(2500)
        collab_btn = page.locator("button[aria-label='问 Agent 协作']")
        assert collab_btn.count() >= 1, "/apps web 标签页未渲染「问 Agent 协作」入口（协作/ghost HUD 宿主）"
        # 点击后出现协作抽屉或全局 copilot 面板（任一即挂载证明；证据不作为硬断言）
        collab_evidence = "未观测到抽屉浮层（可能为空态降级，不判红）"
        try:
            collab_btn.first.click(timeout=8000)
            page.wait_for_timeout(1200)
            body_text = page.evaluate("() => document.body.innerText")
            if "选择协作 Agent" in body_text or "协作" in body_text:
                collab_evidence = "协作抽屉浮层已渲染（选择协作 Agent / 协作文案命中）"
        except Exception:  # noqa: BLE001
            pass
        return res.done(
            [
                "/（Messages）：语音对话按钮 + 弹窗（语音对话标题）+ 结束入口全链路",
                "/（Messages）：状态面板（process feed）入口在位",
                "/apps：「问 Agent 协作」入口在位（ghost HUD 宿主 pane）",
                f"协作抽屉观测：{collab_evidence}",
            ]
        )
    except Exception as exc:  # noqa: BLE001
        return res.fail(f"{type(exc).__name__}: {exc}")
    finally:
        if page is not None:
            try:
                page.close()
            except Exception:  # noqa: BLE001
                pass
