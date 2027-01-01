#!/usr/bin/env python3
"""Repository security & operational hygiene gate for CI.

Checks:
1. No real private key PEM blocks or live cloud/provider API keys committed in git-tracked files.
2. `scripts/sealed_graders.sha256` exists (when present in workspace) and is well-formed.
3. All `deploy/scripts/*.sh` scripts pass `bash -n` syntax validation.
4. No generated `dist/` bundles or local SQLite `.db` files tracked in git.

Zero third-party dependencies (Python 3 stdlib only). Exits non-zero on violation.
"""

from __future__ import annotations

import pathlib
import re
import subprocess
import sys

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]

SECRET_PATTERNS: list[tuple[str, re.Pattern[str]]] = [
    (
        "Private Key PEM block",
        re.compile(
            r"-----BEGIN (?:RSA |EC |DSA |OPENSSH |PGP )?PRIVATE KEY-----(?:\\r?\\n|\r?\n)[A-Za-z0-9+/=]{24,}"
        ),
    ),
    ("AWS Access Key ID", re.compile(r"\bAKIA[0-9A-Z]{16}\b")),
    ("GitHub Classic PAT", re.compile(r"\bghp_[A-Za-z0-9]{36}\b")),
    ("GitHub Fine-Grained PAT", re.compile(r"\bgithub_pat_[A-Za-z0-9_]{30,}\b")),
    ("Anthropic Live API Key", re.compile(r"\bsk-ant-api03-[A-Za-z0-9\-_]{20,}\b")),
    ("OpenAI Project Key", re.compile(r"\bsk-proj-[A-Za-z0-9\-_]{20,}\b")),
    ("Stripe Live Secret Key", re.compile(r"\bsk_live_[A-Za-z0-9]{20,}\b")),
]

IGNORED_SECRET_PATH_PARTS = (
    "/tests/",
    "/testdata/",
    "test_",
    ".test.",
    "check_repo_hygiene.py",
    "Cargo.lock",
    "pnpm-lock.yaml",
    "package-lock.json",
)

FORBIDDEN_TRACKED_RE = [
    re.compile(r"(^|/)astmora-hub/web/dist/"),
    re.compile(r"(^|/)astmora-app/clients/app/dist/"),
    re.compile(r"\.(?:db|db-wal|db-shm|sqlite|sqlite3|jks|keystore)$"),
    re.compile(r"(^|/)keystore\.properties$"),
]


def git_tracked_files() -> list[pathlib.Path]:
    res = subprocess.run(
        ["git", "ls-files", "-z"],
        cwd=REPO_ROOT,
        capture_output=True,
        check=True,
    )
    out: list[pathlib.Path] = []
    for raw in res.stdout.split(b"\0"):
        if not raw:
            continue
        rel = raw.decode("utf-8", errors="replace")
        out.append(REPO_ROOT / rel)
    return out


def main() -> int:
    errors: list[str] = []
    tracked = git_tracked_files()

    for path in tracked:
        rel = str(path.relative_to(REPO_ROOT))
        for pat in FORBIDDEN_TRACKED_RE:
            if pat.search(rel):
                errors.append(f"Forbidden tracked artifact/secret file: {rel}")

        if not path.is_file() or path.stat().st_size > 2 * 1024 * 1024:
            continue
        if any(part in rel for part in IGNORED_SECRET_PATH_PARTS):
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue
        if path.suffix == ".rs":
            cfg_test = text.find("#[cfg(test)]")
            if cfg_test != -1:
                text = text[:cfg_test]
        for label, regex in SECRET_PATTERNS:
            for m in regex.finditer(text):
                line_no = text.count("\n", 0, m.start()) + 1
                line_start = text.rfind("\n", 0, m.start()) + 1
                line_end = text.find("\n", m.start())
                line = text[line_start : (line_end if line_end != -1 else len(text))]
                if any(tok in line for tok in ("EXAMPLE", "DUMMY", "MOCK", "REDACTED")):
                    continue
                errors.append(f"Potential secret ({label}) in {rel}:{line_no}")

    sealed_file = REPO_ROOT / "scripts" / "sealed_graders.sha256"
    if sealed_file.is_file():
        for idx, line in enumerate(sealed_file.read_text(encoding="utf-8").splitlines(), start=1):
            stripped = line.strip()
            if not stripped or stripped.startswith("#"):
                continue
            if not re.match(r"^[0-9a-f]{64}  \S+", stripped):
                errors.append(
                    f"Malformed entry in scripts/sealed_graders.sha256:{idx}: {stripped[:60]}"
                )

    sh_count = 0
    for sh_dir in (REPO_ROOT / "deploy" / "scripts", REPO_ROOT / "scripts"):
        if sh_dir.exists():
            for sh in sorted(sh_dir.glob("*.sh")):
                sh_count += 1
                proc = subprocess.run(["bash", "-n", str(sh)], capture_output=True, text=True)
                if proc.returncode != 0:
                    errors.append(
                        f"Shell syntax error in {sh.relative_to(REPO_ROOT)}: {proc.stderr.strip()}"
                    )

    print(
        f"Repo Hygiene Check: scanned {len(tracked)} tracked files, validated {sh_count} deploy shell script(s)."
    )
    if errors:
        print(f"\nFAILED ({len(errors)} issue(s)):", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    print("OK: No leaked secrets, forbidden artifacts, or shell syntax errors found.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
