---
name: astmora-studio
description: "全流程多人协作产研项目管理工作台 v5.0.1（多文件 All-in-Canvas 无限画布即文档：目录树管理多张 .canvas 文件，兼容 JSON Canvas 1.0，支持 Markdown/可视化表格/代码块/图片/Mermaid图/便签/Frame带娃分区与4态交互原型同屏共创 + 文档阅读流与 .md 导出 / 需求追溯矩阵 RTM / 多视图工作项 / Cycles / Modules / Intake / API & Mock / 4 层 QA 门禁 / Git·CI·运维闭环 · Astmora 账号免登 SSO）。通过 Skill + CLI（`astmora app call astmora-studio <method>` 或远程 `/api/rpc`）操作 63 个产研协同命令。"
tools:
  - read
  - bash
---

# 项目管理 Studio (`astmora-studio` v5.0.1 · Skill + CLI)

本应用由 Astmora 自动托管运行（零外部依赖、SQLite WAL + FTS5），支持**本机独立运行**与**组网多人免登协作（Astmora SSO）**，对外统一采用 **Skill + CLI** 模式（不暴露 MCP），提供 **63 个 `studio_*` 产研协同命令**，调用后工作台界面通过 SSE 实时同步。

## 1. 本机 CLI 用法（推荐）

```bash
# 查看全部 CLI 命令及参数 schema
astmora app methods astmora-studio

# 列出全部项目与工程效能指标
astmora app call astmora-studio studio_list_projects
astmora app call astmora-studio studio_get_engineering_metrics --project_id <pid>

# 查看单个项目详情 / 需求追溯矩阵 RTM / 工作项
astmora app call astmora-studio studio_get_project --project_id <pid>
astmora app call astmora-studio studio_get_traceability_matrix --project_id <pid>
astmora app call astmora-studio studio_list_work_items --project_id <pid>

# 编写 PRD/RFC 规格块 / 体检 / 全库 FTS5 检索
astmora app call astmora-studio studio_upsert_prd_block --json '{"project_id":"<pid>","id":"FEAT-01","kind":"feature","title":"...","content":"..."}'
astmora app call astmora-studio studio_audit_prd --project_id <pid>
astmora app call astmora-studio studio_search --json '{"project_id":"<pid>","query":"关键词"}'
```

> 提示：方法名支持省略 `studio_` 前缀（如 `list_projects` 与 `studio_list_projects` 等价），复杂参数建议用 `--json '{...}'` 传入。

## 2. 在线协作 Skill + CLI 用法（跨设备免登直连）

当宿主机将「项目管理 Studio」开放为在线应用（例如 `http://studio.workstation.mora`）时，组网内任意设备上的 AI Agent 无需本地安装即可直接拉取 Skill 文档并经由 Astmora 组网自动免登调用 CLI RPC（自动按成员角色鉴权）：

```bash
# 拉取在线 Skill 文档与全部命令定义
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

## 核心工作流（63 个协同命令）

1. **项目与迭代上下文**：
   - `studio_list_projects` / `studio_create_project` / `studio_get_project` / `studio_list_epics` / `studio_create_epic`。
2. **结构化 PRD、立项目标、RFC 与需求追溯矩阵 (RTM)**：
   - `studio_list_prd_blocks` / `studio_upsert_prd_block` / `studio_batch_upsert_prd_blocks`（支持 `feature` / `rule` / `edge_case` / `acceptance` / `rfc`，原生支持 ```` ```mermaid ```` 流程图渲染、剪贴板粘贴截图与一键派生交互原型）/ `studio_delete_prd_block` / `studio_reorder_prd_blocks`。
   - `studio_audit_prd` 执行确定性 PRD 规范体检（支持 CLI/后端无 UI 豁免与双向画布引用校验）；`studio_create_snapshot` 冻结基线快照。
   - `studio_get_traceability_matrix` 一键盘点每条 PRD 的 UI 原型、研发工单、API 接口与测试用例覆盖缺口。
3. **多文件 All-in-Canvas 无限画布即文档 & 高保真 4 态交互原型（兼容 JSON Canvas 1.0 `.canvas`）**：
   - `studio_list_boards` / `studio_upsert_board` / `studio_delete_board` 管理项目下的多画布文件与文件夹目录树（`node_type: "board" | "folder"` + `parent_id`），支持一文件一主题（如需求分析、UI 原型、技术架构），互不干扰。
   - `studio_list_canvas_blocks` / `studio_upsert_canvas_block` / `studio_delete_canvas_block` 管理指定画布（传 `board_id`，省略默认 `board-main`）中的 7 类富内容空间卡片：`doc`（Markdown 文档卡，可 `linkedBlockId` 绑定正式 PRD）、`table`（可视化可编辑表格 `{columns, rows}`）、`code`（语法高亮代码块 `{language}`）、`mermaid`（流程/时序/ER/状态图）、`image`（参考图/截图）、`sticky`（便签）、`frame`（带娃移动分区容器，支持导出标准 `.canvas` 和展平 `.md`）。
   - `studio_list_screens` / `studio_upsert_screen`（支持可视化积木 `customSections` 与自包含 `htmlCode`，使用 `--studio-brand`/`--studio-radius` 变量与 `data-inspect` 红线属性）/ `studio_rollback_screen`（按版本号一键回滚原型历史）。
   - `studio_upsert_edge` 连接任意画布节点（原型屏/文档卡/表格/代码/图表之间皆可连线；屏幕间跳转 `condition` 支持存储交互热点坐标 `{"hotspot":{"x":..,"y":..,"w":..,"h":..}}` 以支持全屏沉浸演示点击跳转）；`studio_update_tokens` 全项目实时换肤；`studio_add_pin` / `studio_resolve_pin` 闭环评审图钉。
4. **敏捷研发与工作项（WorkItems / Cycles / Modules / Intake）**：
   - `studio_list_work_items` / `studio_upsert_work_item` / `studio_reorder_work_items` / `studio_link_work_items` 管理 `story` / `bug` / `task` / `sub_item` 与看板人工排序。
   - `studio_list_intake` / `studio_create_intake` / `studio_triage_intake` 管理收件箱分诊。
   - `studio_list_cycles` / `studio_upsert_cycle` / `studio_upsert_cycle_retro` 管理冲刺周期与迭代复盘；`studio_list_modules` / `studio_upsert_module` 管理长期模块。
5. **QA 回归、产研阶段流转、CI/CD 发布门禁与运维回流**：
   - `studio_list_test_suites` / `studio_list_test_cases` / `studio_upsert_test_case` / `studio_batch_upsert_test_cases` / `studio_delete_test_case`（软删进回收站，必须显式传 project_id 与 id）/ `studio_generate_test_cases_from_prd` / `studio_create_test_run` / `studio_list_test_runs` / `studio_get_test_run` / `studio_record_test_result` / `studio_batch_record_test_results`。
   - `studio_trigger_workflow_event` 向 Astmora 产研流转总线发送阶段交接事件（`project.initiated` / `prd.snapshot_frozen` / `review.approved` / `dev.ready_for_qa` / `bug.created` / `qa.passed` 等），并自动防抖路由到项目专属智能体组。
   - `studio_ingest_ci_report`（支持 JSON 或原生 JUnit XML 解析）、`studio_generate_changelog`、`studio_create_release`（五维发布门禁拦截 + 自动 Changelog + 签名部署钩子）。
   - `studio_trigger_ops_alert`（线上告警指纹去重与严重告警自动建 P0 Bug）、`studio_get_engineering_metrics`（交付周期、CI 健康度、发布频率与缺陷逃逸率）。
6. **全库检索、交付导出与 AI 变更回滚**：
   - `studio_search` 做全库 FTS5 检索；`studio_export_handoff_markdown` 导出研发交付 Spec；`studio_list_stale_items` 盘点待同步项；`studio_undo_agent_run` 一键回滚某次 Agent 运行变更（需管理员权限）。
