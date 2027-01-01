#!/usr/bin/env bash
# Install the portable `astmora-app-dev` skill into all detected AI coding agents & Astmora Workbench.
#
# Usage:
#   bash astmora-apps/skills/astmora-app-dev/scripts/install-skill.sh [--workspace /path/to/workspace]
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SKILL_SRC="$(cd "${SCRIPT_DIR}/.." && pwd)"
SKILL_NAME="astmora-app-dev"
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

install_to() {
  local target_base="$1"
  local label="$2"
  local dst="${target_base}/${SKILL_NAME}"
  mkdir -p "$target_base"
  if [[ "$(cd "$SKILL_SRC" && pwd)" == "$(cd "$dst" 2>/dev/null && pwd || echo "")" ]]; then
    echo "[skip] ${label}: source and destination are identical (${dst})"
    return
  fi
  rm -rf "${dst}.tmp"
  cp -R "$SKILL_SRC" "${dst}.tmp"
  chmod +x "${dst}.tmp/scripts/astmora_app_tool.py" "${dst}.tmp/scripts/install-skill.sh" 2>/dev/null || true
  rm -rf "$dst"
  mv "${dst}.tmp" "$dst"
  echo "[ok]   installed ${SKILL_NAME} -> ${dst} (${label})"
}

install_astmora_plugin() {
  local target_base="$1"
  local label="$2"
  local dst="${target_base}/${SKILL_NAME}"
  mkdir -p "$target_base"
  rm -rf "${dst}.tmp"
  mkdir -p "${dst}.tmp"
  cp "${SKILL_SRC}/PLUGIN.yaml" "${SKILL_SRC}/SKILL.md" "${dst}.tmp/"
  cp -R "${SKILL_SRC}/references" "${SKILL_SRC}/templates" "${dst}.tmp/"
  rm -rf "$dst"
  mv "${dst}.tmp" "$dst"
  echo "[ok]   installed ${SKILL_NAME} plugin -> ${dst} (${label})"
}

INSTALLED=0

# 1. Astmora Workbench native plugin directory (`_ai/plugins/`, PLUGIN.yaml + SKILL.md)
if [[ -n "$WORKSPACE_DIR" ]]; then
  install_astmora_plugin "${WORKSPACE_DIR}/_ai/plugins" "Astmora Workbench Plugin"
  rm -rf "${WORKSPACE_DIR}/_ai/skills/${SKILL_NAME}" 2>/dev/null || true
  INSTALLED=$((INSTALLED + 1))
elif [[ -d "${HOME}/ai-workbench/workspace/_ai/plugins" ]]; then
  install_astmora_plugin "${HOME}/ai-workbench/workspace/_ai/plugins" "Astmora Workbench Plugin"
  rm -rf "${HOME}/ai-workbench/workspace/_ai/skills/${SKILL_NAME}" 2>/dev/null || true
  INSTALLED=$((INSTALLED + 1))
fi

# 2. Antigravity / Gemini CLI (`~/.gemini/skills`)
if [[ -d "${HOME}/.gemini" ]]; then
  install_to "${HOME}/.gemini/skills" "Antigravity / Gemini"
  INSTALLED=$((INSTALLED + 1))
fi

# 3. Claude Code (`~/.claude/skills`)
if [[ -d "${HOME}/.claude" ]]; then
  install_to "${HOME}/.claude/skills" "Claude Code"
  INSTALLED=$((INSTALLED + 1))
fi

# 4. Codex (`~/.codex/skills`)
if [[ -d "${HOME}/.codex" ]]; then
  install_to "${HOME}/.codex/skills" "Codex"
  INSTALLED=$((INSTALLED + 1))
fi

# 5. OpenCode (`~/.config/opencode/skills`)
if [[ -d "${HOME}/.config/opencode" ]]; then
  install_to "${HOME}/.config/opencode/skills" "OpenCode"
  INSTALLED=$((INSTALLED + 1))
fi

if (( INSTALLED == 0 )); then
  install_to "${HOME}/.astmora/skills" "Astmora Global Skills"
fi

echo "Done! Mention '开发 Astmora 应用' or invoke skill '${SKILL_NAME}' in your AI agent to start co-creating."
