"""astmora serve 子进程生命周期管理。

隔离契约（工单 #77 验收口径「零污染 dev 数据」）：
- `--home <fixture home>`：custom_home=true → 服务端不加载 ~/.config/astmora/server.env
  与 ~/.astmora/server.env（真实 LLM/embed/对外地址配置零读取）；
- fixture home 下 data/ 全新生成，工作区指向 fixture workspace（预置 e2e-demo 项目）；
- 独立 API/Web 端口，启动前探测端口空闲（占用即失败，防误连 dev 实例）；
- 停止：SIGTERM → 宽限 8s → SIGKILL，日志落到 fixture 目录便于排查。
"""

from __future__ import annotations

import os
import shutil
import signal
import socket
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

try:
    from . import config  # type: ignore
except ImportError:
    import config


def _port_in_use(port: int) -> bool:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.settimeout(0.5)
        return s.connect_ex(("127.0.0.1", port)) == 0


def ensure_ports_free() -> None:
    busy = [p for p in (config.api_port(), config.web_port()) if _port_in_use(p)]
    if busy:
        raise SystemExit(
            f"e2e 端口被占用：{busy}（可能是 dev 实例或上一次 e2e 残留）；"
            f"换端口请设 ASTMORA_E2E_API_PORT / ASTMORA_E2E_WEB_PORT"
        )


def _newest_source_mtime(roots: list[Path] | None = None) -> float:
    """参与 server 二进制构建的源码树（含 e2e harness 自身）最新 mtime。

    staleness 判据（看板 #6 根因修复）：夜间回归曾用「在途迁移中间态」的陈旧
    debug 二进制跑批（源码已含统一 tasks API 路由、二进制仍是旧契约），造成
    KeyError 'seq' / HTTP 405 假红。此后凡源码晚于二进制即强制重建。
    """
    repo = config.REPO_ROOT
    scan_roots = roots
    if scan_roots is None:
        # astmora serve 二进制的完整依赖闭包（cargo build --bin astmora）：
        # server / cli / hands / core / mesh / hub / acp 七个 crate 的 src 树。
        scan_roots = [
            repo / "astmora-app" / "server" / "src",
            repo / "astmora-app" / "clients" / "cli" / "src",
            repo / "astmora-app" / "crates" / "hands" / "src",
            repo / "astmora-core" / "src",
            repo / "astmora-mesh" / "src",
            repo / "astmora-hub" / "src",
            repo / "astmora-acp" / "src",
            # e2e harness 自身：契约脚本先行迁移时同样必须重建，
            # 只扫顶层 *.py（.fixture/.reports 每次运行都会重建，不能进判据）。
            repo / "astmora-app" / "clients" / "app" / "e2e",
        ]
    cargo_files = [
        repo / "astmora-app" / "server" / "Cargo.toml",
        repo / "astmora-app" / "clients" / "cli" / "Cargo.toml",
        repo / "astmora-app" / "crates" / "hands" / "Cargo.toml",
        repo / "astmora-core" / "Cargo.toml",
        repo / "astmora-mesh" / "Cargo.toml",
        repo / "astmora-hub" / "Cargo.toml",
        repo / "astmora-acp" / "Cargo.toml",
    ]
    newest = 0.0
    for root in scan_roots:
        if not root.is_dir():
            continue
        if root.name == "e2e":
            # harness 自身只算顶层脚本，忽略 .fixture/.reports/缓存目录。
            candidates = [p for p in root.glob("*.py") if p.is_file()]
        else:
            candidates = [p for p in root.rglob("*.rs") if p.is_file()]
        for p in candidates:
            mtime = p.stat().st_mtime
            if mtime > newest:
                newest = mtime
    for f in cargo_files:
        if f.is_file():
            mtime = f.stat().st_mtime
            if mtime > newest:
                newest = mtime
    return newest


def _needs_rebuild(binary: Path, newest_source: float) -> bool:
    """二进制不存在、或任一源码晚于二进制（stale）时需要重建。"""
    if not binary.is_file():
        return True
    if newest_source <= 0.0:
        return False
    return binary.stat().st_mtime < newest_source


def ensure_server_binary() -> Path:
    """确保 target/debug/astmora 存在且不早于源码（stale 自动重建）。"""
    binary = config.server_binary()
    if not _needs_rebuild(binary, _newest_source_mtime()):
        return binary
    repo = config.REPO_ROOT
    reason = "首次运行" if not binary.is_file() else "源码晚于二进制（stale）"
    print(f"[e2e] {reason}：cargo build --bin astmora（增量）", flush=True)
    env = dict(os.environ)
    env.setdefault("CARGO_TARGET_DIR", str(repo / "target"))
    result = subprocess.run(
        ["cargo", "build", "--bin", "astmora"],
        cwd=repo / "astmora-app" / "clients" / "cli",
        env=env,
        capture_output=True,
        text=True,
        timeout=1800,
    )
    if result.returncode != 0 or not binary.is_file():
        sys.stderr.write(result.stdout[-4000:] + "\n" + result.stderr[-4000:] + "\n")
        raise SystemExit("cargo build astmora 失败（详见上方输出）")
    return binary


def prepare_fixture() -> None:
    """重建可再生 fixture：home + workspace（e2e-demo 项目带 ROADMAP.md）。"""
    import shutil as _shutil

    if config.FIXTURE_ROOT.exists():
        _shutil.rmtree(config.FIXTURE_ROOT)
    config.FIXTURE_HOME.mkdir(parents=True, exist_ok=True)

    ws = config.FIXTURE_WORKSPACE
    ws.mkdir(parents=True, exist_ok=True)

    # e2e-demo 项目工作区：ROADMAP.md 含 ✅ 已收口 M1 + Active M2 + 两个 Epic。
    demo = ws / "projects" / "e2e-demo"
    demo.mkdir(parents=True, exist_ok=True)
    (demo / "ROADMAP.md").write_text(
        """# e2e-demo 路线图

## 里程碑

### ✅ M1（已完成 · 2026-12-01 收口）：核心链路可走通

- **阶段目标**：用户能完整走通问题上报到关单。
- Exit Criteria：
  1. 首页渲染不报错；
  2. 工单创建链路可用。

### 🟢 M2（当前活跃 · Active）：协作闭环

- **阶段目标**：看板与工单双向同步。
- Epic：
  - [M2-E1] 双向同步（工单 #1 口径）
  - [M2-E2] 派发闭环
- Exit Criteria：
  1. 工单 done 后任务 ≤2s 收敛；
  2. 搜索命中关联条目。
""",
        encoding="utf-8",
    )

    # 项目在 ProjectEngine 里按 workspace/projects/<slug> 发现：
    # 无需注册 DB——首启 seed 或 hub 接口按目录扫描。为稳妥先留目录即可。


def start_server(binary: Path) -> subprocess.Popen:
    log_path = config.FIXTURE_ROOT / "server.log"
    log = open(log_path, "wb")
    cmd = [
        str(binary),
        "serve",
        "--home",
        str(config.FIXTURE_HOME),
        "--bind",
        f"127.0.0.1:{config.api_port()}",
        "--workspace",
        str(config.FIXTURE_WORKSPACE),
        "--web",
        "--web-port",
        str(config.web_port()),
        "--quiet",
    ]
    # 彻底剥离父进程继承的所有 ASTMORA_*（防止 Dev 服务端/Agent 的 ASTMORA_HUB_URL、
    # ASTMORA_LLM_*、ASTMORA_DATABASE_URL 等泄漏到干净 fixture 中）。
    env = {k: v for k, v in os.environ.items() if not k.startswith("ASTMORA_")}
    env["ASTMORA_NEXT_DATA_DIR"] = str(config.FIXTURE_HOME / "data")
    env["ASTMORA_MESH_DISABLE"] = "1"
    proc = subprocess.Popen(
        cmd, stdout=log, stderr=subprocess.STDOUT, env=env, start_new_session=True
    )
    return proc


def wait_healthy(proc: subprocess.Popen) -> float:
    """轮询 /health 直到 200；失败时附上日志尾部。"""
    deadline = time.time() + config.SERVER_BOOT_TIMEOUT_S
    url = f"{config.api_base()}/health"
    last_err: Exception | None = None
    while time.time() < deadline:
        if proc.poll() is not None:
            _dump_server_log()
            raise SystemExit(
                f"e2e server 进程提前退出（code={proc.returncode}），日志尾部已打印"
            )
        try:
            with urllib.request.urlopen(url, timeout=2) as resp:
                if resp.status == 200:
                    return time.time()
        except Exception as exc:  # noqa: BLE001
            last_err = exc
        time.sleep(1.0)
    _dump_server_log()
    raise SystemExit(
        f"e2e server {config.SERVER_BOOT_TIMEOUT_S}s 内未就绪（最后错误：{last_err}）"
    )


def stop_server(proc: subprocess.Popen) -> None:
    if proc.poll() is not None:
        return
    os.killpg(proc.pid, signal.SIGTERM)
    try:
        proc.wait(timeout=8)
    except subprocess.TimeoutExpired:
        os.killpg(proc.pid, signal.SIGKILL)
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass


def _dump_server_log() -> None:
    log_path = config.FIXTURE_ROOT / "server.log"
    if not log_path.is_file():
        return
    text = log_path.read_text(errors="replace")
    sys.stderr.write("\n===== e2e server.log 尾部 =====\n")
    sys.stderr.write(text[-6000:])
    sys.stderr.write("\n===== end =====\n")


def cleanup_fixture(keep: bool) -> None:
    if keep:
        print(f"[e2e] --keep：fixture 保留在 {config.FIXTURE_ROOT}")
        return
    if config.FIXTURE_ROOT.exists():
        shutil.rmtree(config.FIXTURE_ROOT, ignore_errors=True)
