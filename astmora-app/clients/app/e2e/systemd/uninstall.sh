#!/usr/bin/env bash
# 卸载 Astmora e2e 夜间回归 user 单元。
set -euo pipefail
systemctl --user disable --now astmora-e2e.timer 2>/dev/null || true
rm -f "$HOME/.config/systemd/user/astmora-e2e.service" \
      "$HOME/.config/systemd/user/astmora-e2e.timer"
systemctl --user daemon-reload
echo "已卸载 astmora-e2e timer/service。"
