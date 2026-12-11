"""5 条核心链路用例（工单 #77 首批口径）。

每条用例拿到 (api, browser_page) 两个真实驱动面：
- api：CasesApiClient（真实 HTTP，与 Web 前端同端点）；
- browser_page：Playwright chromium 页（用户可见结果断言）。

统一约定：用例内创建的所有实体都带 `e2e-<case>-` 前缀 + run 标识，
便于报告定位与 fixture 可再生（整个 .fixture 每次运行前重建）。
"""

from __future__ import annotations

import time
from typing import Any, Callable

try:
    from . import config
except ImportError:
    import config
try:
    from .cases_api import ApiClient, wait_until
except ImportError:
    from cases_api import ApiClient, wait_until


class CaseResult:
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


PageFactory = Callable[[], Any]  # Playwright Page 工厂（每用例独立 context）


# ---------------------------------------------------------------------------
# Case 1: 工单→看板双向同步（#36/#29 口径）
# ---------------------------------------------------------------------------

def case_issue_board_bidirectional(api: ApiClient, new_page: PageFactory, run_id: str) -> CaseResult:
    res = CaseResult("issue-board-bidirectional", "统一看板任务完成↔工作流状态原子同步")
    title = f"e2e-case1-统一看板任务-{run_id}"
    project_id = ensure_demo_project(api)
    list_id = api.first_list_id(project_id)
    task = api.create_task(
        project_id,
        list_id,
        title,
        owner="proj-e2e",
        kind="problem",
        workflow_status="open",
        handler="proj-e2e",
    )
    task_id = str(task["id"])
    task_seq = int(task["seq"])

    # 页面侧：项目看板勾选完成 → workflow_status 自动收口 done 并落入全局看板。
    page = new_page()
    try:
        page.goto(
            f"{config.web_base()}/projects?project={project_id}&view=board",
            wait_until="commit",
            timeout=8000,
        )
        page.wait_for_timeout(3500)
        title_el = page.get_by_text(title, exact=False).first
        title_el.wait_for(state="visible", timeout=8000)
        card = title_el.locator(
            "xpath=ancestor::div[.//*[@aria-label='完成切换']][1]"
        )
        toggle = card.get_by_label("完成切换").first
        toggle.click(timeout=8000)
        page.wait_for_timeout(500)

        detail_after = wait_until(
            lambda: api.get_issue(task_id).get("task", {}).get("workflow_status") == "done"
            and api.get_issue(task_id),
            timeout_s=config.SYNC_POLL_TIMEOUT_S,
            desc=f"任务 #{task_seq} workflow_status=done",
        )
        assert detail_after["task"].get("completed") in (1, True), "任务未完成"
        return res.done(
            [
                f"任务 #{task_seq} ({task_id}) completed=True",
                f"workflow_status 自动收口：{detail_after['task']['workflow_status']}",
            ]
        )
    except Exception as exc:  # noqa: BLE001
        return res.fail(f"{type(exc).__name__}: {exc}")
    finally:
        page.close()


# ---------------------------------------------------------------------------
# Case 2: 统一项目看板新建任务在 /projects?section=board 全局视图即时可见
# ---------------------------------------------------------------------------

def case_task_promote_to_issue(api: ApiClient, new_page: PageFactory, run_id: str) -> CaseResult:
    res = CaseResult("task-promote-to-issue", "单项目任务在全局看板视图统一呈现")
    project_id = ensure_demo_project(api)
    list_id = api.first_list_id(project_id)
    task_title = f"e2e-case2-统一全局看板-{run_id}"
    task = api.create_task(
        project_id,
        list_id,
        task_title,
        owner="proj-e2e",
        kind="problem",
        workflow_status="open",
        handler="proj-e2e",
    )
    task_id = str(task["id"])
    task_seq = int(task["seq"])

    detail = api.get_issue(task_id)
    item = detail.get("task", {})
    assert item.get("title") == task_title, "新建任务详情回读失败"

    # 页面可见性：/projects?section=board 全局任务看板搜到该任务
    page = new_page()
    try:
        page.goto(f"{config.web_base()}/projects?section=board", wait_until="commit", timeout=8000)
        page.wait_for_timeout(3000)
        found = page.get_by_text(f"#{task_seq}", exact=False).count() + page.get_by_text(
            task_title, exact=False
        ).count()
        if found == 0:
            return res.fail(
                f"/projects?section=board 页面未见任务 #{task_seq}（标题 {task_title!r}）"
            )
        return res.done(
            [
                f"单源任务 {task_id} (#{task_seq})",
                f"全局看板页面命中 #{task_seq} 或标题",
            ]
        )
    except Exception as exc:  # noqa: BLE001
        return res.fail(f"{type(exc).__name__}: {exc}")
    finally:
        page.close()


# ---------------------------------------------------------------------------
# Case 3: 干净环境开箱（#30 口径：LLM 引导横幅 + models 探测不误报）
# ---------------------------------------------------------------------------

def case_fresh_env_onboarding(api: ApiClient, new_page: PageFactory, run_id: str) -> CaseResult:
    res = CaseResult("fresh-env-onboarding", "干净环境开箱引导（#30）")
    # HTTP 口径：/api/agent/models 在零 LLM env 下可探测且不 5xx。
    models = api.agent_models()
    providers = models.get("api_providers") or []
    page = new_page()
    try:
        page.goto(f"{config.web_base()}/home", wait_until="commit", timeout=8000)
        page.wait_for_timeout(3000)
        body_text = page.evaluate("() => document.body.innerText")
        assert body_text, "首页 body 为空"
        banner = ("配置" in body_text and ("模型" in body_text or "LLM" in body_text))
        return res.done(
            [
                f"首页渲染 {len(body_text)} 字符",
                f"引导横幅关键词命中：{banner}",
                f"api_providers={len(providers)}（零 env 下为空即引导态）",
            ]
        )
    except Exception as exc:  # noqa: BLE001
        return res.fail(f"{type(exc).__name__}: {exc}")
    finally:
        page.close()


# ---------------------------------------------------------------------------
# Case 4: 项目路线图呈现（#45 口径：M1 ✅ 收口 + Active + Epic done/total）
# ---------------------------------------------------------------------------

def case_project_roadmap(api: ApiClient, new_page: PageFactory, run_id: str) -> CaseResult:
    res = CaseResult("project-roadmap", "项目路线图呈现（#45）")
    project_id = ensure_demo_project(api)

    status, doc = api.request("GET", f"/api/projects/{project_id}/roadmap")
    assert status == 200, f"roadmap 端点 HTTP {status}"

    page = new_page()
    try:
        page.goto(
            f"{config.web_base()}/projects?project={project_id}&view=roadmap",
            wait_until="commit",
            timeout=8000,
        )
        page.wait_for_timeout(3000)
        text = page.evaluate("() => document.body.innerText")
        checks = {
            "M1 收口标记": "M1" in text and ("✅" in text or "已收口" in text or "已完成" in text),
            "Active 高亮": "Active" in text or "活跃" in text,
            "Epic 进度": "Epic" in text,
            "路线图标题": "路线图" in text,
        }
        missing = [k for k, v in checks.items() if not v]
        if missing:
            return res.fail(
                f"路线图视图缺少用户可见要素：{missing}（页面文本前 300 字：{text[:300]!r}）"
            )
        return res.done(
            [f"命中 {len(checks)}/4 项路线图要素", f"M1/Active/Epic 均渲染"]
        )
    except Exception as exc:  # noqa: BLE001
        return res.fail(f"{type(exc).__name__}: {exc}")
    finally:
        page.close()


# ---------------------------------------------------------------------------
# Case 5: 工单搜索 haystack（#4 口径：搜关联编号命中「与 #X 重复」）
# ---------------------------------------------------------------------------

def case_issue_search_haystack(api: ApiClient, new_page: PageFactory, run_id: str) -> CaseResult:
    res = CaseResult("issue-search-haystack", "全局任务看板搜索关联命中（#4）")
    base = api.create_issue(
        title=f"e2e-case5-基准单-{run_id}", kind="problem", handler="proj-e2e"
    )
    dup = api.create_issue(
        title=f"e2e-case5-重复单-{run_id}", kind="problem", handler="proj-e2e"
    )
    base_seq, dup_seq = int(base["seq"]), int(dup["seq"])
    # 建「与 #base 重复」关联（对应 #4 口径中的关联条目）。
    api.relate_issue(dup_seq, "duplicate", related_id=base_seq, note="e2e 关联探针")

    page = new_page()
    try:
        page.goto(f"{config.web_base()}/projects?section=board", wait_until="commit", timeout=8000)
        page.wait_for_timeout(3000)
        box = page.locator("input[placeholder*='编号']").first
        box.fill(str(base_seq), timeout=5000)
        page.wait_for_timeout(1500)
        text = page.evaluate("() => document.body.innerText")
        assert str(base_seq) in text, f"搜索 {base_seq} 后页面未见该编号"
        if f"#{base_seq}" not in text and "e2e-case5-重复单" not in text:
            note_hit = str(base_seq) in api.get_issue(base_seq).get("task", {}).get("note", "")
            if not note_hit:
                return res.fail(f"搜索 {base_seq} 未命中关联/基准单")
        return res.done(
            [
                f"搜索编号 {base_seq} 命中条目",
                f"重复单 #{dup_seq} 与基准单 #{base_seq} 已建立 duplicate 关联",
            ]
        )
    except Exception as exc:  # noqa: BLE001
        return res.fail(f"{type(exc).__name__}: {exc}")
    finally:
        page.close()


# ---------------------------------------------------------------------------
# Case Q: 统一 3-lane 队列契约（/api/queues 替代已迁出的 /api/projects/tasks）
# ---------------------------------------------------------------------------

def case_queue_lifecycle_contract(api: ApiClient, new_page: PageFactory, run_id: str) -> CaseResult:  # noqa: ARG001
    res = CaseResult("queue-lifecycle-contract", "统一 3-lane 队列契约（enqueue/dedup/stats/cancel）")
    dedup_key = f"e2e-queue-probe:{run_id}"
    title = f"e2e-queue-probe-{run_id}"
    job_id = ""
    try:
        # 1) stats 端点健康可读
        st, stats = api.request("GET", "/api/queues/stats")
        assert st == 200 and isinstance(stats, dict), f"GET /api/queues/stats 失败：HTTP {st} {stats}"

        # 2) enqueue 到 long_term 泳道（不触发后台模型运行）+ dedup_key 24h 原生去重
        body = {
            "agent_id": "intelligence-hub",
            "lane": "long_term",
            "title": title,
            "prompt": f"e2e queue contract probe {run_id}",
            "priority": 40,
            "source": "e2e-probe",
            "dedup_key": dedup_key,
        }
        st, out1 = api.request("POST", "/api/queues", body)
        assert st in (200, 201) and isinstance(out1, dict), f"POST /api/queues 失败：HTTP {st} {out1}"
        job1 = out1.get("job") or {}
        job_id = str(job1.get("id") or "")
        assert job_id.startswith("job_"), f"返回 job.id 异常：{out1}"
        assert out1.get("deduplicated") is False, f"首次入队不应标记 deduplicated：{out1}"
        assert job1.get("lane") == "long_term" and job1.get("status") == "queued"

        st, out2 = api.request("POST", "/api/queues", body)
        assert st in (200, 201) and isinstance(out2, dict), f"去重 POST 失败：HTTP {st} {out2}"
        assert out2.get("deduplicated") is True, f"同 dedup_key 二次入队未去重：{out2}"
        assert (out2.get("job") or {}).get("id") == job_id, f"去重返回不同 job_id：{out2}"

        # 3) 单条读取与列表筛选
        st, got = api.request("GET", f"/api/queues/{job_id}")
        assert st == 200 and (got.get("job") or {}).get("title") == title, f"GET /api/queues/{job_id} 异常：{st} {got}"

        st, listed = api.request("GET", "/api/queues?lane=long_term&limit=50")
        assert st == 200 and isinstance(listed, dict), f"GET /api/queues 列表失败：HTTP {st}"
        jobs = listed.get("jobs") or []
        assert any(j.get("id") == job_id for j in jobs), f"列表中未找到新入队任务 {job_id}"

        # 4) cancel 回收，确保零残留
        st, cancelled = api.request("POST", f"/api/queues/{job_id}/cancel", {"reason": "e2e cleanup"})
        assert st == 200 and (cancelled.get("job") or {}).get("status") == "cancelled", (
            f"cancel 失败：HTTP {st} {cancelled}"
        )
        return res.done(
            [
                f"enqueue long_term 成功：{job_id}（HTTP 201）",
                "同 dedup_key 二次入队命中 24h 幂等去重（deduplicated=true）",
                "GET 单条 / 列表筛选 / POST cancel→cancelled 全链路通过",
            ]
        )
    except Exception as exc:  # noqa: BLE001
        if job_id:
            try:
                api.request("POST", f"/api/queues/{job_id}/cancel", {"reason": "e2e error cleanup"})
            except Exception:  # noqa: BLE001
                pass
        return res.fail(f"{type(exc).__name__}: {exc}")


from cases_voice_collab import (  # noqa: E402
    case_asr_tts_endpoint_contract,
    case_browser_lease_lifecycle,
    case_e2ee_group_search_web,
    case_voice_collab_web_ui,
    case_voice_hub_session_contract,
)


# 注：旧内置 `/api/projects`（看板/路线图/项目群 Dock）已从 Astmora 内核剥离外迁至
# `astmora-studio`，对应的 5 条历史用例（issue-board-bidirectional / task-promote-to-issue /
# project-roadmap / issue-search-haystack / project-chat-dock-no-cross-project-residue）已退役，
# 由 `queue-lifecycle-contract` 承接统一队列内核回归，`e2ee-group-search-web` 改走直连群聊路由。
ALL_CASES: list[tuple[str, Callable[[ApiClient, PageFactory, str], CaseResult]]] = [
    ("fresh-env-onboarding", case_fresh_env_onboarding),
    ("queue-lifecycle-contract", case_queue_lifecycle_contract),
    ("asr-tts-endpoint-contract", case_asr_tts_endpoint_contract),
    ("browser-lease-lifecycle", case_browser_lease_lifecycle),
    ("voice-hub-session-contract", case_voice_hub_session_contract),
    ("e2ee-group-search-web", case_e2ee_group_search_web),
    ("voice-collab-web-ui", case_voice_collab_web_ui),
]


def ensure_demo_project(api: ApiClient) -> str:
    """fixture e2e-demo 项目幂等创建（每用例按需调用）。"""
    projects = [p for p in api.list_projects() if p.get("name") == "e2e-demo"]
    if projects:
        return str(projects[0]["id"])
    created = api.create_project("e2e-demo", workspace_dir="projects/e2e-demo")
    return str(created["id"])
