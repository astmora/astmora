#!/usr/bin/env python3
"""e2e 夜间回归失败自动入队告警（统一 3-lane 队列 `/api/queues`）。

由 systemd `astmora-e2e.service` 的 `OnFailure` 在主命令非 0 退出时调用：
- 读 `e2e/.reports/e2e-report.md`（最近一次运行报告）；
- 退出码解析顺序：CLI `--exit-code` → 环境变量 `$EXIT_STATUS` →
  `systemctl --user show -p ExecMainStatus --value astmora-e2e.service`
  （修复 systemd `OnFailure=` 独立单元不注入 `$EXIT_STATUS` 导致 exit=3 误判为 2 的漂移）；
- 调用 `POST /api/queues` 向 dev server（:8000）入队（默认 `long_term` 泳道，避免夜间
  施工期强拉并发写，带 `dedup_key = e2e-nightly:<UTC 日期>` 24h 服务端原生去重），
  标题 `[e2e 回归] <N/M 绿>（<UTC 日期>）`，正文含逐条失败明细；
- 客户端亦先查 `GET /api/queues?limit=100`，命中活跃（queued/running/verifying/suspended/blocked）
  同前缀任务则只留痕不重复刷单；
- dev server 不在线（HTTP 连接失败）时静默退出 0（不阻塞 timer，等下次夜间重试）。

退出码分级（#92 假红修复 + #100 假阴性修复，三判据）：
- exit 0：成功，OnFailure 不会触发本脚本；
- exit 3 + 报告新鲜（mtime 距触发 ≤30min）：用例红，提单（本脚本主职责）；
- exit≠3 + last-run.txt 存在：真环境阶段故障（runner 已落生命周期标记）——
  **不提单**，只在本单元日志留痕；
- exit≠3（或 exit=3 但报告陈旧）+ last-run.txt 缺失：**未知故障，必须提单**
  （如真红后 write_report 抛异常裸 exit 1——旧版判环境故障静默吞掉真实回归）。
  标题降级为「[e2e 回归] 未知故障（exit=<码>，报告不可用）」，正文明确
  报告为历史产物勿据此判断，附 journal 尾部；同日前缀去重防刷单。
"""

from __future__ import annotations

import argparse
import datetime as _dt
import json
import os
import subprocess
import sys
import urllib.error
import urllib.request
from pathlib import Path

E2E_ROOT = Path(__file__).resolve().parent.parent
APP_ROOT = E2E_ROOT.parent
REPORT_PATH = E2E_ROOT / ".reports" / "e2e-report.md"
LAST_RUN_PATH = (
    Path(os.environ["E2E_LAST_RUN"])
    if os.environ.get("E2E_LAST_RUN")
    else E2E_ROOT / ".reports" / "last-run.txt"
)
JOURNAL_UNIT = "astmora-e2e.service"
JOURNAL_TAIL_LINES = 40
DEV_API = "http://127.0.0.1:8000"
TITLE_PREFIX = "[e2e 回归]"

# 退出码契约（run_e2e.py / filer 自身异常）：
EXIT_OK = 0
EXIT_ENV_FAULT = 2
EXIT_CASE_FAIL = 3
EXIT_FILER_ERROR = 2

# 退出码传递说明：systemd 的 $EXIT_STATUS 仅注入 ExecStopPost=，不注入 OnFailure= 独立单元。
# 因此优先读显式环境变量 EXIT_STATUS（供测试/手动注入），缺失时回退查
# `systemctl --user show -p ExecMainStatus --value astmora-e2e.service`。
ENV_EXIT_STATUS = "EXIT_STATUS"
FILER_QUEUE_LANE = os.environ.get("E2E_FILER_LANE", "long_term").strip() or "long_term"
ACTIVE_QUEUE_STATUSES = ("queued", "running", "verifying", "suspended", "blocked")

# 报告新鲜度：报告 mtime 落后于本次触发的时间戳超过该阈值（秒）即判陈旧。
# 正常一轮全量 6 条约 40s+构建，报告写完与 OnFailure 间隔秒级；跨夜慢任务
# 留 30 分钟余量。陈旧 ⇒ 说明本次运行没跑到写报告（环境级故障），不是用例红。
STALE_REPORT_MAX_LAG_S = 30 * 60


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


def read_last_run() -> str | None:
    """读 last-run.txt 环境故障生命周期标记（决策输入，#100）。

    不变式（run_e2e.py / report.py 维护）：
    存在 ⇔ 最近一次运行死于环境阶段（_env_fault 写、write_report 成功后 unlink）。
    允许注入 LAST_RUN_PATH 覆盖（测试/复放用）。
    """
    path = LAST_RUN_PATH
    if not path.is_file():
        return None
    try:
        return path.read_text(encoding="utf-8", errors="replace")[-1500:]
    except OSError:
        return None


def journal_tail(unit: str = JOURNAL_UNIT, lines: int = JOURNAL_TAIL_LINES) -> str:
    """取 user journal 尾部（未知故障单诊断上下文；失败仅回占位符，不阻塞提单）。"""
    try:
        proc = subprocess.run(
            ["journalctl", "--user", "-u", unit, "-n", str(lines), "--no-pager"],
            capture_output=True,
            text=True,
            timeout=10,
        )
        if proc.returncode == 0 and proc.stdout.strip():
            return proc.stdout.strip()
    except Exception:  # noqa: BLE001
        pass
    return f"（journalctl --user -u {unit} 不可用或无输出）"


def report_is_stale(report_path: Path, now: float, max_lag_s: float) -> bool:
    """报告缺失，或 mtime 落后触发时刻超过阈值 ⇒ 陈旧（不能作为失败依据）。"""
    try:
        mtime = report_path.stat().st_mtime
    except OSError:
        return True
    return (now - mtime) > max_lag_s


class _FilerArgError(Exception):
    """argparse 参数校验失败，转为可观测落盘与明确退出码（#102）。"""


class _FilerArgumentParser(argparse.ArgumentParser):
    def error(self, message: str) -> None:  # type: ignore[override]
        raise _FilerArgError(message)


def _record_filer_error(
    stage: str, detail: str, exit_code: int = EXIT_FILER_ERROR
) -> int:
    """filer 自身参数/启动异常收口：写 last-run.txt 可观测标记 + stderr 告警 → 非零退出（#102）。"""
    now_str = _dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%d %H:%M:%S UTC")
    marker = (
        f"filer_error exit={exit_code}\n"
        f"time={now_str}\n"
        f"stage={stage}\n"
        f"{detail}\n"
    )
    try:
        LAST_RUN_PATH.parent.mkdir(parents=True, exist_ok=True)
        LAST_RUN_PATH.write_text(marker, encoding="utf-8")
    except OSError as exc:
        print(
            f"[e2e-filer][error] 写入 {LAST_RUN_PATH} 失败：{exc}",
            file=sys.stderr,
        )
    print(
        f"[e2e-filer][error] {stage}异常（exit={exit_code}）：{detail}",
        file=sys.stderr,
    )
    return exit_code


def env_fault_note(exit_code: int, report_path: Path, now: _dt.datetime) -> str:
    """环境级故障 / 空跑跳过说明（不提单、只留痕），含 last-run.txt 标记与报告 mtime。"""
    last_run_text = read_last_run()
    is_empty_run = (
        last_run_text is not None and last_run_text.lstrip().startswith("empty_run")
    )
    if is_empty_run:
        headline = (
            "[e2e-filer] 判定空跑跳过（非用例红），不提单（退出码 %d，--only 过滤为空）。"
            % exit_code
        )
    else:
        headline = (
            "[e2e-filer] 判定环境级故障，不提单（退出码 %d ≠ 用例红 3，或报告陈旧）。"
            % exit_code
        )
    lines = [
        headline,
        f"[e2e-filer] 触发时刻：{now.strftime('%Y-%m-%d %H:%M:%S UTC')}（UTC）",
    ]
    stale = report_is_stale(report_path, now.timestamp(), STALE_REPORT_MAX_LAG_S)
    try:
        mtime = report_path.stat().st_mtime
        stamp = _dt.datetime.fromtimestamp(mtime, tz=_dt.timezone.utc)
        lines.append(
            f"[e2e-filer] 报告 mtime：{stamp.strftime('%Y-%m-%d %H:%M:%S UTC')}"
            + ("（陈旧，非本次运行产物）" if stale else "（新鲜，但退出码非用例红）")
        )
    except OSError:
        lines.append("[e2e-filer] 报告缺失")
    if last_run_text is not None:
        lines.append("[e2e-filer] last-run.txt：\n" + last_run_text)
    else:
        # 正常路径不应出现：#92 修复后环境故障必落 last-run.txt。仍缺失说明
        # 运行死在未覆盖的阶段（如 write_report 抛异常后裸 exit 1）。
        lines.append("[e2e-filer] last-run.txt：缺失（非典型：环境故障未落标记）")
    return "\n".join(lines)


def summary_line(report: str) -> str:
    for line in report.splitlines():
        if "绿" in line and "结果" in line:
            return line.strip().strip("- ")
    return "结果未知（报告缺失）"


def read_systemd_exit_status(unit: str = JOURNAL_UNIT) -> int | None:
    """从 systemd 查询主单元最近一次 ExecMainStatus（修复 OnFailure 不注入 EXIT_STATUS）。"""
    try:
        proc = subprocess.run(
            ["systemctl", "--user", "show", "-p", "ExecMainStatus", "--value", unit],
            capture_output=True,
            text=True,
            timeout=5,
        )
        if proc.returncode == 0:
            raw = proc.stdout.strip()
            if raw.isdigit():
                return int(raw)
    except Exception:  # noqa: BLE001
        pass
    return None


def resolve_exit_code(cli_exit_code: int | None) -> int:
    """按优先级解析主命令退出码：CLI 参数 → 环境变量 EXIT_STATUS → systemd ExecMainStatus → 2。"""
    if cli_exit_code is not None:
        return cli_exit_code
    if ENV_EXIT_STATUS in os.environ:
        raw = os.environ.get(ENV_EXIT_STATUS, "").strip()
        # 显式传入了 EXIT_STATUS 但为空/非数字（如信号击杀）⇒ 直接按环境故障处理。
        return int(raw) if raw.isdigit() else EXIT_ENV_FAULT
    systemd_code = read_systemd_exit_status()
    if systemd_code is not None:
        return systemd_code
    return EXIT_ENV_FAULT


def file_regression(
    exit_code: int,
    today: str,
    title: str,
    detail: str,
) -> int:
    """正路入队告警（/api/queues + dedup_key 去重），供用例红与未知故障两条路径复用。"""
    # 去重：已有活跃中的回归队列任务 → 只留痕不重复刷单。
    for existing_id, existing_title in find_open_regression_issues():
        print(
            f"[e2e-filer] 已有活跃回归任务 {existing_id}（{existing_title}），去重跳过重复入队（本次：{title}）。"
        )
        return 0

    lane = os.environ.get("E2E_FILER_LANE", FILER_QUEUE_LANE).strip() or "long_term"
    code, payload = http_json(
        "POST",
        "/api/queues",
        {
            "agent_id": "proj-astmora",
            "lane": lane,
            "title": title,
            "prompt": detail,
            "priority": 70,
            "source": "e2e-nightly",
            "dedup_key": f"e2e-nightly:{today}",
        },
    )
    job = payload.get("job") if isinstance(payload, dict) else None
    job_id = str(job.get("id") or "") if isinstance(job, dict) else ""
    ok = code in (200, 201) and (bool(job_id) or payload.get("ok") is True)
    if not ok:
        print(f"[e2e-filer] 提单失败（HTTP {code}）：{str(payload)[:500]}", file=sys.stderr)
        return 0  # 提单失败不阻塞 timer；下次夜间重试
    if isinstance(payload, dict) and payload.get("deduplicated") is True:
        print(f"[e2e-filer] 已命中服务端 24h 去重（{job_id}）：{title}")
    else:
        print(f"[e2e-filer] 已入队（{job_id or 'ok'} · lane={lane}）：{title}")
    return 0


def find_open_regression_issues() -> list[tuple[str, str]]:
    try:
        code, payload = http_json("GET", "/api/queues?limit=100")
    except Exception:  # noqa: BLE001
        return []
    if code != 200 or not isinstance(payload, dict):
        return []
    items = payload.get("jobs") or []
    hits: list[tuple[str, str]] = []
    for it in items:
        title = str(it.get("title") or "")
        status = str(it.get("status") or "")
        job_id = str(it.get("id") or "")
        if job_id and status in ACTIVE_QUEUE_STATUSES and TITLE_PREFIX in title:
            hits.append((job_id, title))
    return hits


def _run_filer(exit_code: int | None) -> int:
    exit_code = resolve_exit_code(exit_code)
    now_dt = _dt.datetime.now(_dt.timezone.utc)
    now = now_dt.timestamp()
    today = now_dt.strftime("%Y-%m-%d")
    if exit_code == EXIT_OK:
        return 0  # 成功：零副作用

    if not dev_server_online():
        print(
            "[e2e-filer] dev server :8000 不在线，跳过提单（等下次夜间重试）",
            file=sys.stderr,
        )
        return 0

    # ---- 三判据（#100 假阴性盲区修复 + #102 空跑/自身异常收口）----
    # A. exit=3 且报告新鲜 ⇒ 用例红，提单（#92 修复保持）；
    # B. exit≠3 且 last-run.txt 存在（env_fault/report_fault/empty_run，排除
    #    filer_error 自写标记）⇒ 真环境阶段故障或 --only 空跑跳过，只留痕不提单；
    # C. exit≠3 且无 runner 标记 ⇒ 未知故障（如真红后 write_report 抛异常裸
    #    exit 1）：必须提单，标题降级为「未知故障」且绝不引用历史报告内容。
    report_stale = report_is_stale(REPORT_PATH, now, STALE_REPORT_MAX_LAG_S)
    last_run_text = read_last_run()
    has_env_fault_mark = (
        last_run_text is not None
        and not last_run_text.lstrip().startswith("filer_error")
    )

    if exit_code == EXIT_CASE_FAIL and not report_stale:
        # A：用例红（正路提单，沿用既有标题与报告尾部）。
        report = read_report_tail()
        summary = summary_line(report)
        title = f"{TITLE_PREFIX} {summary}（{today}）"
        detail = (
            "## 自动提单（夜间 e2e 回归失败）\n\n"
            f"- 触发：systemd astmora-e2e.service（退出码 {exit_code}）\n"
            f"- 汇总：{summary}\n\n"
            "## 报告尾部\n\n```\n" + report + "\n```\n\n"
            "## 复现\n\n"
            "```bash\ncd astmora-app/clients/app && pnpm run test:e2e -- --only <失败用例名>\n```\n"
        )
        return file_regression(exit_code, today, title, detail)

    if has_env_fault_mark and (exit_code != EXIT_CASE_FAIL or report_stale):
        # B：真环境阶段故障或 --only 空跑跳过（runner 已落生命周期标记）：只留痕不提单。
        # #92 根因：旧版读到 16h 前的全绿旧报告 + 硬编码退出码 3，拼出
        # 「结果：6/6 绿」却按失败提单的假红。此处只留痕，下次成功运行会
        # 刷新报告；持续环境故障需人工看 systemd 日志。
        print(env_fault_note(exit_code, REPORT_PATH, now_dt), file=sys.stderr)
        return 0

    # C：未知故障——exit≠3（或 exit=3 但报告陈旧）且无 runner 环境故障标记。
    # 典型：真红后 write_report 抛异常（磁盘满/权限/编码）→ 裸 exit 1，
    # #92 版走 B 分支静默吞掉。必须提单且不引用历史报告。
    title = f"{TITLE_PREFIX} 未知故障（exit={exit_code}，报告不可用）（{today}）"
    report_status = (
        "陈旧（mtime 落后触发时刻 >30 分钟，非本次运行产物）"
        if report_stale
        else "新鲜（但退出码非用例红，与 last-run.txt 缺失矛盾，属异常组合）"
    )
    env_hint = (
        f"## last-run.txt\n\n```\n{last_run_text}\n```\n"
        if last_run_text is not None
        else "last-run.txt：缺失（运行未走 _env_fault 落标记的路径）\n"
    )
    detail = (
        "## 自动提单（夜间 e2e 未知故障 · #100 假阴性防线）\n\n"
        f"- 触发：systemd astmora-e2e.service（退出码 {exit_code}）\n"
        f"- 判定：退出码非用例红 3，且 last-run.txt 缺失 ⇒ 未知故障（提单兜底）\n"
        f"- 报告状态：{report_status}\n\n"
        "**未取得本次报告。`.reports/e2e-report.md` 为历史产物（可能全绿），"
        "勿据此判断本次用例状态。**\n\n"
        f"{env_hint}\n"
        "## journal 尾部（astmora-e2e.service）\n\n```\n"
        + journal_tail()
        + "\n```\n\n"
        "## 排查\n\n"
        "```bash\njournalctl --user -u astmora-e2e.service -n 200 --no-pager\n"
        "ls -l e2e/.reports/  # 报告与 last-run.txt 状态\n```\n"
    )
    print(
        f"[e2e-filer] 未知故障（exit={exit_code}，last-run.txt 缺失，报告{report_status}），提单兜底。",
        file=sys.stderr,
    )
    return file_regression(exit_code, today, title, detail)


def main_with_args(argv: list[str]) -> int:
    parser = _FilerArgumentParser(
        prog="file_failure_issue.py",
        description="Astmora e2e 夜间回归失败自动提单（OnFailure）",
    )
    parser.add_argument(
        "--exit-code",
        type=int,
        default=None,
        help="显式覆盖退出码（手动重放用）；缺省时读 systemd 注入的 $EXIT_STATUS",
    )
    try:
        args = parser.parse_args(argv)
    except _FilerArgError as exc:
        return _record_filer_error(
            "argparse",
            f"argv={argv!r}：{exc}",
            exit_code=EXIT_FILER_ERROR,
        )
    except SystemExit as exc:
        code = exc.code if isinstance(exc.code, int) else EXIT_FILER_ERROR
        if code == 0:
            return 0  # --help 正常退出，零副作用
        return _record_filer_error(
            "argparse",
            f"argv={argv!r}：SystemExit({exc.code})",
            exit_code=code,
        )

    try:
        return _run_filer(args.exit_code)
    except SystemExit as exc:
        code = exc.code if isinstance(exc.code, int) else EXIT_FILER_ERROR
        if code == 0:
            return 0
        return _record_filer_error(
            "startup",
            f"argv={argv!r}：SystemExit({exc.code})",
            exit_code=code,
        )
    except Exception as exc:  # noqa: BLE001
        return _record_filer_error(
            "runtime",
            f"argv={argv!r}：{type(exc).__name__}: {exc}",
            exit_code=EXIT_FILER_ERROR,
        )


def main() -> int:
    return main_with_args(sys.argv[1:])


if __name__ == "__main__":
    sys.exit(main())
