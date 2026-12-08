"""Astmora e2e 套件共享常量与端口/路径契约。

设计约束（工单 #77）：
- 独立 API/Web 端口，绝不触碰运行中的 dev :8000/:3000；
- 端口可经 env 覆盖（ASTMORA_E2E_API_PORT / ASTMORA_E2E_WEB_PORT），方便 CI 并行；
- fixture 全部收在 e2e/.fixture/ 下（run 专属、可再生、可整目录删除）。
"""

from __future__ import annotations

import os
from pathlib import Path

E2E_ROOT = Path(__file__).resolve().parent
APP_ROOT = E2E_ROOT.parent            # astmora-app/clients/app
REPO_ROOT = APP_ROOT.parent.parent.parent   # 仓库根（projects/astmora）

FIXTURE_ROOT = E2E_ROOT / ".fixture"
FIXTURE_HOME = FIXTURE_ROOT / "home"          # --home（custom_home → 隔离 env 加载）
FIXTURE_WORKSPACE = FIXTURE_ROOT / "workspace"

REPORTS_DIR = E2E_ROOT / ".reports"
REPORT_PATH = REPORTS_DIR / "e2e-report.md"

DEFAULT_API_PORT = 18100
DEFAULT_WEB_PORT = 13000


def api_port() -> int:
    return int(os.environ.get("ASTMORA_E2E_API_PORT") or DEFAULT_API_PORT)


def web_port() -> int:
    return int(os.environ.get("ASTMORA_E2E_WEB_PORT") or DEFAULT_WEB_PORT)


def api_base() -> str:
    return f"http://127.0.0.1:{api_port()}"


def web_base() -> str:
    return f"http://127.0.0.1:{web_port()}"


# 服务端二进制：优先用现成 target/debug/astmora（增量编译快），否则现场构建。
def server_binary() -> Path:
    return REPO_ROOT / "target" / "debug" / "astmora"


# 浏览器：Playwright 自带 headless shell 未安装时回退系统 chromium。
CHROMIUM_FALLBACK = "/usr/bin/chromium"


# 健康探测上限（秒）：含冷启动首次建库 + Web 监听器初始化。
SERVER_BOOT_TIMEOUT_S = 90
# 用例内轮询等待（issue→task 同步 ≤10s 口径）。
SYNC_POLL_TIMEOUT_S = 10
SYNC_POLL_INTERVAL_S = 0.5
