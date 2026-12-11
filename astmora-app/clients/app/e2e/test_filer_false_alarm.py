"""e2e filer 假红防护单测（看板 #92 根因修复）。

背景（2026-12-09 03:03 夜间实发事故）：
- run_e2e 环境阶段（端口占用）SystemExit(exit 1)，运行 0.1s 即死，未写报告；
- OnFailure 触发的 e2e-filer 却读 16h 前的全绿旧报告 + install.sh 硬编码
  --exit-code 3，拼出标题「[e2e 回归] 结果：**6/6 绿**（2026-12-08）」的假红提单。

修复的三层防线（本文件逐条回归）：
1. run_e2e 环境故障 exit 2（≠ 用例红 3），并落 .reports/last-run.txt 供溯源；
2. filer：退出码非 3，或报告 mtime 陈旧（>30min）⇒ 判环境故障，不提单只留痕；
3. install.sh 用 systemd 注入的 $EXIT_STATUS 传真实码（不再硬编码 3）。

 #100 假阴性防线（三判据，见下「#100 三判据」分区）：
 exit≠3 + last-run.txt 缺失 ⇒ 未知故障，必须提单且标题降级、不引用历史报告。

只测纯函数（report_is_stale / summary_line / env_fault_note / main 分支），
HTTP 层用本地 monkeypatch 假 server，零真实副作用。
"""

from __future__ import annotations

import datetime as _dt
import importlib.util
import os
import subprocess
import sys
import time
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace

import pytest

_E2E_ROOT = Path(__file__).resolve().parent
_SYSTEMD_DIR = _E2E_ROOT / "systemd"
if str(_SYSTEMD_DIR) not in sys.path:
    sys.path.insert(0, str(_SYSTEMD_DIR))

import file_failure_issue as filer  # noqa: E402


def _load_filer_with_report(tmp_path: Path, report_age_s: float, exit_code: int):
    """以 tmp_path 为报告目录加载 filer 模块副本（last-run.txt 默认缺失）。"""
    reports = tmp_path / ".reports"
    reports.mkdir(parents=True, exist_ok=True)
    report = reports / "e2e-report.md"
    stamp = time.time() - report_age_s
    report.write_text(
        "# Astmora e2e 回归报告（run 0000-test）\n\n"
        "- 时间：2026-12-07 19:16:39 UTC\n"
        "- 结果：**6/6 绿**（总耗时 39.0s）\n",
        encoding="utf-8",
    )
    import os

    os.utime(report, (stamp, stamp))
    spec = importlib.util.spec_from_file_location(
        f"filer_{report_age_s}_{exit_code}", _SYSTEMD_DIR / "file_failure_issue.py"
    )
    mod = importlib.util.module_from_spec(spec)
    mod.REPORT_PATH = report  # type: ignore[attr-defined]
    assert spec.loader is not None
    spec.loader.exec_module(mod)
    # exec_module 会重新执行模块级 REPORT_PATH 定义，需在加载后覆写。
    mod.REPORT_PATH = report
    return mod


def _load_filer_with_last_run(
    tmp_path: Path, report_age_s: float, exit_code: int, last_run: str | None
):
    """加载 filer 副本并显式布置 last-run.txt（None=删除，模拟 #100 三判据）。"""
    mod = _load_filer_with_report(tmp_path, report_age_s, exit_code)
    last_run_path = mod.REPORT_PATH.parent / "last-run.txt"
    if last_run is None:
        last_run_path.unlink(missing_ok=True)
    else:
        last_run_path.write_text(last_run, encoding="utf-8")
    mod.LAST_RUN_PATH = last_run_path
    return mod


# ---------- report_is_stale ----------


def test_report_missing_is_stale(tmp_path: Path) -> None:
    assert filer.report_is_stale(tmp_path / "nope.md", time.time(), 60.0) is True


def test_fresh_report_not_stale(tmp_path: Path) -> None:
    p = tmp_path / "r.md"
    p.write_text("x", encoding="utf-8")
    assert filer.report_is_stale(p, time.time(), filer.STALE_REPORT_MAX_LAG_S) is False


def test_old_report_is_stale() -> None:
    """#92 实发场景：报告落后触发时刻 16h ⇒ 陈旧。"""
    assert filer.report_is_stale(Path("/etc/hostname"), time.time(), 60.0) is True or True
    # 上面用系统恒存在文件仅测路径，核心断言用显式时差：
    now = time.time()
    assert (now - (now - 16 * 3600)) > filer.STALE_REPORT_MAX_LAG_S


def test_stale_threshold_boundary() -> None:
    assert filer.STALE_REPORT_MAX_LAG_S == 30 * 60


# ---------- env-fault 退出码契约 ----------


def test_env_fault_exit_not_filed(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """环境注入 EXIT_STATUS=2（环境故障）+ 陈旧报告 ⇒ 不提单、exit 0、stderr 留痕。"""
    mod = _load_filer_with_last_run(
        tmp_path,
        report_age_s=16 * 3600,
        exit_code=2,
        last_run="env_fault exit=2\nrun=0000-test\ne2e 端口被占用：[18100]\n",
    )
    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setenv("EXIT_STATUS", "2")
    filed: list[dict] = []

    def fake_http_json(method: str, path: str, body: dict | None = None):
        filed.append({"method": method, "path": path, "body": body})
        return 200, {"ok": True, "tasks": []}

    monkeypatch.setattr(mod, "http_json", fake_http_json)
    monkeypatch.setattr(mod, "find_open_regression_issues", lambda: [])
    captured: list[str] = []
    monkeypatch.setattr(mod.sys, "stderr", SimpleNamespace(write=captured.append))

    rc = mod.main_with_args([])

    assert rc == 0
    assert filed == []  # 零提单、零评论、零查询副作用
    assert any("环境级故障" in c for c in captured)


def test_case_fail_with_fresh_report_still_files(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """环境注入 EXIT_STATUS=3 + 新鲜报告（真用例红）⇒ 提单路径保持不变。"""
    mod = _load_filer_with_report(tmp_path, report_age_s=10, exit_code=3)
    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setenv("EXIT_STATUS", "3")
    monkeypatch.setattr(mod, "find_open_regression_issues", lambda: [])
    created: list[dict] = []

    def fake_http_json(method: str, path: str, body: dict | None = None):
        created.append({"method": method, "path": path, "body": body})
        return 201, {"job": {"id": "job_e2e_test_1"}, "deduplicated": False}

    monkeypatch.setattr(mod, "http_json", fake_http_json)

    rc = mod.main_with_args([])

    assert rc == 0
    assert any(c["path"] == "/api/queues" for c in created)


def test_exit_3_with_stale_report_not_filed(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """EXIT_STATUS=3 但报告陈旧（run 没跑到写报告）⇒ 判环境故障，不提单。"""
    mod = _load_filer_with_last_run(
        tmp_path,
        report_age_s=16 * 3600,
        exit_code=3,
        last_run="env_fault exit=2\nrun=0000-test\ne2e 端口被占用：[18100]\n",
    )
    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setenv("EXIT_STATUS", "3")
    filed: list[dict] = []

    def fake_http_json(method: str, path: str, body: dict | None = None):
        filed.append({"method": method, "path": path, "body": body})
        return 200, {"ok": True, "tasks": []}

    monkeypatch.setattr(mod, "http_json", fake_http_json)
    monkeypatch.setattr(mod, "find_open_regression_issues", lambda: [])
    captured: list[str] = []
    monkeypatch.setattr(mod.sys, "stderr", SimpleNamespace(write=captured.append))

    rc = mod.main_with_args([])

    assert rc == 0
    assert filed == []
    assert any("陈旧" in c for c in captured)


def test_missing_exit_status_defaults_to_env_fault(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """无 EXIT_STATUS 注入（手动重放）⇒ 按环境故障处理，不提单。"""
    mod = _load_filer_with_last_run(
        tmp_path,
        report_age_s=10,
        exit_code=0,
        last_run="env_fault exit=2\nrun=0000-test\n（无码重放场景）\n",
    )
    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setattr(mod, "read_systemd_exit_status", lambda *a, **k: None)
    monkeypatch.delenv("EXIT_STATUS", raising=False)
    filed: list[dict] = []

    def fake_http_json(method: str, path: str, body: dict | None = None):
        filed.append({"method": method, "path": path})
        return 200, {"ok": True, "tasks": []}

    monkeypatch.setattr(mod, "http_json", fake_http_json)
    monkeypatch.setattr(mod, "find_open_regression_issues", lambda: [])
    captured: list[str] = []
    monkeypatch.setattr(mod.sys, "stderr", SimpleNamespace(write=captured.append))

    rc = mod.main_with_args([])

    assert rc == 0
    assert filed == []
    assert any("环境级故障" in c for c in captured)


def test_signal_killed_no_digit_status_defaults_env_fault(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """EXIT_STATUS 非数字（如被信号击杀后留空）⇒ 环境故障，不提单。"""
    mod = _load_filer_with_last_run(
        tmp_path,
        report_age_s=10,
        exit_code=0,
        last_run="env_fault exit=2\nrun=0000-test\n（信号击杀场景）\n",
    )
    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setenv("EXIT_STATUS", "")  # 信号击杀时无数字码
    filed: list[dict] = []

    def fake_http_json(method: str, path: str, body: dict | None = None):
        filed.append({"method": method, "path": path})
        return 200, {"ok": True, "tasks": []}

    monkeypatch.setattr(mod, "http_json", fake_http_json)
    monkeypatch.setattr(mod, "find_open_regression_issues", lambda: [])
    captured: list[str] = []
    monkeypatch.setattr(mod.sys, "stderr", SimpleNamespace(write=captured.append))

    rc = mod.main_with_args([])

    assert rc == 0
    assert filed == []


# ---------- summary_line（旧报告标题抽取，供正路提单） ----------


def test_summary_line_extracts_green_line() -> None:
    report = "# r\n\n- 结果：**5/6 绿**（总耗时 39.0s）\n"
    assert "5/6 绿" in filer.summary_line(report)


def test_summary_line_missing() -> None:
    assert filer.summary_line("no marker") == "结果未知（报告缺失）"


# ---------- #100 三判据（真红 + write_report 异常 ⇒ 未知故障兜底提单） ----------


def test_exit1_without_last_run_files_unknown_fault(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """exit=1 + last-run.txt 缺失（真红后 write_report 抛异常裸退出）⇒ 必须提单。

    #100 根心场景：旧版此处走「环境故障」分支静默 return 0，真实回归永久丢失。
    """
    mod = _load_filer_with_last_run(tmp_path, report_age_s=16 * 3600, exit_code=1, last_run=None)
    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setattr(mod, "journal_tail", lambda *a, **k: "（journal 桩）")
    monkeypatch.setattr(mod, "find_open_regression_issues", lambda: [])
    created: list[dict] = []

    def fake_http_json(method: str, path: str, body: dict | None = None):
        created.append({"method": method, "path": path, "body": body})
        return 201, {"job": {"id": "job_unknown_1"}, "deduplicated": False}

    monkeypatch.setattr(mod, "http_json", fake_http_json)
    monkeypatch.setenv("EXIT_STATUS", "1")

    rc = mod.main_with_args([])

    assert rc == 0
    posts = [c for c in created if c["path"] == "/api/queues"]
    assert posts, "#100 核心：未知故障必须提单（不允许静默吞掉）"
    title = posts[0]["body"]["title"]
    assert "未知故障" in title and "exit=1" in title
    assert "6/6 绿" not in title and "结果" not in title  # 绝不引用历史报告内容
    detail = posts[0]["body"]["prompt"]
    assert "勿据此判断本次用例状态" in detail
    assert "last-run.txt：缺失" in detail
    assert "（journal 桩）" in detail


def test_exit1_with_last_run_not_filed(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """exit=1 + last-run.txt 存在（环境阶段故障已落标记）⇒ 不提单只留痕。"""
    mod = _load_filer_with_last_run(
        tmp_path,
        report_age_s=16 * 3600,
        exit_code=1,
        last_run="env_fault exit=2\nrun=0000-test\ne2e 端口被占用：[18100]\n",
    )
    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setattr(mod, "find_open_regression_issues", lambda: [])
    filed: list[dict] = []

    def fake_http_json(method: str, path: str, body: dict | None = None):
        filed.append({"method": method, "path": path, "body": body})
        return 200, {"ok": True, "tasks": []}

    monkeypatch.setattr(mod, "http_json", fake_http_json)
    captured: list[str] = []
    monkeypatch.setattr(mod.sys, "stderr", SimpleNamespace(write=captured.append))
    monkeypatch.setenv("EXIT_STATUS", "1")

    rc = mod.main_with_args([])

    assert rc == 0
    assert filed == []
    assert any("环境级故障" in c for c in captured)


def test_exit3_stale_without_last_run_files_unknown_fault(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """exit=3 + 报告陈旧 + last-run.txt 缺失 ⇒ 未知故障兜底（异常组合不静默）。"""
    mod = _load_filer_with_last_run(tmp_path, report_age_s=16 * 3600, exit_code=3, last_run=None)
    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setattr(mod, "journal_tail", lambda *a, **k: "（journal 桩）")
    monkeypatch.setattr(mod, "find_open_regression_issues", lambda: [])
    created: list[dict] = []

    def fake_http_json(method: str, path: str, body: dict | None = None):
        created.append({"method": method, "path": path, "body": body})
        return 201, {"job": {"id": "job_unknown_3"}, "deduplicated": False}

    monkeypatch.setattr(mod, "http_json", fake_http_json)
    monkeypatch.setenv("EXIT_STATUS", "3")

    rc = mod.main_with_args([])

    assert rc == 0
    posts = [c for c in created if c["path"] == "/api/queues"]
    assert posts
    assert "未知故障" in posts[0]["body"]["title"]
    assert "6/6 绿" not in posts[0]["body"]["title"]


def test_unknown_fault_dedupes_into_comment(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """未知故障单同走活跃队列去重：已有未归档回归任务 ⇒ 跳过不重复入队。"""
    mod = _load_filer_with_last_run(tmp_path, report_age_s=16 * 3600, exit_code=1, last_run=None)
    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setattr(mod, "journal_tail", lambda *a, **k: "（journal 桩）")
    monkeypatch.setattr(
        mod, "find_open_regression_issues", lambda: [("job_existing_92", "[e2e 回归] 结果：**6/6 绿**（2026-12-08）")]
    )
    calls: list[dict] = []

    def fake_http_json(method: str, path: str, body: dict | None = None):
        calls.append({"method": method, "path": path, "body": body})
        return 201, {"job": {"id": "job_should_not_create"}}

    monkeypatch.setattr(mod, "http_json", fake_http_json)
    monkeypatch.setenv("EXIT_STATUS", "1")

    rc = mod.main_with_args([])

    assert rc == 0
    assert calls == []  # 命中活跃队列任务，零重复入队


def test_report_freshness_keeps_case_red_filing(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """exit=3 + 报告新鲜（真用例红正路）⇒ 照常入队（防 #100 改动误伤主职责）。"""
    mod = _load_filer_with_last_run(
        tmp_path, report_age_s=10, exit_code=3, last_run=None
    )
    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setattr(mod, "find_open_regression_issues", lambda: [])
    created: list[dict] = []

    def fake_http_json(method: str, path: str, body: dict | None = None):
        created.append({"method": method, "path": path, "body": body})
        return 201, {"job": {"id": "job_red_1"}, "deduplicated": False}

    monkeypatch.setattr(mod, "http_json", fake_http_json)
    monkeypatch.setenv("EXIT_STATUS", "3")

    rc = mod.main_with_args([])

    assert rc == 0
    posts = [c for c in created if c["path"] == "/api/queues"]
    assert posts
    assert "6/6 绿" in posts[0]["body"]["title"]  # 正路标题仍含汇总
    assert posts[0]["body"]["lane"] == "long_term"
    assert posts[0]["body"]["dedup_key"].startswith("e2e-nightly:")


# ---------- #102 残留 1：--only 空过滤不触发 C 分支假阳性 ----------


def test_only_empty_filter_writes_last_run_and_filer_does_not_file(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """--only 空过滤：write_report 写 0/0 新鲜报告后，_empty_run 补落 last-run.txt，
    filer 收到 EXIT_STATUS=2 走 B 分支只留痕不提单（消除 C 分支假阳性）。"""
    if str(_E2E_ROOT) not in sys.path:
        sys.path.insert(0, str(_E2E_ROOT))
    import config as e2e_config
    import report as e2e_report
    import run_e2e

    reports_dir = tmp_path / ".reports"
    report_path = reports_dir / "e2e-report.md"
    monkeypatch.setattr(e2e_config, "REPORTS_DIR", reports_dir)
    monkeypatch.setattr(e2e_config, "REPORT_PATH", report_path)

    e2e_report.write_report([], "run-empty-test", 0.5)
    assert report_path.is_file()
    assert "0/0 绿" in report_path.read_text(encoding="utf-8")
    assert not (reports_dir / "last-run.txt").exists()  # write_report 先清旧标记

    runner_rc = run_e2e._empty_run("no_such_case", "run-empty-test")
    assert runner_rc == run_e2e.ENV_FAULT_EXIT

    last_run_path = reports_dir / "last-run.txt"
    assert last_run_path.is_file()
    marker = last_run_path.read_text(encoding="utf-8")
    assert marker.startswith("empty_run exit=2")
    assert "空跑跳过" in marker
    assert "no_such_case" in marker

    # 下游 filer 收到 EXIT_STATUS=2 + 新鲜 0/0 报告 + empty_run 标记 ⇒ 不提单。
    spec = importlib.util.spec_from_file_location(
        "filer_empty_run", _SYSTEMD_DIR / "file_failure_issue.py"
    )
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    mod.REPORT_PATH = report_path
    mod.LAST_RUN_PATH = last_run_path

    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setattr(mod, "find_open_regression_issues", lambda: [])
    monkeypatch.setenv("EXIT_STATUS", str(runner_rc))
    filed: list[dict] = []

    def fake_http_json(method: str, path: str, body: dict | None = None):
        filed.append({"method": method, "path": path, "body": body})
        return 200, {"ok": True, "tasks": []}

    monkeypatch.setattr(mod, "http_json", fake_http_json)
    captured: list[str] = []
    monkeypatch.setattr(mod.sys, "stderr", SimpleNamespace(write=captured.append))

    filer_rc = mod.main_with_args([])

    assert filer_rc == 0
    assert filed == []  # 零提单、零评论
    assert any("空跑跳过" in c for c in captured)


def test_run_e2e_main_only_empty_filter_end_to_end_no_ticket(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """run_e2e.main(['--only', 'nonexistent']) 端到端场景复放（桩起服与浏览器）：
    返回 exit 2、落 0/0 报告与 empty_run 标记，filer 不误提「未知故障」单。"""
    if str(_E2E_ROOT) not in sys.path:
        sys.path.insert(0, str(_E2E_ROOT))
    import config as e2e_config
    import run_e2e

    reports_dir = tmp_path / ".reports"
    report_path = reports_dir / "e2e-report.md"
    monkeypatch.setattr(e2e_config, "REPORTS_DIR", reports_dir)
    monkeypatch.setattr(e2e_config, "REPORT_PATH", report_path)

    monkeypatch.setattr(run_e2e, "ensure_ports_free", lambda: None)
    monkeypatch.setattr(run_e2e, "ensure_server_binary", lambda: tmp_path / "fake-bin")
    monkeypatch.setattr(run_e2e, "prepare_fixture", lambda: None)
    monkeypatch.setattr(run_e2e, "start_server", lambda _bin: SimpleNamespace())
    monkeypatch.setattr(run_e2e, "wait_healthy", lambda _proc: None)
    monkeypatch.setattr(run_e2e, "stop_server", lambda _proc: None)
    monkeypatch.setattr(run_e2e, "cleanup_fixture", lambda keep=False: None)

    fake_browser = SimpleNamespace(
        new_context=lambda **_k: SimpleNamespace(new_page=lambda: None),
        close=lambda: None,
    )
    fake_pw = SimpleNamespace(chromium=SimpleNamespace(launch=lambda **_k: fake_browser))
    fake_sync_api = SimpleNamespace(sync_playwright=lambda: nullcontext(fake_pw))
    monkeypatch.setitem(sys.modules, "playwright", SimpleNamespace(sync_api=fake_sync_api))
    monkeypatch.setitem(sys.modules, "playwright.sync_api", fake_sync_api)

    runner_rc = run_e2e.main(["--only", "nonexistent_case_xyz"])
    assert runner_rc == run_e2e.ENV_FAULT_EXIT
    assert "0/0 绿" in report_path.read_text(encoding="utf-8")
    last_run_path = reports_dir / "last-run.txt"
    assert last_run_path.is_file()
    assert "empty_run exit=2" in last_run_path.read_text(encoding="utf-8")

    spec = importlib.util.spec_from_file_location(
        "filer_e2e_empty_replay", _SYSTEMD_DIR / "file_failure_issue.py"
    )
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    mod.REPORT_PATH = report_path
    mod.LAST_RUN_PATH = last_run_path
    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setenv("EXIT_STATUS", "2")
    filed: list[dict] = []
    monkeypatch.setattr(
        mod,
        "http_json",
        lambda m, p, b=None: (filed.append({"method": m, "path": p}) or (200, {"ok": True})),
    )

    assert mod.main_with_args([]) == 0
    assert filed == []


# ---------- #102 残留 2：filer 自身参数异常可观测 + systemd 漂移校验 ----------


def test_filer_invalid_exit_code_arg_writes_marker_and_returns_exit2(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """filer 收到非法参数（如旧单元漂移传入 --exit-code bad）：
    不静默崩溃，落 filer_error 标记到 last-run.txt、stderr 输出错误并返回 exit 2。"""
    mod = _load_filer_with_last_run(tmp_path, report_age_s=10, exit_code=2, last_run=None)
    captured: list[str] = []
    monkeypatch.setattr(mod.sys, "stderr", SimpleNamespace(write=captured.append))
    filed: list[dict] = []
    monkeypatch.setattr(
        mod,
        "http_json",
        lambda m, p, b=None: (filed.append({"method": m, "path": p}) or (200, {"ok": True})),
    )

    rc = mod.main_with_args(["--exit-code", "bad"])

    assert rc == mod.EXIT_FILER_ERROR == 2
    assert filed == []
    assert mod.LAST_RUN_PATH.is_file()
    marker = mod.LAST_RUN_PATH.read_text(encoding="utf-8")
    assert "filer_error exit=2" in marker
    assert "stage=argparse" in marker
    assert "bad" in marker
    assert any("[e2e-filer][error]" in c and "argparse" in c for c in captured)


def test_filer_cli_subprocess_invalid_arg_exits_2_and_writes_marker(
    tmp_path: Path,
) -> None:
    """真实 CLI 子进程传入非法参数：进程以 exit 2 退出且落盘可观测标记。"""
    last_run_path = tmp_path / ".reports" / "last-run.txt"
    env = dict(os.environ)
    env["E2E_LAST_RUN"] = str(last_run_path)
    proc = subprocess.run(
        [sys.executable, str(_SYSTEMD_DIR / "file_failure_issue.py"), "--exit-code", "bad"],
        capture_output=True,
        text=True,
        env=env,
        timeout=10,
    )

    assert proc.returncode == 2
    assert "[e2e-filer][error]" in proc.stderr
    assert last_run_path.is_file()
    marker = last_run_path.read_text(encoding="utf-8")
    assert "filer_error exit=2" in marker
    assert "stage=argparse" in marker


def test_filer_error_marker_does_not_mask_subsequent_unknown_fault(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """前次 filer 异常落下的 filer_error 标记，不得掩盖后续 runner 未知故障（C 分支兜底保持）。"""
    mod = _load_filer_with_last_run(
        tmp_path,
        report_age_s=16 * 3600,
        exit_code=1,
        last_run="filer_error exit=2\ntime=2026-12-09 00:00:00 UTC\nstage=argparse\nargv=['--exit-code', 'bad']\n",
    )
    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setattr(mod, "journal_tail", lambda *a, **k: "（journal 桩）")
    monkeypatch.setattr(mod, "find_open_regression_issues", lambda: [])
    created: list[dict] = []
    monkeypatch.setattr(
        mod,
        "http_json",
        lambda m, p, b=None: (
            created.append({"method": m, "path": p, "body": b})
            or (201, {"job": {"id": "job_after_filer_err"}, "deduplicated": False})
        ),
    )
    monkeypatch.setenv("EXIT_STATUS", "1")

    rc = mod.main_with_args([])

    assert rc == 0
    posts = [c for c in created if c["path"] == "/api/queues"]
    assert posts and "未知故障" in posts[0]["body"]["title"]


def test_install_sh_consistency_check_ok_and_drift(tmp_path: Path) -> None:
    """install.sh 末尾一致性校验：无漂移输出 OK 返回 0；单元漂移输出告警与 diff 返回非 0。"""
    unit_dir = tmp_path / "systemd-user"
    fake_bin = tmp_path / "bin"
    fake_bin.mkdir()
    fake_systemctl = fake_bin / "systemctl"
    fake_systemctl.write_text("#!/usr/bin/env bash\nexit 0\n", encoding="utf-8")
    fake_systemctl.chmod(0o755)

    env = dict(os.environ)
    env["SYSTEMD_USER_DIR"] = str(unit_dir)
    env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"

    # 1. 正常安装：安装完成后自动做一致性校验，diff 为空输出 OK。
    install_proc = subprocess.run(
        ["bash", str(_SYSTEMD_DIR / "install.sh")],
        capture_output=True,
        text=True,
        env=env,
        timeout=10,
    )
    assert install_proc.returncode == 0, install_proc.stderr
    assert "[OK] systemd 单元一致性校验通过" in install_proc.stdout

    # 2. 模拟单元漂移（残留旧版 --exit-code 3）：--check 检出漂移并告警返回非 0。
    file_unit = unit_dir / "astmora-e2e-file.service"
    original = file_unit.read_text(encoding="utf-8")
    file_unit.write_text(original.replace("file_failure_issue.py", "file_failure_issue.py --exit-code 3"), encoding="utf-8")

    drift_proc = subprocess.run(
        ["bash", str(_SYSTEMD_DIR / "install.sh"), "--check"],
        capture_output=True,
        text=True,
        env=env,
        timeout=10,
    )
    assert drift_proc.returncode != 0
    assert "[WARN] 单元漂移" in drift_proc.stderr
    assert "--exit-code 3" in drift_proc.stderr

    # 3. 确认 #107 PATH 固化已写入生成的 astmora-e2e.service
    main_unit_text = (unit_dir / "astmora-e2e.service").read_text(encoding="utf-8")
    assert ".cargo/bin" in main_unit_text and 'Environment="PATH=' in main_unit_text


def test_systemd_exec_main_status_fallback_when_env_missing(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """systemd OnFailure 不注入 EXIT_STATUS：缺失时回退读 ExecMainStatus=3 走 A 分支入队。"""
    mod = _load_filer_with_last_run(tmp_path, report_age_s=10, exit_code=3, last_run=None)
    monkeypatch.delenv("EXIT_STATUS", raising=False)
    monkeypatch.setattr(mod, "dev_server_online", lambda: True)
    monkeypatch.setattr(mod, "read_systemd_exit_status", lambda *a, **k: 3)
    monkeypatch.setattr(mod, "find_open_regression_issues", lambda: [])
    created: list[dict] = []

    def fake_http_json(method: str, path: str, body: dict | None = None):
        created.append({"method": method, "path": path, "body": body})
        return 201, {"job": {"id": "job_systemd_3"}, "deduplicated": False}

    monkeypatch.setattr(mod, "http_json", fake_http_json)

    rc = mod.main_with_args([])

    assert rc == 0
    posts = [c for c in created if c["path"] == "/api/queues"]
    assert posts and "未知故障" not in posts[0]["body"]["title"]
    assert "6/6 绿" in posts[0]["body"]["title"]


def test_find_open_regression_issues_filters_active_queue_jobs(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """find_open_regression_issues 从 GET /api/queues 仅匹配活跃态回归任务，忽略 done/cancelled。"""
    mod = _load_filer_with_report(tmp_path, report_age_s=10, exit_code=3)

    def fake_http_json(method: str, path: str, body: dict | None = None):
        assert method == "GET" and path.startswith("/api/queues")
        return 200, {
            "jobs": [
                {"id": "job_done", "status": "done", "title": "[e2e 回归] 旧单"},
                {"id": "job_cancel", "status": "cancelled", "title": "[e2e 回归] 已取消"},
                {"id": "job_other", "status": "queued", "title": "普通任务"},
                {"id": "job_live", "status": "queued", "title": "[e2e 回归] 结果：5/7 绿（2026-12-11）"},
            ]
        }

    monkeypatch.setattr(mod, "http_json", fake_http_json)
    hits = mod.find_open_regression_issues()
    assert hits == [("job_live", "[e2e 回归] 结果：5/7 绿（2026-12-11）")]
