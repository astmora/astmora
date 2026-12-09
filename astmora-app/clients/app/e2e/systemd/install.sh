#!/usr/bin/env bash
# Astmora e2e 夜间回归：systemd user 单元安装与漂移校验（工单 #77 / #102）。
# 用法：
#   bash e2e/systemd/install.sh          # 安装/更新单元、daemon-reload 并校验一致性
#   bash e2e/systemd/install.sh --check  # 只读校验已安装单元与生成版是否一致（零写入）
set -euo pipefail

CHECK_ONLY=0
if [[ "${1:-}" == "--check" ]]; then
  CHECK_ONLY=1
elif [[ -n "${1:-}" ]]; then
  echo "未知参数：$1（支持：无参数安装，或 --check 只读漂移校验）" >&2
  exit 2
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
E2E_DIR="$(dirname "$SCRIPT_DIR")"                 # .../clients/app/e2e
APP_DIR="$(dirname "$E2E_DIR")"                    # .../clients/app
RUNNER="$E2E_DIR/run_e2e.py"
FILER="$SCRIPT_DIR/file_failure_issue.py"
UNIT_DIR="${SYSTEMD_USER_DIR:-$HOME/.config/systemd/user}"
UNITS=(
  "astmora-e2e.service"
  "astmora-e2e-file.service"
  "astmora-e2e.timer"
)

if [[ ! -f "$RUNNER" ]]; then
  echo "未找到 $RUNNER" >&2
  exit 1
fi
if [[ "$CHECK_ONLY" -eq 0 ]] && ! command -v systemctl >/dev/null 2>&1; then
  echo "未检测到 systemctl（非 systemd 环境），夜间 timer 不可用" >&2
  exit 1
fi

STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR"' EXIT

cat > "$STAGE_DIR/astmora-e2e.service" <<EOF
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

cat > "$STAGE_DIR/astmora-e2e-file.service" <<EOF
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

cat > "$STAGE_DIR/astmora-e2e.timer" <<EOF
[Unit]
Description=Nightly Astmora e2e regression timer

[Timer]
OnCalendar=*-*-* 03:00:30
RandomizedDelaySec=600
Persistent=true

[Install]
WantedBy=timers.target
EOF

if [[ "$CHECK_ONLY" -eq 0 ]]; then
  mkdir -p "$UNIT_DIR"
  for unit in "${UNITS[@]}"; do
    cp "$STAGE_DIR/$unit" "$UNIT_DIR/$unit"
  done

  systemctl --user daemon-reload
  systemctl --user enable --now astmora-e2e.timer

  echo "已安装并启用："
  echo "  astmora-e2e.timer  （每夜 03:00:30 + 随机 0-10 分钟延迟）"
  echo "  astmora-e2e-file.service （OnFailure 自动提单单元）"
  echo "手动模拟夜间触发：systemctl --user start astmora-e2e.service"
  echo "查看：systemctl --user status astmora-e2e.service / list-timers astmora-e2e.timer"
fi

# 已安装单元与生成版一致性校验（#102：消除 systemd 单元漂移盲区）
drift_count=0
for unit in "${UNITS[@]}"; do
  expected="$STAGE_DIR/$unit"
  installed="$UNIT_DIR/$unit"
  if [[ ! -f "$installed" ]]; then
    echo "[WARN] 单元缺失（漂移）：$installed" >&2
    drift_count=$((drift_count + 1))
  elif diff_out="$(diff -u "$expected" "$installed" 2>&1)"; then
    echo "[OK] $unit 与生成版一致"
  else
    echo "[WARN] 单元漂移：$installed 与生成版不一致：" >&2
    printf '%s\n' "$diff_out" >&2
    drift_count=$((drift_count + 1))
  fi
  if [[ -d "${installed}.d" ]] && compgen -G "${installed}.d/*.conf" >/dev/null 2>&1; then
    echo "[WARN] 检测到 drop-in 覆盖（可能引起生效单元漂移）：${installed}.d/*.conf" >&2
    drift_count=$((drift_count + 1))
  fi
done

if [[ "$drift_count" -eq 0 ]]; then
  echo "[OK] systemd 单元一致性校验通过（已安装单元与生成版 diff 为空）"
else
  echo "[WARN] 检测到 $drift_count 处 systemd 单元漂移；请运行 bash e2e/systemd/install.sh 同步或清理 drop-in 覆盖。" >&2
  exit 1
fi
