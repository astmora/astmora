#!/usr/bin/env bash
# Astmora Server SQLite & Config Online Hot-Backup Script
#
# Performs WAL-safe online backups of all SQLite databases inside an
# astmora-server data/config/workspace tree (config.db, memory.db, library.db,
# channels.db, groups.db, triggers.db, apps.db, etc.) plus non-DB metadata,
# runs `PRAGMA integrity_check` on every copied database, packages them into a
# timestamped `.tar.gz`, and prunes backups older than RETENTION_DAYS.
#
# Usage:
#   ./deploy/scripts/backup_server_data.sh <source_dir> <backup_dir> [retention_days]
# Example:
#   ./deploy/scripts/backup_server_data.sh /var/lib/astmora /var/backups/astmora-server 14

set -euo pipefail

SOURCE_DIR="${1:-}"
BACKUP_DIR="${2:-}"
RETENTION_DAYS="${3:-14}"

if [[ -z "$SOURCE_DIR" || -z "$BACKUP_DIR" ]]; then
  echo "Usage: $0 <source_dir> <backup_dir> [retention_days]" >&2
  exit 2
fi

if [[ ! -d "$SOURCE_DIR" ]]; then
  echo "ERROR: source directory not found: $SOURCE_DIR" >&2
  exit 1
fi

if ! command -v sqlite3 >/dev/null 2>&1; then
  echo "ERROR: sqlite3 CLI is required for WAL-safe online hot backup" >&2
  exit 1
fi

mkdir -p "$BACKUP_DIR"
STAMP="$(date -u +%Y%m%d-%H%M%S)"
STAGE_DIR="$(mktemp -d "${BACKUP_DIR}/.stage-server-${STAMP}-XXXXXX")"
ARCHIVE_PATH="${BACKUP_DIR}/astmora-server-${STAMP}.tar.gz"

cleanup() {
  rm -rf "$STAGE_DIR"
}
trap cleanup EXIT

DB_COUNT=0
while IFS= read -r -d '' db_file; do
  rel_path="${db_file#"$SOURCE_DIR"/}"
  target_path="${STAGE_DIR}/${rel_path}"
  mkdir -p "$(dirname "$target_path")"
  sqlite3 "$db_file" ".timeout 10000" ".backup '${target_path}'"
  check="$(sqlite3 "$target_path" "PRAGMA integrity_check;")"
  if [[ "$check" != "ok" ]]; then
    echo "ERROR: integrity_check failed for ${rel_path}: ${check}" >&2
    exit 1
  fi
  DB_COUNT=$((DB_COUNT + 1))
done < <(find "$SOURCE_DIR" -maxdepth 4 -type f \( -name "*.db" -o -name "*.sqlite" -o -name "*.sqlite3" \) -print0)

# Copy small JSON/TOML/YAML config manifests (excluding caches/logs/media blobs)
while IFS= read -r -d '' cfg_file; do
  rel_path="${cfg_file#"$SOURCE_DIR"/}"
  target_path="${STAGE_DIR}/${rel_path}"
  mkdir -p "$(dirname "$target_path")"
  cp -p "$cfg_file" "$target_path"
done < <(find "$SOURCE_DIR" -maxdepth 3 -type f \( -name "*.json" -o -name "*.toml" -o -name "*.yaml" -o -name "*.yml" -o -name "*.env" \) -size -5M -print0)

tar -C "$STAGE_DIR" -czf "$ARCHIVE_PATH" .
chmod 0600 "$ARCHIVE_PATH"

if [[ "$RETENTION_DAYS" =~ ^[0-9]+$ ]] && [[ "$RETENTION_DAYS" -gt 0 ]]; then
  find "$BACKUP_DIR" -maxdepth 1 -type f -name "astmora-server-*.tar.gz" -mtime +"$RETENTION_DAYS" -delete
fi

echo "OK: backed up ${DB_COUNT} verified SQLite DB(s) + config files -> ${ARCHIVE_PATH}"
