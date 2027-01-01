---
name: train-studio
description: "Astmora 官方智能体训练道场（Commit-Replay 隔离盲测 · 多语言离线编译验收 · Ground Truth 判卷 · 原生 Autonomy v3 基因进化 · Grok/Codex/多模型 PK · 成长曲线）。通过 `astmora app call train-studio <method>` 或 `app_call` 驱动全自动安全训练闭环。"
tools:
  - read
  - bash
---

# 智能体训练道场（`train-studio` · Official App）

本应用是 Astmora 原生托管工作台应用（零外部依赖 Node.js + 内置 SQLite WAL 持久化），供 **专职「智能体训练师 (`agent-trainer`)」**、**智能中枢 (`intelligence-hub`)** 以及外部 AI 工具调用，用来给任意项目负责人开展**绝对安全、可验证、能闭环进化**的真实仓库特训与能力 PK。

## 核心安全红线（插件后端硬强制）
1. **主仓库零改动**：所有题目都通过 `git archive <commit>^` 导出父版本到独立临时沙箱并重新 `git init` 成单提交快照，**剥离全部 git 历史防作弊**，赛后自动核验主仓库 `git status`。
2. **零外部副作用**：硬性禁止 SSH、MySQL、PostgreSQL、Redis、Elasticsearch、外部 HTTP、`ops-studio`、`app_call`、`credential` 及 `mvn install/deploy`；每场训练自动审计全量 `trace_spans`。
3. **自动清理回收**：每次训练/预检完毕自动回收临时沙箱、临时 PK 对手与 Mesh 临时隧道。

## 推荐调用方式
- CLI：`astmora app call train-studio <method> --json '{...}'`
- 智能体内置工具：`app_call(app_id="train-studio", method="<method>", params={...})`

## 标准教练工作流（6 步闭环）

1. **摸底档案与设备**：
   - `dojo_list_agents` — 查看所有可用智能体、绑定的工作区与 Mesh 在线设备、可用 PK 对手及现有 `GUIDE.md` 进化条款。
   - `dojo_agent_profile` — 查看某智能体的历史成长曲线、短板分布和已沉淀基因。
2. **智能扫库选题**：
   - `dojo_scan_commits` — 扫描本地或远端设备仓库最近非合并提交，自动标注技能标签（`XML/SQL`、`CONCURRENCY`、`TEST`、`API`、`MULTI-MOD`、`BUGFIX`、`FEATURE`）与体量（`small`/`medium`/`heavy`），自动排除该智能体已练过的 Commit。
3. **基线离线可编译预检（强烈推荐）**：
   - `dojo_precheck_baseline` — 对候选 Commit 的父版本 `<sha>^` 在临时沙箱中快速跑一次离线编译校验，提前筛掉因本机缓存/依赖错位导致基线本身编不过的老提交，保证每道题都能公平验真！（远端 Maven 等长耗时预检会先返回 `status: "running"` 与 `precheck_id`，再次调用 `dojo_precheck_baseline({"precheck_id": "..."})` 轮询即可，不触发网关超时。）
4. **发起全自动特训 / 留出验收 / PK 对战**：
   - `dojo_start_campaign` — 启动异步训练战役（支持多语言自动识别：`auto`/`maven`/`cargo`/`go`/`node`/`python` 或自定义安全 `verify_cmd`；支持 `--evolve` 每题训完自动通过 Autonomy v3 沉淀 0–2 条跨任务通用基因；支持 `eval_commit` 留出集盲测及 `pk_contenders` 同题对战 `acp:grok` / `acp:codex` / `acp:claude` / 其他 API 模型）。
   - `dojo_get_campaign` — 轮询战役实时进度、每题得分/耗时/文件命中率与实时日志。
5. **深度错题复盘与人工加权调教**：
   - `dojo_get_run` — 查阅单题完整盲测 Prompt、Ground Truth vs Agent Diff、编译输出与评审亮点/短板。
   - `dojo_commit_gene` — 若教练发现更深层的跨任务工程规律，可直接补充沉淀到 Autonomy v3 并纳入道场追踪。
6. **基因适应度审计与回滚**：
   - 若某条基因上线后引起留出题退化或风格冲突，立即调用 `dojo_rollback_gene`（底层走 Astmora 原生 `/api/autonomy/genes/{id}/rollback`）原子回滚。

## 全部 RPC 方法速查

| 方法 | 必填参数 | 说明 |
| :--- | :--- | :--- |
| `dojo_overview` | 无 | 全局战绩总览、活跃战役、成长趋势与基因统计 |
| `dojo_list_agents` | 无 | 列出 Astmora 智能体、Mesh 在线设备与 ACP 对手 |
| `dojo_agent_profile` | `agent_id` | 单个智能体的历史曲线、薄弱项、`GUIDE.md` 与基因清单 |
| `dojo_scan_commits` | `repo_path` | 扫描本地/远端仓库候选 Commit（自动分类、过滤已练提交） |
| `dojo_precheck_baseline` | `repo_path`, `commit_sha` | 预检 `<commit>^` 基线是否可离线通过编译校验 |
| `dojo_start_campaign` | `agent_id`, `repo_path` | 启动全自动特训 / 留出验收 / PK 战役（异步后台执行） |
| `dojo_list_campaigns` | 无 | 列出所有历史与进行中战役 |
| `dojo_get_campaign` | `campaign_id` | 查看战役详情、全部场次与实时日志 |
| `dojo_cancel_campaign` | `campaign_id` | 取消运行中的战役并触发沙箱清理 |
| `dojo_get_run` | `run_id` | 查看单场完整 diff、盲测题、评审明细与编译日志 |
| `dojo_commit_gene` | `agent_id`, `action`, `title`, `content_markdown` | 通过 Autonomy v3 写入基因并关联到道场基因表 |
| `dojo_rollback_gene` | `gene_id` | 一键回滚指定进化基因 |
| `dojo_delete_campaign` | `campaign_id` | 删除战役记录 |
| `dojo_purify_genes` | 无（可选 `agent_id`, `dry_run`） | 基因自净化：去重冗余基因、自动退役已被内核修复替代的 L1 临时补丁 |
| `dojo_kernel_status` | 无 | 查看 Astmora 当前槽位、宪法校验锁、待办内核进化提案与全平台基因卫生度 |
| `dojo_verify_kernel` | 无（可选 `test_filter`, `deploy_slot`） | 运行内核自进化 4 重宪法门禁（宪法锁 → `cargo test` → 12 场景 `kernel_bench` → 蓝绿槽位部署） |
| `dojo_autopilot_kernel` | 无（可选 `proposal_id`, `promote`） | 无人值守内核自进化施工器：隔离 worktree 改 Rust 内核 → 4 重宪法门禁 → 分离式蓝绿切槽 + 核销提案 + 自净化 |
| `dojo_get_kernel_job` | `job_id` | 查看内核自进化任务进度、4 门禁结果、补丁路径与上线槽位 |
| `dojo_list_kernel_jobs` | 无 | 列出历史与进行中的内核自进化任务 |
| `dojo_flywheel_patrol` | 无 | 一键飞轮巡航：全平台基因自净化 + 活跃项目增量特训（退化自动回滚）+ 低风险内核提案自动接棒 |
