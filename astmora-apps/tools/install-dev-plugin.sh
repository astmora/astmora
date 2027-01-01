#!/usr/bin/env bash
# Install the official `astmora-app-dev` plugin into Astmora Workbench (`_ai/plugins/`)
# and optionally export it (or any individual app's own `apps/<id>/SKILL.md`) to external
# AI coding tools (Antigravity, Claude Code, Codex, OpenCode).
#
# Usage:
#   bash astmora-apps/tools/install-dev-plugin.sh [--workspace /path/to/workspace]
set -euo pipefail

TOOLS_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APPS_REPO="$(cd "${TOOLS_DIR}/.." && pwd)"
MONO_ROOT="$(cd "${APPS_REPO}/.." && pwd)"
PLUGIN_NAME="astmora-app-dev"
PLUGIN_SRC="${MONO_ROOT}/astmora-plugins/plugins/${PLUGIN_NAME}"
WORKSPACE_DIR=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --workspace)
      WORKSPACE_DIR="${2:-}"
      shift 2
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

if [[ ! -f "${PLUGIN_SRC}/PLUGIN.yaml" ]]; then
  echo "error: canonical plugin not found at ${PLUGIN_SRC}" >&2
  exit 1
fi

install_astmora_plugin() {
  local target_base="$1"
  local label="$2"
  local dst="${target_base}/${PLUGIN_NAME}"
  mkdir -p "$target_base"
  rm -rf "${dst}.tmp"
  cp -R "$PLUGIN_SRC" "${dst}.tmp"
  rm -rf "$dst"
  mv "${dst}.tmp" "$dst"
  echo "[ok]   installed ${PLUGIN_NAME} -> ${dst} (${label})"
}

install_external_skill() {
  local target_base="$1"
  local label="$2"
  local dst="${target_base}/${PLUGIN_NAME}"
  mkdir -p "$target_base"
  rm -rf "${dst}.tmp"
  cp -R "$PLUGIN_SRC" "${dst}.tmp"
  mkdir -p "${dst}.tmp/scripts/sdk/server"
  install -m 0755 "${TOOLS_DIR}/astmora_app_tool.py" "${dst}.tmp/scripts/astmora_app_tool.py"
  cp -R "${TOOLS_DIR}/sdk/." "${dst}.tmp/scripts/sdk/"
  rm -rf "$dst"
  mv "${dst}.tmp" "$dst"
  echo "[ok]   exported ${PLUGIN_NAME} -> ${dst} (${label})"
}

# 1. Astmora Workbench native plugin directory (`_ai/plugins/`)
if [[ -n "$WORKSPACE_DIR" ]]; then
  install_astmora_plugin "${WORKSPACE_DIR}/_ai/plugins" "Astmora Workbench Plugin"
  rm -rf "${WORKSPACE_DIR}/_ai/skills/${PLUGIN_NAME}" 2>/dev/null || true
elif [[ -d "${HOME}/ai-workbench/workspace/_ai/plugins" ]]; then
  install_astmora_plugin "${HOME}/ai-workbench/workspace/_ai/plugins" "Astmora Workbench Plugin"
  rm -rf "${HOME}/ai-workbench/workspace/_ai/skills/${PLUGIN_NAME}" 2>/dev/null || true
fi

# 2. External AI coding tools (they read SKILL.md from their own skills/ folder)
[[ -d "${HOME}/.gemini" ]] && install_external_skill "${HOME}/.gemini/skills" "Antigravity / Gemini"
[[ -d "${HOME}/.claude" ]] && install_external_skill "${HOME}/.claude/skills" "Claude Code"
[[ -d "${HOME}/.codex" ]] && install_external_skill "${HOME}/.codex/skills" "Codex"
[[ -d "${HOME}/.config/opencode" ]] && install_external_skill "${HOME}/.config/opencode/skills" "OpenCode"

echo "Done! Astmora loads '${PLUGIN_NAME}' from _ai/plugins/; each app's own SKILL.md stays inside apps/<id>/SKILL.md."
