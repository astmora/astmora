#!/usr/bin/env python3
"""Astmora e2e 套件入口（工单 #77 · M3-E1）。

生命周期：端口探测 → 重建 fixture → 起 astmora serve（独立 --home/端口）→
跑 5 条用例 → 聚合报告 → 停服清理。

退出码契约（夜间 systemd service 依赖）：
- 0：全部绿；
- 3：存在失败用例（报告已写，OnFailure 的提单脚本据此自动建 [e2e 回归] 工单）；
- 2：环境级故障（起服失败/端口占用等，发生在写报告之前，报告未更新）；
  此码与「用例红」显式区分，提单脚本据此不把陈旧旧报告当成本次失败依据。
"""

from __future__ import annotations

import argparse
import sys
import time
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

ENV_FAULT_EXIT = 2
CASE_FAIL_EXIT = 3

from cases import ALL_CASES, CaseResult  # noqa: E402
from cases_api import ApiClient  # noqa: E402
import config  # noqa: E402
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


def _env_fault(message: str, run_id: str) -> int:
    """环境级故障收口：写生命周期文件（供 filer 溯源）→ exit 2。

    环境阶段（端口/构建/起服/健康探测）失败发生在 write_report 之前，
    e2e-report.md 仍是上一次运行的内容。不落生命周期标记的话，下游
    e2e-filer 会把旧报告（可能全绿）误当本次失败依据（#92 假红根因）。
    """
    try:
        config.REPORTS_DIR.mkdir(parents=True, exist_ok=True)
        (config.REPORTS_DIR / "last-run.txt").write_text(
            f"env_fault exit=2\nrun={run_id}\n{message}\n",
            encoding="utf-8",
        )
    except Exception:  # noqa: BLE001
        pass
    print(f"[e2e][env-fault] {message}", file=sys.stderr, flush=True)
    return ENV_FAULT_EXIT


def _report_fault(message: str, run_id: str) -> int:
    """报告阶段故障收口：落 last-run.txt（exit=2 标记）→ exit 2（#100）。

    用例已跑完（results 已定）但 write_report 抛异常（磁盘满/权限/编码）：
    旧版裸抛 ⇒ exit 1 + 无标记 + 旧报告残留，filer 判环境故障静默吞掉真红。
    现统一走 last-run.txt 标记 + exit 2，把「三无状态」收敛为「有标记的环境
    类故障」；用例级成败可从本单元 journal 的逐条 PASS/FAIL 行人工回溯。
    """
    try:
        config.REPORTS_DIR.mkdir(parents=True, exist_ok=True)
        (config.REPORTS_DIR / "last-run.txt").write_text(
            f"report_fault exit=2\nrun={run_id}\n{message}\n",
            encoding="utf-8",
        )
    except Exception:  # noqa: BLE001
        pass
    print(f"[e2e][report-fault] {message}", file=sys.stderr, flush=True)
    return ENV_FAULT_EXIT


def _empty_run(only_arg: str, run_id: str) -> int:
    """--only 过滤为空（total == 0）收口：补落 last-run.txt 标记 → exit 2（#102）。

    write_report 成功后会 unlink 上次遗留的 last-run.txt；若 total == 0 仅
    return 2 而不补落标记，下游 filer 看到「exit=2 + 报告新鲜（0/0）+
    last-run.txt 缺失」会误走 C 分支提「未知故障」噪音单。补落明确空跑标记后，
    filer 命中 B 分支只留痕不提单。
    """
    filter_desc = f"--only={only_arg!r}" if only_arg else "用例清单为空"
    message = f"空跑跳过（{filter_desc}，匹配 0 条用例，非用例红）"
    try:
        config.REPORTS_DIR.mkdir(parents=True, exist_ok=True)
        (config.REPORTS_DIR / "last-run.txt").write_text(
            f"empty_run exit={ENV_FAULT_EXIT}\nrun={run_id}\n{message}\n",
            encoding="utf-8",
        )
    except Exception:  # noqa: BLE001
        pass
    print(f"[e2e][empty-run] 没有可跑的用例（{filter_desc}）", file=sys.stderr, flush=True)
    return ENV_FAULT_EXIT


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Astmora Web e2e 回归套件")
    parser.add_argument("--keep", action="store_true", help="保留 fixture 目录与日志")
    parser.add_argument("--only", default="", help="只跑指定用例名（逗号分隔），调试用")
    args = parser.parse_args(argv)

    run_id = f"{int(time.time())}-{uuid.uuid4().hex[:6]}"
    started = time.time()

    try:
        from playwright.sync_api import sync_playwright
    except Exception as exc:  # noqa: BLE001
        return _env_fault(f"playwright 导入失败：{exc}", run_id)

    try:
        ensure_ports_free()
    except SystemExit as exc:
        return _env_fault(str(exc), run_id)
    try:
        binary = ensure_server_binary()
    except SystemExit as exc:
        return _env_fault(str(exc), run_id)
    try:
        prepare_fixture()
        proc = start_server(binary)
    except SystemExit as exc:
        return _env_fault(str(exc), run_id)
    results: list[CaseResult] = []

    try:
        try:
            wait_healthy(proc)
        except SystemExit as exc:
            return _env_fault(str(exc), run_id)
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
    passed = sum(1 for r in results if r.ok)
    total = len(results)
    # 报告写入失败必须收口为有标记的 exit 2（#100），不得裸抛 exit 1：
    # 否则 filer 无从区分「真红 + 报告写失败」与「环境故障」。
    try:
        report = write_report(results, run_id, duration)
    except Exception as exc:  # noqa: BLE001
        return _report_fault(
            f"write_report 失败：{type(exc).__name__}: {exc}（用例结果 {passed}/{total} 绿，"
            f"报告未写，e2e-report.md 为上次运行产物）",
            run_id,
        )
    print(f"[e2e] 结果 {passed}/{total} 绿，报告：{report}")

    if total == 0:
        return _empty_run(args.only, run_id)
    if passed < total:
        return CASE_FAIL_EXIT
    return 0


if __name__ == "__main__":
    sys.exit(main())
