#!/usr/bin/env python3
"""Deterministic CLI for the bundled `project-board` HTML plugin.

Reads and updates `/api/plugins/project-board/data/state` with optimistic concurrency
(`expected_version`) so AI agents and the sandboxed HTML Kanban UI share state safely.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone
from typing import Any, Callable
import uuid

PLUGIN_ID = "project-board"
DATA_KEY = "state"
VALID_STATUSES = ("backlog", "todo", "in_progress", "review", "done")
VALID_PRIORITIES = ("P0", "P1", "P2", "P3")
MAX_CONFLICT_RETRIES = 4


def utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def default_state() -> dict[str, Any]:
    return {
        "schema_version": 1,
        "activeProjectId": "proj_default",
        "projects": [
            {
                "id": "proj_default",
                "name": "默认项目",
                "key": "PM",
                "description": "个人与 AI 智能体协同任务看板",
                "createdAt": utc_now(),
            }
        ],
        "cards": [],
    }


def make_headers() -> dict[str, str]:
    headers = {"Accept": "application/json", "Content-Type": "application/json"}
    token = os.environ.get("ASTMORA_API_TOKEN") or os.environ.get("ASTMORA_WEB_TOKEN")
    if token:
        headers["Authorization"] = f"Bearer {token.strip()}"
    return headers


def api_url(api_base: str) -> str:
    base = api_base.rstrip("/")
    return f"{base}/api/plugins/{PLUGIN_ID}/data/{DATA_KEY}"


def fetch_state(api_base: str) -> tuple[dict[str, Any], int]:
    req = urllib.request.Request(api_url(api_base), headers=make_headers(), method="GET")
    try:
        with urllib.request.urlopen(req, timeout=10) as resp:
            payload = json.loads(resp.read().decode("utf-8"))
            entry = payload.get("entry") or {}
            value = entry.get("value")
            version = int(entry.get("version") or 0)
            if not isinstance(value, dict):
                value = default_state()
            value.setdefault("schema_version", 1)
            value.setdefault("projects", default_state()["projects"])
            value.setdefault("cards", [])
            value.setdefault(
                "activeProjectId",
                value["projects"][0]["id"] if value["projects"] else "proj_default",
            )
            return value, version
    except urllib.error.HTTPError as err:
        if err.code == 404:
            return default_state(), 0
        body = err.read().decode("utf-8", errors="replace")
        raise RuntimeError(f"GET {api_url(api_base)} failed ({err.code}): {body}") from err


def put_state(api_base: str, state: dict[str, Any], expected_version: int) -> tuple[dict[str, Any], int]:
    body = json.dumps(
        {"value": state, "expected_version": expected_version},
        ensure_ascii=False,
    ).encode("utf-8")
    req = urllib.request.Request(
        api_url(api_base),
        data=body,
        headers=make_headers(),
        method="PUT",
    )
    with urllib.request.urlopen(req, timeout=10) as resp:
        payload = json.loads(resp.read().decode("utf-8"))
        entry = payload.get("entry") or {}
        return entry.get("value", state), int(entry.get("version") or (expected_version + 1))


def mutate_state(
    api_base: str,
    mutator: Callable[[dict[str, Any]], Any],
) -> tuple[dict[str, Any], int, Any]:
    for attempt in range(MAX_CONFLICT_RETRIES):
        state, version = fetch_state(api_base)
        result = mutator(state)
        try:
            saved_state, next_version = put_state(api_base, state, version)
            return saved_state, next_version, result
        except urllib.error.HTTPError as err:
            if err.code == 409 and attempt + 1 < MAX_CONFLICT_RETRIES:
                time.sleep(0.05 * (attempt + 1))
                continue
            body = err.read().decode("utf-8", errors="replace")
            raise RuntimeError(f"PUT {api_url(api_base)} failed ({err.code}): {body}") from err
    raise RuntimeError("Exceeded optimistic concurrency retries")


def resolve_project_id(state: dict[str, Any], requested: str | None) -> str:
    if requested:
        for proj in state.get("projects", []):
            if proj.get("id") == requested or proj.get("key") == requested:
                return str(proj["id"])
        raise ValueError(f"Project '{requested}' not found")
    active = state.get("activeProjectId")
    if active and any(p.get("id") == active for p in state.get("projects", [])):
        return str(active)
    projects = state.get("projects") or []
    if not projects:
        raise ValueError("No projects exist")
    return str(projects[0]["id"])


def cmd_list_projects(api_base: str, _args: argparse.Namespace) -> dict[str, Any]:
    state, version = fetch_state(api_base)
    return {
        "ok": True,
        "version": version,
        "activeProjectId": state.get("activeProjectId"),
        "projects": state.get("projects", []),
    }


def cmd_create_project(api_base: str, args: argparse.Namespace) -> dict[str, Any]:
    name = args.name.strip()
    if not name:
        raise ValueError("Project name cannot be empty")
    key = (args.key or name[:4]).strip().upper() or "PRJ"

    def mut(state: dict[str, Any]) -> dict[str, Any]:
        proj = {
            "id": f"proj_{uuid.uuid4().hex[:8]}",
            "name": name,
            "key": key,
            "description": (args.description or "").strip(),
            "createdAt": utc_now(),
        }
        state.setdefault("projects", []).append(proj)
        state["activeProjectId"] = proj["id"]
        return proj

    _, version, proj = mutate_state(api_base, mut)
    return {"ok": True, "version": version, "project": proj}


def cmd_list_cards(api_base: str, args: argparse.Namespace) -> dict[str, Any]:
    state, version = fetch_state(api_base)
    cards = list(state.get("cards", []))
    if args.project:
        pid = resolve_project_id(state, args.project)
        cards = [c for c in cards if c.get("projectId") == pid]
    if args.status:
        cards = [c for c in cards if c.get("status") == args.status]
    if args.assignee:
        cards = [c for c in cards if c.get("assignee") == args.assignee]
    return {"ok": True, "version": version, "count": len(cards), "cards": cards}


def cmd_add_card(api_base: str, args: argparse.Namespace) -> dict[str, Any]:
    title = args.title.strip()
    if not title:
        raise ValueError("Card title cannot be empty")
    status = args.status
    if status not in VALID_STATUSES:
        raise ValueError(f"Invalid status '{status}'")
    priority = args.priority
    if priority not in VALID_PRIORITIES:
        raise ValueError(f"Invalid priority '{priority}'")
    tags = [t.strip() for t in (args.tags or "").split(",") if t.strip()]

    def mut(state: dict[str, Any]) -> dict[str, Any]:
        pid = resolve_project_id(state, args.project)
        now = utc_now()
        card = {
            "id": f"card_{uuid.uuid4().hex[:8]}",
            "projectId": pid,
            "title": title,
            "description": (args.description or "").strip(),
            "status": status,
            "priority": priority,
            "assignee": (args.assignee or "").strip(),
            "tags": tags,
            "dueDate": (args.due or "").strip(),
            "checklist": [],
            "comments": [],
            "linkedJobId": "",
            "createdAt": now,
            "updatedAt": now,
        }
        state.setdefault("cards", []).append(card)
        return card

    _, version, card = mutate_state(api_base, mut)
    return {"ok": True, "version": version, "card": card}


def cmd_move_card(api_base: str, args: argparse.Namespace) -> dict[str, Any]:
    if args.status not in VALID_STATUSES:
        raise ValueError(f"Invalid status '{args.status}'")

    def mut(state: dict[str, Any]) -> dict[str, Any]:
        for card in state.get("cards", []):
            if card.get("id") == args.id:
                card["status"] = args.status
                card["updatedAt"] = utc_now()
                if args.comment and args.comment.strip():
                    card.setdefault("comments", []).append(
                        {
                            "id": f"cmt_{uuid.uuid4().hex[:8]}",
                            "author": "agent",
                            "text": args.comment.strip(),
                            "createdAt": utc_now(),
                        }
                    )
                return card
        raise ValueError(f"Card '{args.id}' not found")

    _, version, card = mutate_state(api_base, mut)
    return {"ok": True, "version": version, "card": card}


def cmd_comment_card(api_base: str, args: argparse.Namespace) -> dict[str, Any]:
    text = args.text.strip()
    if not text:
        raise ValueError("Comment text cannot be empty")

    def mut(state: dict[str, Any]) -> dict[str, Any]:
        for card in state.get("cards", []):
            if card.get("id") == args.id:
                comment = {
                    "id": f"cmt_{uuid.uuid4().hex[:8]}",
                    "author": (args.author or "agent").strip() or "agent",
                    "text": text,
                    "createdAt": utc_now(),
                }
                card.setdefault("comments", []).append(comment)
                card["updatedAt"] = utc_now()
                return card
        raise ValueError(f"Card '{args.id}' not found")

    _, version, card = mutate_state(api_base, mut)
    return {"ok": True, "version": version, "card": card}


def cmd_summary(api_base: str, args: argparse.Namespace) -> dict[str, Any]:
    state, version = fetch_state(api_base)
    pid = resolve_project_id(state, args.project) if args.project else None
    cards = [c for c in state.get("cards", []) if not pid or c.get("projectId") == pid]
    by_status = {s: 0 for s in VALID_STATUSES}
    by_priority = {p: 0 for p in VALID_PRIORITIES}
    for c in cards:
        st = c.get("status", "todo")
        pr = c.get("priority", "P2")
        by_status[st] = by_status.get(st, 0) + 1
        by_priority[pr] = by_priority.get(pr, 0) + 1
    return {
        "ok": True,
        "version": version,
        "projectId": pid,
        "totalCards": len(cards),
        "byStatus": by_status,
        "byPriority": by_priority,
        "projects": state.get("projects", []),
    }


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Manage Astmora project-board plugin state")
    parser.add_argument(
        "--api-base",
        default=os.environ.get("ASTMORA_API_BASE", "http://127.0.0.1:8000"),
        help="Astmora server base URL (default: http://127.0.0.1:8000)",
    )
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("list-projects", help="List all projects")

    p_cp = sub.add_parser("create-project", help="Create a new project")
    p_cp.add_argument("--name", required=True)
    p_cp.add_argument("--key", default="")
    p_cp.add_argument("--description", default="")

    p_lc = sub.add_parser("list-cards", help="List cards")
    p_lc.add_argument("--project", default=None)
    p_lc.add_argument("--status", choices=VALID_STATUSES, default=None)
    p_lc.add_argument("--assignee", default=None)

    p_ac = sub.add_parser("add-card", help="Add a card")
    p_ac.add_argument("--project", default=None)
    p_ac.add_argument("--title", required=True)
    p_ac.add_argument("--description", default="")
    p_ac.add_argument("--status", choices=VALID_STATUSES, default="todo")
    p_ac.add_argument("--priority", choices=VALID_PRIORITIES, default="P2")
    p_ac.add_argument("--assignee", default="")
    p_ac.add_argument("--tags", default="")
    p_ac.add_argument("--due", default="")

    p_mc = sub.add_parser("move-card", help="Update card status")
    p_mc.add_argument("--id", required=True)
    p_mc.add_argument("--status", choices=VALID_STATUSES, required=True)
    p_mc.add_argument("--comment", default="")

    p_cc = sub.add_parser("comment-card", help="Append a comment to a card")
    p_cc.add_argument("--id", required=True)
    p_cc.add_argument("--text", required=True)
    p_cc.add_argument("--author", default="agent")

    p_sum = sub.add_parser("summary", help="Summarize cards across statuses and priorities")
    p_sum.add_argument("--project", default=None)

    return parser


def main() -> int:
    parser = build_parser()
    args = parser.parse_args()
    handlers = {
        "list-projects": cmd_list_projects,
        "create-project": cmd_create_project,
        "list-cards": cmd_list_cards,
        "add-card": cmd_add_card,
        "move-card": cmd_move_card,
        "comment-card": cmd_comment_card,
        "summary": cmd_summary,
    }
    try:
        out = handlers[args.command](args.api_base, args)
        print(json.dumps(out, ensure_ascii=False, indent=2))
        return 0
    except Exception as exc:  # noqa: BLE001
        print(json.dumps({"ok": False, "error": str(exc)}, ensure_ascii=False), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
