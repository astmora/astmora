#!/usr/bin/env python3
"""Advisory after_tool hook: nudges updating `.astmora/docs/deploy.md` when deploy/env configs change."""
from __future__ import annotations

import json
import re
import sys

DEPLOY_PATH_RE = re.compile(
    r"(?:^|/)(?:deploy/|docker-compose[^/]*\.ya?ml$|compose[^/]*\.ya?ml$|"
    r"Dockerfile(?:\.[^/]+)?$|nginx/|caddyfile$|Caddyfile$|\.env(?:\.[^/]+)?\.example$|"
    r"scripts/(?:start-|deploy|backup|init-test-db)[^/]*\.sh$)",
    re.IGNORECASE,
)


def main() -> int:
    try:
        payload = json.load(sys.stdin)
    except Exception:
        print(json.dumps({"decision": "allow"}))
        return 0

    if not payload.get("tool_ok", True):
        print(json.dumps({"decision": "allow"}))
        return 0

    raw_path = payload.get("tool_path")
    if not raw_path and isinstance(payload.get("arguments"), dict):
        args = payload["arguments"]
        raw_path = args.get("path") or args.get("file_path") or args.get("target_path")

    if not isinstance(raw_path, str) or not raw_path.strip():
        print(json.dumps({"decision": "allow"}))
        return 0

    norm = raw_path.strip().replace("\\", "/")
    if "/.astmora/" in ("/" + norm.lstrip("./")):
        print(json.dumps({"decision": "allow"}))
        return 0

    if DEPLOY_PATH_RE.search(norm):
        hint = (
            f"Deployment/environment file `{norm}` was updated. "
            "If host/port/topology/startup commands changed, keep `.astmora/docs/deploy.md` in sync "
            "(without plaintext secrets)."
        )
        print(
            json.dumps(
                {
                    "decision": "enrich",
                    "merge_json": {"knowledge_curator_hint": hint},
                    "append_text": hint,
                },
                ensure_ascii=False,
            )
        )
        return 0

    print(json.dumps({"decision": "allow"}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
