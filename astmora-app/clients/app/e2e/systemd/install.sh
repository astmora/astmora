#!/usr/bin/env bash
# Astmora e2e 夜间回归：systemd user 单元安装（工单 #77）。
# 用法：bash e2e/systemd/install.sh
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
E2E_DIR="$(dirname "$SCRIPT_DIR")"                 # .../clients/app/e2e
APP_DIR="$(dirname "$E2E_DIR")"                    # .../clients/app
RUNNER="$E2E_DIR/run_e2e.py"
FILER="$SCRIPT_DIR/file_failure_issue.py"

if [[ ! -f "$RUNNER" ]]; then
  echo "未找到 $RUNNER" >&2
  exit 1
fi
if ! command -v systemctl >/dev/null 2>&1; then
  echo "未检测到 systemctl（非 systemd 环境），夜间 timer 不可用" >&2
  exit 1
fi

mkdir -p "$HOME/.config/systemd/user"

cat > "$HOME/.config/systemd/user/astmora-e2e.service" <<EOF
[Unit]
Description=Astmora e2e nightly regression (M3-E1 #77)
After=network-online.target
OnFailure=astmora-e2e-file.service

[Service]
Type=oneshot
WorkingDirectory=$APP_DIR
ExecStart=/usr/bin/env python3 $RUNNER
TimeoutStartSec=1200
EOF

cat > "$HOME/.config/systemd/user/astmora-e2e-file.service" <<EOF
[Unit]
Description=File e2e regression issue for failed Astmora e2e run

[Service]
Type=oneshot
Environment=E2E_REPORT=$E2E_DIR/.reports/e2e-report.md
# 退出码传递（#92 修复）：不传 CLI 码——systemd 会给 OnFailure 单元注入
# \$EXIT_STATUS（主命令数字退出码）环境变量，filer 自行读取；信号击杀等
# 无数字码场景按环境故障（exit 2）处理。旧版硬编码 --exit-code 3 曾把
# 环境故障伪装成「用例红」触发假提单。
ExecStart=/usr/bin/env python3 $FILER
EOF

cat > "$HOME/.config/systemd/user/astmora-e2e.timer" <<EOF
[Unit]
Description=Nightly Astmora e2e regression timer

[Timer]
OnCalendar=*-*-* 03:00:30
RandomizedDelaySec=600
Persistent=true

[Install]
WantedBy=timers.target
EOF

systemctl --user daemon-reload
systemctl --user enable --now astmora-e2e.timer

echo "已安装并启用："
echo "  astmora-e2e.timer  （每夜 03:00:30 + 随机 0-10 分钟延迟）"
echo "  astmora-e2e-file.service （OnFailure 自动提单单元）"
echo "手动模拟夜间触发：systemctl --user start astmora-e2e.service"
echo "查看：systemctl --user status astmora-e2e.service / list-timers astmora-e2e.timer"
