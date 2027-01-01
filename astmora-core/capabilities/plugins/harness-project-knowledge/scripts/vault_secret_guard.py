#!/usr/bin/env python3
"""Guard before_tool hook: prevents plaintext secrets or runtime-dir corruption in project vaults.

Only inspects writes/edits targeting `.astmora/` or `_ai/{memory,experiences}/`; all other
files fast-allow in <2ms.
"""
from __future__ import annotations

import json
import re
import sys

SECRET_PATTERNS = [
    ("PEM private key", re.compile(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----")),
    ("OpenAI/Anthropic style key", re.compile(r"\bsk-(?:proj-|ant-)?[A-Za-z0-9_-]{24,}\b")),
    ("GitHub PAT", re.compile(r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{30,}\b")),
    ("AWS Access Key ID", re.compile(r"\bAKIA[0-9A-Z]{16}\b")),
    ("Alibaba Cloud AK", re.compile(r"\bLTAI[A-Za-z0-9]{16,}\b")),
    (
        "Plaintext secret assignment",
        re.compile(
            r"(?i)\b(?:DB_PASSWORD|MYSQL_ROOT_PASSWORD|REDIS_PASSWORD|API_KEY|SECRET_KEY|"
            r"ACCESS_KEY_SECRET|PRIVATE_KEY|CLIENT_SECRET)\s*[:=]\s*['\"]?"
            r"(?!change[_-]?me|example|your[_-]|replace[_-]|placeholder|xxx|\*+|<[^>]+>|\$\{)"
            r"([A-Za-z0-9!@#$%^&*._-]{10,})['\"]?"
        ),
    ),
]


def _extract_paths_and_text(tool_name: str, args: dict) -> tuple[list[str], str]:
    paths: list[str] = []
    chunks: list[str] = []
    for k in ("path", "file_path", "target_path"):
        v = args.get(k)
        if isinstance(v, str) and v.strip():
            paths.append(v.strip().replace("\\", "/"))
    for k in ("content", "new_string", "replacement", "new_str", "patch", "diff"):
        v = args.get(k)
        if isinstance(v, str) and v:
            chunks.append(v)
    edits = args.get("edits")
    if isinstance(edits, list):
        for e in edits:
            if isinstance(e, dict):
                for ek in ("new_string", "replacement", "new_str", "content"):
                    ev = e.get(ek)
                    if isinstance(ev, str) and ev:
                        chunks.append(ev)
    if tool_name == "apply_patch":
        patch_text = "\n".join(chunks)
        for m in re.finditer(r"^\*\*\* (?:Add|Update|Delete) File:\s*(.+)$", patch_text, re.M):
            paths.append(m.group(1).strip().replace("\\", "/"))
    return paths, "\n".join(chunks)


def _is_vault_knowledge_path(path: str) -> bool:
    norm = "/" + path.lstrip("./")
    return (
        "/.astmora/docs/" in norm
        or "/.astmora/experiences/" in norm
        or norm.endswith("/.astmora/memory.md")
        or "/_ai/experiences/" in norm
        or "/_ai/memory/" in norm
    )


def _is_protected_runtime_path(path: str) -> bool:
    norm = "/" + path.lstrip("./")
    return "/.astmora/device.key" in norm or "/.astmora/rollback/" in norm


def main() -> int:
    try:
        payload = json.load(sys.stdin)
    except Exception:
        print(json.dumps({"decision": "allow"}))
        return 0

    tool_name = str(payload.get("tool_name") or "").strip().lower()
    args = payload.get("arguments")
    if not isinstance(args, dict):
        print(json.dumps({"decision": "allow"}))
        return 0

    paths, text = _extract_paths_and_text(tool_name, args)
    if not paths:
        print(json.dumps({"decision": "allow"}))
        return 0

    for p in paths:
        if _is_protected_runtime_path(p):
            print(
                json.dumps(
                    {
                        "decision": "deny",
                        "level": "high",
                        "reason": (
                            f"Refused to modify protected `.astmora` runtime artifact `{p}`. "
                            "Project knowledge belongs under `.astmora/{docs,experiences,memory.md}`."
                        ),
                    },
                    ensure_ascii=False,
                )
            )
            return 0

    if not any(_is_vault_knowledge_path(p) for p in paths):
        print(json.dumps({"decision": "allow"}))
        return 0

    for label, pattern in SECRET_PATTERNS:
        if pattern.search(text):
            print(
                json.dumps(
                    {
                        "decision": "deny",
                        "level": "high",
                        "reason": (
                            f"Blocked writing suspected plaintext secret ({label}) into project "
                            "knowledge vault Markdown. Store only the credential name / Vault "
                            "reference (e.g. `REDIS_PASSWORD` from `.env` or Vault key), never raw secrets."
                        ),
                    },
                    ensure_ascii=False,
                )
            )
            return 0

    print(json.dumps({"decision": "allow"}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
