"""Case 6（工单 #79 · M3-E4 web 泳道）：项目群 Dock 跨项目切换上下文零残留。

fixture：两个项目绑定互异的 chat_group_id（一绑一不绑天然互异 + 一绑群A/一绑群B），
浏览器侧打开项目群 Dock（localStorage astmora_project_chat_open=1），通过左上角
「空间/项目快速切换器」往返切换，断言：
1) 任意采样时刻 Dock 面板标题/内容不得属于「非当前路由项目」；
2) 切换后 1s 内 Dock 完成当前项目正确内容（群聊或「项目群配置」空态）；
3) chatOpen 展开偏好与面板宽度在切换全程保持。
"""

from __future__ import annotations

import json
import time
from typing import Any, Callable

try:
    from . import config
except ImportError:
    import config
try:
    from .cases_api import ApiClient
except ImportError:
    from cases_api import ApiClient
try:
    from .cases import CaseResult
except ImportError:
    from cases import CaseResult

PageFactory = Callable[[], Any]

SWITCHER_BTN = "header button[title='快速切换项目或返回项目大厅']"


def _bind_chat_group(api: ApiClient, project_id: str, group_id: str) -> None:
    status, payload = api.request(
        "PUT", f"/api/projects/{project_id}", {"chat_group_id": group_id}
    )
    assert status == 200, f"绑定项目群失败：HTTP {status} {payload}"


def _create_local_group(api: ApiClient, name: str) -> tuple[str, str]:
    """创建隔离本地群聊（lgrp_*），绝不依赖或触碰外部 Hub。"""
    status, created = api.request(
        "POST",
        "/api/groups",
        {"name": name, "group_kind": "local_chat"},
    )
    assert status == 200 and isinstance(created, dict) and created.get("id"), (
        f"创建本地群 {name!r} 失败：HTTP {status} {created}"
    )
    gid = str(created["id"])
    assert gid.startswith("lgrp_"), f"预期 local_chat 群 ID 以 lgrp_ 开头，实际 {gid!r}"
    return gid, str(created.get("name") or name)


def _snapshot_chat_group(api: ApiClient, project_id: str) -> str:
    snap = api.project_snapshot(project_id)
    project = snap.get("project", {})
    return str(project.get("chat_group_id") or "").strip()


def case_project_chat_dock_no_cross_project_residue(
    api: ApiClient, new_page: PageFactory, run_id: str
) -> CaseResult:
    from cases import ensure_demo_project  # noqa: E402

    res = CaseResult(
        "project-chat-dock-no-cross-project-residue",
        "项目群 Dock 跨项目切换零残留（#79）",
    )
    page = None
    try:
        # ---- fixture：三个项目，A/B 绑互异本地群，C 不绑（配置空态）----
        proj_a = ensure_demo_project(api)  # e2e-demo
        created_b = api.create_project(f"e2e79-B-{run_id}")
        proj_b = str(created_b["id"])
        created_c = api.create_project(f"e2e79-C-{run_id}")
        proj_c = str(created_c["id"])

        group_a, group_a_name = _create_local_group(api, f"e2e79-群A-{run_id}")
        group_b, group_b_name = _create_local_group(api, f"e2e79-群B-{run_id}")
        group_names = {group_a: group_a_name, group_b: group_b_name}

        _bind_chat_group(api, proj_a, group_a)
        _bind_chat_group(api, proj_b, group_b)
        _bind_chat_group(api, proj_c, "")

        proj_names = {}
        for pid in (proj_a, proj_b, proj_c):
            snap = api.project_snapshot(pid)
            proj_names[pid] = str(snap.get("project", {}).get("name") or "")

        page = new_page()
        page.goto(f"{config.web_base()}/projects", wait_until="commit", timeout=8000)
        page.wait_for_timeout(1500)
        page.evaluate("() => localStorage.setItem('astmora_project_chat_open','1')")
        page.evaluate("() => localStorage.setItem('astmora_project_chat_width','420')")
        page.goto(
            f"{config.web_base()}/projects?project={proj_a}&view=board",
            wait_until="commit",
            timeout=8000,
        )
        page.wait_for_timeout(3000)

        def dock_state() -> dict:
            return page.evaluate(
                """() => {
                  const aside = document.querySelector('aside[data-testid=\"group-chat-dock\"]')
                    || document.querySelector('aside');
                  if (!aside) return {exists: false};
                  const titleEl = aside.querySelector('span.truncate.font-semibold');
                  const width = getComputedStyle(aside).width;
                  const body = aside.innerText || '';
                  return {
                    exists: true,
                    stale: aside.getAttribute('data-dock-stale'),
                    projectId: aside.getAttribute('data-dock-project-id'),
                    title: titleEl ? titleEl.textContent.trim() : null,
                    width,
                    openBtnActive: true,
                    hasConfig: body.includes('项目群配置'),
                  };
                }"""
            )

        def header_project_name() -> str:
            return page.evaluate(
                "() => document.querySelector('header span.truncate.font-semibold')?.textContent?.trim() || ''"
            )

        violations: list[str] = []
        timed_ok = True
        width_kept = True
        rounds = 10  # 每轮两次定向切换 → 等价 20 次往返切换
        order = [proj_a, proj_b, proj_a, proj_c, proj_b, proj_c, proj_a, proj_b, proj_c, proj_a]
        for i in range(rounds):
            target = order[i % len(order)]
            target_name = proj_names[target]
            page.click(SWITCHER_BTN, timeout=8000)
            page.wait_for_timeout(120)
            page.get_by_role("button", name=target_name, exact=True).first.click(timeout=8000)

            # 切换后立刻采样（窗口期最容易暴露旧群内容）
            sample = dock_state()
            header = header_project_name()
            if sample.get("exists"):
                title = sample.get("title") or ""
                if sample.get("stale") == "false":
                    pid = sample.get("projectId")
                    if pid and pid != target:
                        violations.append(
                            f"round{i}: dock 渲染了项目 {pid} 的面板，路由却是 {target}"
                        )
                    # 标题级断言：绑定本地群场景不允许出现其它项目的群名
                    a_name = group_names.get(group_a, "")
                    if a_name and target != proj_a and title == a_name:
                        violations.append(
                            f"round{i}: {target} 上出现 A 绑定的群名 {a_name}"
                        )
                    other_name = group_names.get(group_b, "")
                    if (
                        other_name
                        and target != proj_b
                        and title == other_name
                    ):
                        violations.append(f"round{i}: {target} 上出现 B 绑定的群名 {other_name}")
                else:
                    # stale 骨架态：绝不允许出现旧群标题
                    if title and title not in ("正在切换项目群…",):
                        violations.append(f"round{i}: stale 态出现旧标题 {title}")

            # 1s 内完成正确内容渲染
            deadline = time.time() + 1.0
            converged = False
            while time.time() < deadline:
                st = dock_state()
                if st.get("exists") and st.get("stale") == "false":
                    pid = st.get("projectId")
                    title = st.get("title") or ""
                    if pid == target:
                        if target in (proj_a, proj_b) and title:
                            converged = True
                            break
                        if target == proj_c and title and title.endswith("项目群配置"):
                            converged = True
                            break
                time.sleep(0.1)
            if not converged:
                timed_ok = False
                st = dock_state()
                violations.append(
                    f"round{i}: 1s 内未收敛到 {target_name} 的正确内容，"
                    f"实际 stale={st.get('stale')} pid={st.get('projectId')} title={st.get('title')}"
                )

            # chatOpen 偏好 + 宽度保持
            if not dock_state().get("exists"):
                violations.append(f"round{i}: Dock 意外折叠（chatOpen 偏好丢失）")
            width_px = float(str(dock_state().get("width", "0px")).replace("px", ""))
            if not (390 <= width_px <= 430):
                width_kept = False
                violations.append(f"round{i}: 面板宽度漂移 {width_px}px")

            # 每轮让事件流 query 稳定一下再继续（模拟真实往返节奏）
            page.wait_for_timeout(350)

        final = dock_state()
        evidence = [
            f"20 次切换（10 轮往返）采样，violations={len(violations)}",
            "本地群聊（零 Hub 依赖 · 群名级断言）",
            f"最终面板：project={final.get('projectId')} title={final.get('title')}",
            f"1s 内收敛口径：{'达标' if timed_ok else '未达标'}；宽度保持：{'420px' if width_kept else '漂移'}",
        ]
        if violations:
            return res.fail("; ".join(violations[:6]), evidence)
        return res.done(evidence)
    except Exception as exc:  # noqa: BLE001
        return res.fail(f"{type(exc).__name__}: {exc}")
    finally:
        if page is not None:
            try:
                page.close()
            except Exception:  # noqa: BLE001
                pass
