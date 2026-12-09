"""聚合报告生成（e2e-report.md）。

失败时必写（夜间 timer 靠它提单）；成功时也写一份全绿记录（审计留痕）。
"""

from __future__ import annotations

from datetime import datetime, timezone
from pathlib import Path

try:
    from . import config  # type: ignore
    from .cases import CaseResult
except ImportError:
    import config
    from cases import CaseResult


def write_report(results: list[CaseResult], run_id: str, duration_s: float) -> Path:
    config.REPORTS_DIR.mkdir(parents=True, exist_ok=True)
    passed = [r for r in results if r.ok]
    failed = [r for r in results if not r.ok]
    now = datetime.now(timezone.utc).strftime("%Y-%m-%d %H:%M:%S UTC")
    lines: list[str] = []
    lines.append(f"# Astmora e2e 回归报告（run {run_id}）")
    lines.append("")
    lines.append(f"- 时间：{now}")
    lines.append(f"- 结果：**{len(passed)}/{len(results)} 绿**（总耗时 {duration_s:.1f}s）")
    lines.append(f"- 环境：API :{config.api_port()} / Web :{config.web_port()}（独立 fixture）")
    lines.append("")
    lines.append("| # | 用例 | 结果 | 耗时 |")
    lines.append("|---|------|------|------|")
    for i, r in enumerate(results, 1):
        mark = "✅ pass" if r.ok else "❌ fail"
        lines.append(f"| {i} | {r.title} | {mark} | {r.duration_s:.1f}s |")
    lines.append("")
    if failed:
        lines.append("## 失败明细")
        lines.append("")
        for r in failed:
            lines.append(f"### {r.title}（{r.name}）")
            lines.append("")
            if r.error:
                lines.append(f"```")
                lines.append(r.error)
                lines.append("```")
            if r.evidence:
                for ev in r.evidence:
                    lines.append(f"- 证据：{ev}")
            lines.append("")
    else:
        lines.append("## 证据摘录")
        lines.append("")
        for r in results:
            for ev in r.evidence:
                lines.append(f"- {r.name}：{ev}")
        lines.append("")
    config.REPORT_PATH.write_text("\n".join(lines), encoding="utf-8")
    # 报告已成功写出 ⇒ 上一次运行遗留的环境故障标记随之失效（#92）：
    # 保持不变式「last-run.txt 存在 ⇔ 最近一次运行死于环境阶段」。
    try:
        (config.REPORTS_DIR / "last-run.txt").unlink(missing_ok=True)
    except OSError:
        pass
    return config.REPORT_PATH
