#!/usr/bin/env python3
"""e2e 夜间回归失败自动提单（统一项目任务接口）。

由 systemd `astmora-e2e.service` 的 `ExecStartPost` 在主命令非 0 退出时调用：
- 读 `e2e/.reports/e2e-report.md`（最近一次运行报告）；
- 调用 `POST /api/projects/tasks` 向 dev server（:8000）提 kind=bug、source=e2e-nightly、
  标题 `[e2e 回归] <N/M 红> <UTC 日期>` 的任务，正文含逐条失败明细；
- 去重：先查询 `/api/projects/tasks`，命中未归档（open/handling/reviewing）的同日
  单则改为追加 comment，不重复提单（防噪音）；已收口单不复活。
- dev server 不在线（HTTP 连接失败）时静默退出 0（不阻塞 timer，等下次夜间重试）。

成功路径零副作用：主命令 exit 0 时 ExecStartPost 不会调用本脚本。
"""

from __future__ import annotations

import argparse
import datetime as _dt
import json
import sys
import urllib.error
import urllib.request
from pathlib import Path

E2E_ROOT = Path(__file__).resolve().parent.parent
APP_ROOT = E2E_ROOT.parent
REPORT_PATH = E2E_ROOT / ".reports" / "e2e-report.md"
DEV_API = "http://127.0.0.1:8000"
TITLE_PREFIX = "[e2e 回归]"


def http_json(method: str, path: str, body: dict | None = None) -> tuple[int, dict]:
    data = None if body is None else json.dumps(body, ensure_ascii=False).encode("utf-8")
    req = urllib.request.Request(f"{DEV_API}{path}", data=data, method=method)
    if data is not None:
        req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=15) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            return resp.status, json.loads(raw) if raw else {}
    except urllib.error.HTTPError as exc:
        raw = exc.read().decode("utf-8", errors="replace")
        try:
            return exc.code, json.loads(raw)
        except Exception:  # noqa: BLE001
            return exc.code, {"error": raw}


def dev_server_online() -> bool:
    try:
        with urllib.request.urlopen(f"{DEV_API}/health", timeout=4) as resp:
            return resp.status == 200
    except Exception:  # noqa: BLE001
        return False


def read_report_tail(limit: int = 4000) -> str:
    if not REPORT_PATH.is_file():
        return "（未找到 e2e-report.md）"
    text = REPORT_PATH.read_text(encoding="utf-8", errors="replace")
    return text[-limit:] if len(text) > limit else text


def summary_line(report: str) -> str:
    for line in report.splitlines():
        if "绿" in line and "结果" in line:
            return line.strip().strip("- ")
    return "结果未知（报告缺失）"


def find_open_regression_issues() -> list[tuple[int, str]]:
    try:
        code, payload = http_json("GET", "/api/projects/tasks?kind=bug&limit=100")
    except Exception:  # noqa: BLE001
        return []
    if code != 200:
        return []
    items = payload.get("tasks") or []
    hits = []
    for it in items:
        title = str(it.get("title") or "")
        status = str(it.get("workflow_status") or "")
        seq = int(it.get("seq") or 0)
        if seq > 0 and status in ("open", "handling", "reviewing", "review") and TITLE_PREFIX in title:
            hits.append((seq, title))
    return hits


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--exit-code", type=int, default=0)
    args = parser.parse_args()
    if args.exit_code == 0:
        return 0  # 成功：零副作用

    if not dev_server_online():
        print(
            "[e2e-filer] dev server :8000 不在线，跳过提单（等下次夜间重试）",
            file=sys.stderr,
        )
        return 0

    report = read_report_tail()
    summary = summary_line(report)
    today = _dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%d")
    title = f"{TITLE_PREFIX} {summary}（{today}）"

    # 去重：同日前缀已有未归档回归单 → 追加评论而非新提。
    for issue_seq, existing in find_open_regression_issues():
        note = f"夜间 e2e 又红了一次（{summary}）。报告尾部：\n\n{report[:2000]}"
        code, payload = http_json(
            "POST",
            f"/api/projects/tasks/{issue_seq}/relate",
            {"action": "comment", "note": note, "actor": "e2e-nightly"},
        )
        print(f"[e2e-filer] 已追加评论到 #{issue_seq}（{existing}）：HTTP {code} {payload.get('ok')}")
        return 0

    detail = (
        "## 自动提单（夜间 e2e 回归失败）\n\n"
        f"- 触发：systemd astmora-e2e.service（退出码 {args.exit_code}）\n"
        f"- 汇总：{summary}\n\n"
        "## 报告尾部\n\n```\n" + report + "\n```\n\n"
        "## 复现\n\n"
        "```bash\ncd astmora-app/clients/app && pnpm run test:e2e -- --only <失败用例名>\n```\n"
    )
    code, payload = http_json(
        "POST",
        "/api/projects/tasks",
        {
            "title": title,
            "description": detail,
            "kind": "bug",
            "project": "astmora",
            "source": "e2e-nightly",
            "handler": "proj-astmora",
        },
    )
    if code != 200 or not payload.get("ok"):
        print(f"[e2e-filer] 提单失败（HTTP {code}）：{str(payload)[:500]}", file=sys.stderr)
        return 0  # 提单失败不阻塞 timer；下次夜间重试
    print(f"[e2e-filer] 已提单：{title}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
