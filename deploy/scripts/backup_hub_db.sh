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
DATA_DIR="$(dirname "$DB_PATH")"
TMP_OUT="${BACKUP_DIR}/${BASE}-${TS}.db.tmp"
FINAL_OUT="${BACKUP_DIR}/${BASE}-${TS}.db.gz"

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

gzip -c -6 "$TMP_OUT" > "${FINAL_OUT}.tmp"
rm -f "$TMP_OUT"
chmod 0600 "${FINAL_OUT}.tmp"
mv -f "${FINAL_OUT}.tmp" "$FINAL_OUT"
echo "[backup] OK: verified compressed snapshot written to $FINAL_OUT ($(stat -c%s "$FINAL_OUT" 2>/dev/null || wc -c < "$FINAL_OUT") bytes)"

# Back up Ed25519 Hub signing key & Web Gateway key alongside the DB snapshot (critical for DR:
# losing `hub-signing.key` invalidates all issued Ed25519 entitlement tokens).
KEY_DIR="${BACKUP_DIR}/keys-${TS}"
KEY_COUNT=0
for key_name in hub-signing.key web-gateway.key; do
  if [[ -f "${DATA_DIR}/${key_name}" ]]; then
    mkdir -p "$KEY_DIR"
    chmod 0700 "$KEY_DIR"
    install -m 0600 "${DATA_DIR}/${key_name}" "${KEY_DIR}/${key_name}"
    KEY_COUNT=$((KEY_COUNT + 1))
  fi
done
if (( KEY_COUNT > 0 )); then
  echo "[backup] OK: backed up ${KEY_COUNT} hub key file(s) to ${KEY_DIR}"
fi

# Prune older backups beyond RETENTION
if [[ "$RETENTION" =~ ^[0-9]+$ ]] && (( RETENTION > 0 )); then
  mapfile -t OLD_FILES < <(ls -1t "${BACKUP_DIR}/${BASE}-"*.db.gz "${BACKUP_DIR}/${BASE}-"*.db 2>/dev/null | tail -n +"$((RETENTION + 1))" || true)
  for old in "${OLD_FILES[@]}"; do
    rm -f "$old"
    echo "[backup] pruned old snapshot: $old"
  done
  mapfile -t OLD_KEY_DIRS < <(ls -1dt "${BACKUP_DIR}/keys-"* 2>/dev/null | tail -n +"$((RETENTION + 1))" || true)
  for old_dir in "${OLD_KEY_DIRS[@]}"; do
    rm -rf "$old_dir"
    echo "[backup] pruned old key backup: $old_dir"
  done
fi

# Optional off-site replication over SSH (e.g. ASTMORA_BACKUP_REMOTE="root@72.249.200.130:/var/backups/astmora-hub")
if [[ -n "${ASTMORA_BACKUP_REMOTE:-}" ]]; then
  REMOTE_HOST="${ASTMORA_BACKUP_REMOTE%%:*}"
  REMOTE_DIR="${ASTMORA_BACKUP_REMOTE#*:}"
  ssh -o BatchMode=yes -o ConnectTimeout=10 "$REMOTE_HOST" "mkdir -p '${REMOTE_DIR}' && chmod 0700 '${REMOTE_DIR}'"
  scp -q -o BatchMode=yes -o ConnectTimeout=15 "$FINAL_OUT" "${REMOTE_HOST}:${REMOTE_DIR}/$(basename "$FINAL_OUT").tmp"
  ssh -o BatchMode=yes -o ConnectTimeout=10 "$REMOTE_HOST" \
    "chmod 0600 '${REMOTE_DIR}/$(basename "$FINAL_OUT").tmp' && mv -f '${REMOTE_DIR}/$(basename "$FINAL_OUT").tmp' '${REMOTE_DIR}/$(basename "$FINAL_OUT")'"
  if (( KEY_COUNT > 0 )) && [[ -d "$KEY_DIR" ]]; then
    scp -q -r -o BatchMode=yes -o ConnectTimeout=15 "$KEY_DIR" "${REMOTE_HOST}:${REMOTE_DIR}/"
    ssh -o BatchMode=yes -o ConnectTimeout=10 "$REMOTE_HOST" "chmod 0700 '${REMOTE_DIR}/$(basename "$KEY_DIR")' && chmod 0600 '${REMOTE_DIR}/$(basename "$KEY_DIR")'/*"
  fi
  if [[ "$RETENTION" =~ ^[0-9]+$ ]] && (( RETENTION > 0 )); then
    ssh -o BatchMode=yes -o ConnectTimeout=10 "$REMOTE_HOST" \
      "ls -1t '${REMOTE_DIR}/${BASE}-'*.db.gz 2>/dev/null | tail -n +$((RETENTION + 1)) | xargs -r rm -f; \
       ls -1dt '${REMOTE_DIR}/keys-'* 2>/dev/null | tail -n +$((RETENTION + 1)) | xargs -r rm -rf"
  fi
  echo "[backup] OK: replicated snapshot + keys off-site to ${ASTMORA_BACKUP_REMOTE}"
fi
