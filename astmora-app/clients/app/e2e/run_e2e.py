#!/usr/bin/env python3
"""Astmora e2e 套件入口（工单 #77 · M3-E1）。

生命周期：端口探测 → 重建 fixture → 起 astmora serve（独立 --home/端口）→
跑 5 条用例 → 聚合报告 → 停服清理。

退出码契约（夜间 systemd service 依赖）：
- 0：全部绿；
- 3：存在失败用例（ExecStartPost 的提单脚本据此自动建 [e2e 回归] 工单）；
- 其他：环境级故障（起服失败/端口占用等，同样非 0）。
"""

from __future__ import annotations

import argparse
import sys
import time
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from cases import ALL_CASES, CaseResult  # noqa: E402
from cases_api import ApiClient  # noqa: E402
from config import api_base, web_base  # noqa: E402
from report import write_report  # noqa: E402
from server_proc import (  # noqa: E402
    cleanup_fixture,
    ensure_ports_free,
    ensure_server_binary,
    prepare_fixture,
    start_server,
    stop_server,
    wait_healthy,
)


def main() -> int:
    parser = argparse.ArgumentParser(description="Astmora Web e2e 回归套件")
    parser.add_argument("--keep", action="store_true", help="保留 fixture 目录与日志")
    parser.add_argument("--only", default="", help="只跑指定用例名（逗号分隔），调试用")
    args = parser.parse_args()

    run_id = f"{int(time.time())}-{uuid.uuid4().hex[:6]}"
    started = time.time()

    from playwright.sync_api import sync_playwright

    ensure_ports_free()
    binary = ensure_server_binary()
    prepare_fixture()
    proc = start_server(binary)
    results: list[CaseResult] = []

    try:
        wait_healthy(proc)
        print(f"[e2e] server 就绪：API {api_base()} / Web {web_base()}", flush=True)
        api = ApiClient()

        only = {n.strip() for n in args.only.split(",") if n.strip()}

        with sync_playwright() as p:
            launch_kwargs: dict = {"args": ["--no-sandbox"]}
            try:
                browser = p.chromium.launch(**launch_kwargs)
            except Exception:
                # Playwright 自带 headless shell 未安装时回退系统 chromium。
                launch_kwargs["executable_path"] = "/usr/bin/chromium"
                browser = p.chromium.launch(**launch_kwargs)

            def new_page():
                ctx = browser.new_context(viewport={"width": 1440, "height": 900})
                return ctx.new_page()

            try:
                for name, fn in ALL_CASES:
                    if only and name not in only:
                        continue
                    case_start = time.time()
                    print(f"[e2e] ▶ {name} ...", flush=True)
                    try:
                        res = fn(api, new_page, run_id)
                    except Exception as exc:  # noqa: BLE001
                        res = CaseResult(name, name)
                        res.fail(f"{type(exc).__name__}: {exc}")
                    res.duration_s = time.time() - case_start
                    results.append(res)
                    mark = "PASS" if res.ok else "FAIL"
                    print(f"[e2e] {mark} {name}（{res.duration_s:.1f}s）", flush=True)
            finally:
                browser.close()
    finally:
        stop_server(proc)
        cleanup_fixture(keep=args.keep)

    duration = time.time() - started
    report = write_report(results, run_id, duration)
    passed = sum(1 for r in results if r.ok)
    total = len(results)
    print(f"[e2e] 结果 {passed}/{total} 绿，报告：{report}")

    if total == 0:
        print("[e2e] 没有可跑的用例（--only 过滤为空？）")
        return 2
    if passed < total:
        return 3
    return 0


if __name__ == "__main__":
    sys.exit(main())
