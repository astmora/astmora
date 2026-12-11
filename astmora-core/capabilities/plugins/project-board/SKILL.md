---
name: 项目看板
description: 轻量级 AI 协同项目看板：通过确定性脚本 scripts/board_cli.py 与用户在工作台内嵌 HTML 看板共享同一个插件持久化存储（plugin-kv），实现需求规划、任务认领、状态流转与结果回写。
allowed-tools: read, bash
---

# Skill: project-board（轻量 AI 协同项目看板）

当用户要求整理项目任务、新增需求/待办卡片、推进看板状态或汇总当前项目进度时，使用 `<pack_dir>/scripts/board_cli.py` 直接读写插件存储（`/api/plugins/project-board/data/state`），用户侧在工作台左侧「项目看板」即可实时看到同步结果。

## 状态枚举与优先级

- `status`：`backlog`（待规划） | `todo`（待执行） | `in_progress`（AI 执行中） | `review`（待验收） | `done`（已完成）
- `priority`：`P0` | `P1` | `P2` | `P3`

## 常用命令（均输出 JSON，含乐观锁重试）

```bash
python3 <pack_dir>/scripts/board_cli.py list-projects
python3 <pack_dir>/scripts/board_cli.py create-project --name "新项目" --key "APP"
python3 <pack_dir>/scripts/board_cli.py list-cards --project proj_default
python3 <pack_dir>/scripts/board_cli.py add-card --project proj_default --title "完善登录校验" --priority P1 --status todo --tags "backend,auth"
python3 <pack_dir>/scripts/board_cli.py move-card --id card_xxxx --status review --comment "已完成实现与自测"
python3 <pack_dir>/scripts/board_cli.py comment-card --id card_xxxx --text "补充边界用例覆盖" --author agent
python3 <pack_dir>/scripts/board_cli.py summary --project proj_default
```

## 协作准则

1. 认领或开始处理某张卡片时，先将其状态改为 `in_progress`；交付并自验完成后改为 `review` 并附上测试摘要评论，由用户最终确认迁入 `done`。
2. `board_cli.py` 会自动携带 `expected_version` 并在 409 冲突时重试，严禁手动覆盖原始 JSON 文件。
3. 若本机 API 端口非 `8000`，可通过环境变量 `ASTMORA_API_BASE` 或 `--api-base` 指定。
