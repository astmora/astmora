"""e2e harness staleness 守卫单测（看板 #6 根因修复）。

背景：夜间 e2e 回归（run 1796670116-e74511）用陈旧 debug 二进制跑批——
源码已含统一 tasks API 路由（POST /api/projects/tasks + task.seq），而
二进制仍是旧契约（路由 405 / 响应无 seq），造成 3 条用例假红。
修复：ensure_server_binary 增加 staleness 判据——参与构建的全部源码树
（含 e2e harness 顶层脚本与 Cargo.toml）任一晚于二进制 mtime 即重建。

本文件只测纯判定函数，不触发真实 cargo build（构建与全链路由
run_e2e 的首个工具调用/夜间 timer 验证）。
"""

from __future__ import annotations

import os
import time
from pathlib import Path

import pytest

server_proc = pytest.importorskip(
    "server_proc", reason="e2e harness 依赖 config.py 同目录导入"
)


def _touch(path: Path, mtime: float | None = None) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("// test\n", encoding="utf-8")
    stamp = mtime if mtime is not None else time.time()
    os.utime(path, (stamp, stamp))
    return path


def test_needs_rebuild_when_binary_missing(tmp_path: Path) -> None:
    assert server_proc._needs_rebuild(tmp_path / "no-such-bin", 0.0) is True


def test_no_rebuild_when_binary_newer_than_sources(tmp_path: Path) -> None:
    binary = _touch(tmp_path / "astmora")
    assert server_proc._needs_rebuild(binary, binary.stat().st_mtime - 10) is False


def test_needs_rebuild_when_source_newer_than_binary(tmp_path: Path) -> None:
    """核心回归：源码晚于二进制（#6 根因场景）必须判定重建。"""
    binary = _touch(tmp_path / "astmora")
    source_newer = binary.stat().st_mtime + 5
    assert server_proc._needs_rebuild(binary, source_newer) is True


def test_needs_rebuild_tolerates_zero_newest_source(tmp_path: Path) -> None:
    binary = _touch(tmp_path / "astmora")
    assert server_proc._needs_rebuild(binary, 0.0) is False


def test_newest_source_mtime_scans_rs_trees_and_e2e_top_level(tmp_path: Path) -> None:
    """roots 自定义扫描：.rs 递归 + e2e 目录只取顶层 .py（忽略 .fixture）。"""
    src = tmp_path / "server" / "src"
    deep = _touch(src / "http" / "mod.rs")
    e2e_root = tmp_path / "e2e"
    runner = _touch(e2e_root / "run_e2e.py")
    # .fixture 内文件每次运行重建，不得进入判据（人为设为超新时间戳）。
    fixture_junk = _touch(e2e_root / ".fixture" / "server.log")
    far_future = time.time() + 3600
    os.utime(fixture_junk, (far_future, far_future))

    newest = server_proc._newest_source_mtime([src, e2e_root])
    assert newest >= deep.stat().st_mtime
    assert newest >= runner.stat().st_mtime
    assert newest < far_future


def test_newest_source_mtime_includes_cargo_files(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Cargo.toml 变更（依赖/feature 变化）同样触发重建判据。"""
    import config as e2e_config

    server_src = tmp_path / "astmora-app" / "server"
    _touch(server_src / "src" / "main.rs")
    cargo = _touch(server_src / "Cargo.toml")
    monkeypatch.setattr(e2e_config, "REPO_ROOT", tmp_path)

    newest = server_proc._newest_source_mtime(roots=[])
    # roots=[] 时不扫源码树，但 Cargo.toml 清单仍然参与判定。
    assert newest >= cargo.stat().st_mtime

