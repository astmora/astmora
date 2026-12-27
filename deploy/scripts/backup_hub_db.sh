#!/usr/bin/env bash
# Online SQLite backup + integrity verification + retention pruning for astmora-hub / astmora-server.
#
# Usage:
#   ./deploy/scripts/backup_hub_db.sh /var/lib/astmora-hub/data/astmora-hub.db [/var/backups/astmora-hub] [retention_count]
#
# Example cron (daily at 03:30 UTC, keep 14 snapshots):
#   30 3 * * * /opt/astmora/deploy/scripts/backup_hub_db.sh /var/lib/astmora-hub/data/astmora-hub.db /var/backups/astmora-hub 14

set -euo pipefail

DB_PATH="${1:-${ASTMORA_HUB_DB:-/var/lib/astmora-hub/data/astmora-hub.db}}"
BACKUP_DIR="${2:-${ASTMORA_BACKUP_DIR:-$(dirname "$DB_PATH")/backups}}"
RETENTION="${3:-${ASTMORA_BACKUP_RETENTION:-14}}"

if [[ ! -f "$DB_PATH" ]]; then
  echo "[backup] ERROR: SQLite database not found: $DB_PATH" >&2
  exit 1
fi

mkdir -p "$BACKUP_DIR"
TS="$(date -u +%Y%m%dT%H%M%SZ)"
BASE="$(basename "$DB_PATH" .db)"
TMP_OUT="${BACKUP_DIR}/${BASE}-${TS}.db.tmp"
FINAL_OUT="${BACKUP_DIR}/${BASE}-${TS}.db"

python3 - "$DB_PATH" "$TMP_OUT" <<'PY'
import sqlite3, sys

src_path, dst_path = sys.argv[1], sys.argv[2]
with sqlite3.connect(f"file:{src_path}?mode=ro", uri=True, timeout=30.0) as src:
    with sqlite3.connect(dst_path) as dst:
        src.backup(dst)

with sqlite3.connect(dst_path) as chk:
    res = chk.execute("PRAGMA integrity_check;").fetchone()
    if not res or res[0] != "ok":
        raise SystemExit(f"integrity_check failed: {res}")
PY

chmod 0600 "$TMP_OUT"
mv -f "$TMP_OUT" "$FINAL_OUT"
echo "[backup] OK: verified snapshot written to $FINAL_OUT ($(stat -c%s "$FINAL_OUT" 2>/dev/null || wc -c < "$FINAL_OUT") bytes)"

# Prune older backups beyond RETENTION
if [[ "$RETENTION" =~ ^[0-9]+$ ]] && (( RETENTION > 0 )); then
  mapfile -t OLD_FILES < <(ls -1t "${BACKUP_DIR}/${BASE}-"*.db 2>/dev/null | tail -n +"$((RETENTION + 1))" || true)
  for old in "${OLD_FILES[@]}"; do
    rm -f "$old"
    echo "[backup] pruned old snapshot: $old"
  done
fi
