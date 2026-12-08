"""e2e 用例的 HTTP 客户端封装（projects / unified tasks / agent models）。

只走真实 HTTP API（与 Web 前端同一批端点），断言用户可见结果。
"""

from __future__ import annotations

import json
import time
import urllib.error
import urllib.request
from typing import Any

try:
    from . import config  # type: ignore
except ImportError:
    import config


class ApiClient:
    def __init__(self, base: str | None = None) -> None:
        self.base = (base or config.api_base()).rstrip("/")

    def request(
        self,
        method: str,
        path: str,
        body: dict[str, Any] | None = None,
        timeout: float = 10.0,
    ) -> tuple[int, dict[str, Any] | list[Any] | None]:
        url = f"{self.base}{path}"
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(
            url,
            data=data,
            method=method,
            headers={"Accept": "application/json"} | (
                {"content-type": "application/json"} if data else {}
            ),
        )
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                raw = resp.read()
                parsed = json.loads(raw) if raw else None
                return resp.status, parsed
        except urllib.error.HTTPError as exc:
            raw = exc.read()
            try:
                parsed = json.loads(raw) if raw else None
            except Exception:  # noqa: BLE001
                parsed = None
            return exc.code, parsed

    # ---------- unified project tasks ----------

    def create_issue(
        self,
        title: str,
        detail: str = "",
        kind: str = "problem",
        project: str = "e2e-demo",
        handler: str = "",
        source: str = "e2e",
    ) -> dict[str, Any]:
        body: dict[str, Any] = {
            "kind": kind,
            "title": title,
            "description": detail,
            "project": project,
            "source": source,
        }
        if handler:
            body["handler"] = handler
        status, payload = self.request("POST", "/api/projects/tasks", body)
        if status != 200 or not isinstance(payload, dict) or not isinstance(payload.get("task"), dict):
            raise AssertionError(f"创建任务失败：HTTP {status} {payload}")
        return payload["task"]

    def get_issue(self, issue_id: int | str) -> dict[str, Any]:
        status, payload = self.request("GET", f"/api/projects/tasks/{issue_id}")
        if status != 200 or not isinstance(payload, dict):
            raise AssertionError(f"读取任务 #{issue_id} 失败：HTTP {status}")
        return payload

    def list_issues(self, limit: int = 200, status: str | None = None) -> list[dict[str, Any]]:
        path = f"/api/projects/tasks?limit={limit}"
        if status:
            path += f"&status={status}"
        code, payload = self.request("GET", path)
        if code != 200 or not isinstance(payload, dict):
            raise AssertionError(f"列任务失败：HTTP {code}")
        items = payload.get("tasks")
        assert isinstance(items, list), f"列任务响应形状异常：{payload}"
        return items

    def relate_issue(
        self,
        issue_id: int | str,
        action: str,
        related_id: int | None = None,
        note: str = "",
    ) -> dict[str, Any]:
        body: dict[str, Any] = {"action": action, "actor": "e2e"}
        if related_id is not None:
            body["related_seq"] = related_id
        if note:
            body["note"] = note
        status, payload = self.request("POST", f"/api/projects/tasks/{issue_id}/relate", body)
        if status != 200 or not isinstance(payload, dict):
            raise AssertionError(f"relate {action} #{issue_id} 失败：HTTP {status} {payload}")
        return payload.get("task") if isinstance(payload.get("task"), dict) else payload

    # ---------- projects / tasks ----------

    def list_projects(self) -> list[dict[str, Any]]:
        status, payload = self.request("GET", "/api/projects")
        if status != 200 or not isinstance(payload, dict):
            raise AssertionError(f"列项目失败：HTTP {status}")
        # hub 形状：{ active: [...], archived: [...], todo: {...}, workspaces: [...] }
        items = payload.get("active")
        assert isinstance(items, list), f"列项目响应形状异常：{payload}"
        return items

    def create_project(self, name: str, workspace_dir: str = "") -> dict[str, Any]:
        body: dict[str, Any] = {"name": name}
        if workspace_dir:
            body["workspace_dir"] = workspace_dir
        status, payload = self.request("POST", "/api/projects", body)
        if status != 200 or not isinstance(payload, dict):
            raise AssertionError(f"建项目失败：HTTP {status} {payload}")
        return payload

    def project_snapshot(self, project_id: str) -> dict[str, Any]:
        status, payload = self.request("GET", f"/api/projects/{project_id}")
        if status != 200 or not isinstance(payload, dict):
            raise AssertionError(f"读项目 {project_id} 失败：HTTP {status}")
        return payload

    def first_list_id(self, project_id: str) -> str:
        snap = self.project_snapshot(project_id)
        lists = snap.get("lists") or []
        assert lists, f"项目 {project_id} 没有默认列表"
        return str(lists[0]["id"])

    def create_task(
        self,
        project_id: str,
        list_id: str,
        title: str,
        owner: str = "",
        kind: str = "",
        workflow_status: str = "",
        handler: str = "",
    ) -> dict[str, Any]:
        body: dict[str, Any] = {
            "list_id": list_id,
            "title": title,
            "actor": "e2e",
        }
        if owner:
            body["owner"] = owner
        if kind:
            body["kind"] = kind
        if workflow_status:
            body["workflow_status"] = workflow_status
        if handler:
            body["handler"] = handler
        status, payload = self.request(
            "POST", f"/api/projects/{project_id}/tasks", body
        )
        if status != 200 or not isinstance(payload, dict):
            raise AssertionError(f"建任务失败：HTTP {status} {payload}")
        return payload

    def update_task(
        self, task_id: str, patch: dict[str, Any]
    ) -> dict[str, Any]:
        status, payload = self.request(
            "PUT", f"/api/projects/tasks/{task_id}", patch
        )
        if status != 200 or not isinstance(payload, dict):
            raise AssertionError(
                f"改任务 {task_id} 失败：HTTP {status} {payload}"
            )
        return payload

    # ---------- 杂项 ----------

    def agent_models(self) -> dict[str, Any]:
        status, payload = self.request("GET", "/api/agent/models")
        if status != 200 or not isinstance(payload, dict):
            raise AssertionError(f"GET /api/agent/models 失败：HTTP {status}")
        return payload

    def health(self) -> dict[str, Any]:
        status, payload = self.request("GET", "/health")
        if status != 200 or not isinstance(payload, dict):
            raise AssertionError(f"GET /health 失败：HTTP {status}")
        return payload


def wait_until(
    probe, timeout_s: float, interval_s: float = 0.5, desc: str = "条件"
) -> Any:
    """轮询直到 probe() 返回真值（返回该值）；超时抛 AssertionError。"""
    deadline = time.time() + timeout_s
    last: Any = None
    while time.time() < deadline:
        last = probe()
        if last:
            return last
        time.sleep(interval_s)
    raise AssertionError(f"等待{desc}超时（{timeout_s}s）")
