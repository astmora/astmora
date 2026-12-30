---
name: astmora-studio
description: "全流程多人协作产研项目管理工作台（PRD / 活原型画布 / 工作项 / Cycles / Modules / Intake / API & Mock / 4层 QA · Astmora 账号免登 SSO）。通过 Skill + CLI（`astmora app call astmora-studio <method>` 或远程 `/api/rpc`）操作 47 个产研协同命令。"
tools:
  - read
  - bash
---

# 项目管理 Studio (`astmora-studio` · Skill + CLI)

本应用由 Astmora 自动托管运行（零外部依赖、SQLite WAL + FTS5），支持**本机独立运行**与**组网多人免登协作（Astmora SSO）**，对外统一采用 **Skill + CLI** 模式（不暴露 MCP），提供 **47 个 `studio_*` 产研协同命令**，调用后工作台界面实时同步。

## 1. 本机 CLI 用法（推荐）

```bash
# 查看全部 47 个 CLI 命令及参数 schema
astmora app methods astmora-studio

# 列出全部项目
astmora app call astmora-studio studio_list_projects

# 查看单个项目详情 / 迭代 / 工作项
astmora app call astmora-studio studio_get_project --project_id <pid>
astmora app call astmora-studio studio_list_work_items --project_id <pid>

# 编写 PRD 块 / 体检 / 全库 FTS5 检索
astmora app call astmora-studio studio_upsert_prd_block --json '{"project_id":"<pid>","type":"feature","title":"...","content":"..."}'
astmora app call astmora-studio studio_audit_prd --project_id <pid>
astmora app call astmora-studio studio_search --json '{"project_id":"<pid>","query":"关键词"}'
```

> 提示：方法名支持省略 `studio_` 前缀（如 `list_projects` 与 `studio_list_projects` 等价），复杂参数建议用 `--json '{...}'` 传入。

## 2. 在线协作 Skill + CLI 用法（跨设备免登直连）

当宿主机将「项目管理 Studio」开放为在线应用（例如 `http://studio.workstation.mora`）时，组网内任意设备上的 AI Agent 无需本地安装即可直接拉取 Skill 文档并经由 Astmora 组网自动免登调用 CLI RPC（自动按成员角色鉴权）：

```bash
# 拉取在线 Skill 文档与全部 47 个命令定义
curl -fsS http://studio.workstation.mora/api/skill
curl -fsS http://studio.workstation.mora/api/cli/methods

# 查看当前免登身份与协作成员
curl -fsS http://studio.workstation.mora/api/v2/auth/me
curl -fsS http://studio.workstation.mora/api/v2/members

# 远程执行任意 CLI 协同命令（自动携带你的 Astmora 账号身份）
curl -fsS -X POST http://studio.workstation.mora/api/rpc \
  -H 'content-type: application/json' \
  -d '{"method":"studio_list_projects","params":{}}'
```

## 核心工作流

1. **先确认项目与迭代上下文**：
   - `studio_list_projects` 获取全部项目（支持 Studio `project_id` 或绑定的 `astmoraProjectId`）。
   - `studio_get_project` 或 `studio_list_epics` 获取当前项目的 Design Tokens、PRD、画布屏幕与研发任务。
2. **结构化 PRD 与规范体检**：
   - `studio_upsert_prd_block` / `studio_batch_upsert_prd_blocks` 编写 `feature` / `rule` / `edge_case` / `acceptance` 块；更新已有块会自动将下游画布与 Story 标记为 `stale`。
   - `studio_audit_prd` 执行确定性 PRD 规范体检（支持 CLI/后端无 UI 豁免与双向画布引用校验）；`studio_create_snapshot` 冻结基线快照。
3. **交互活原型画布（Canvas）**：
   - `studio_upsert_screen` 生成或更新带自包含 `htmlCode` 的可交互原型屏，`studio_upsert_edge` 连线，`studio_update_tokens` 全项目一键换肤。
   - `studio_add_pin` / `studio_resolve_pin` 进行定位批注闭环。
4. **敏捷研发与工作项（WorkItems / Cycles / Modules / Intake）**：
   - `studio_list_work_items` / `studio_upsert_work_item` / `studio_link_work_items` 管理 `story` / `bug` / `task` / `sub_item`。
   - `studio_create_intake` / `studio_triage_intake` 管理需求收件箱分诊；`studio_upsert_cycle` 与 `studio_upsert_module` 规划冲刺和模块。
5. **QA 回归、产研阶段流转、全文检索与 AI 回滚**：
   - `studio_generate_test_cases_from_prd`、`studio_batch_upsert_test_cases`、`studio_create_test_run`、`studio_list_test_runs`、`studio_get_test_run`、`studio_record_test_result`、`studio_batch_record_test_results`、`studio_upsert_bug`、`studio_create_release` 完成测试与发布门禁。
   - `studio_trigger_workflow_event` 向 Astmora 产研流转总线发送阶段交接事件（`project.initiated` / `prd.snapshot_frozen` / `review.approved` / `dev.ready_for_qa` / `bug.created` / `qa.passed` 等），并自动防抖路由到项目专属智能体组。
   - `studio_search` 做全库 FTS5 检索；如需撤销某次批量操作（需管理员权限），调用 `studio_undo_agent_run`。
   - `studio_export_handoff_markdown` 一键导出完整研发交付 Spec。
