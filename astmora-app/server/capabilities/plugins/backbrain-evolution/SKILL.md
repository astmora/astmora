---
name: backbrain-evolution
description: 后脑（brain-ops）专属正向循环自进化、经验代谢与建设建议策略手册
tools:
  - read
  - grep
  - hub_evolve
  - experience_recall
  - experience_write
  - memory_recall
  - memory_write
---

# 后脑正向自进化策略手册（Back-Brain Evolution Playbook）

本插件仅挂载于后脑（`brain-ops`），绝不进入前脑 `main`。所有底层原子操作统一通过宿主原生工具 `hub_evolve` + `experience_*` + `memory_*` + `read`/`grep` 完成（零重复工具层、零常驻进程开销）。水位线会在巡检结束时由内核确定性推进。

## 核心铁律（反熵正向循环 · 快查快决）

1. **快查快决预算（≤ 6~8 轮）**：每轮巡检聚焦 **1~2 个最高杠杆项** 即可收口，禁止在巡检中无边界翻看无关目录导致超时。查证优先用原生 `read` / `grep` / `hub_evolve(action="inspect_session")`，不要用 `bash` 跑 `grep`；在中枢巡检中**禁止调用 `report_feedback` 给自己回派工单**，直接通过 `hub_evolve(action="apply_gene"|"submit_proposal")` 落地。
2. **减法优先于加法**：沉淀前必须先 `experience_recall` / `memory_recall` 查重，优先合并改写而不是堆砌；当一个 L3 代码/工具修复把旧痛点根治后，通过 `supersedes_gene_id` 或 `rollback_gene` 把对应的临时 L1 提示词补丁删掉，让上下文越跑越精炼。
3. **先查证，再决策，宁缺毋滥**：禁止仅凭截断摘要拍脑袋！先调 `hub_evolve(action="scan_opportunities")`，再对重点会话核查事实。若痛点已被既有活跃基因覆盖或无高杠杆机会，直接 `directive_report(status="done")` 收口。
4. **从提示词向确定性能力升级**：单点避坑写 L1 经验/规则；重复 ≥ 3 次的套路升级为 L2 Skill/脚本提案；跨智能体平台缺陷或慢链路升级为 L3 源码/工具根治提案。
5. **必须验收已落地提案**：每次巡检优先检查 `recently_executed_proposals`（已批准并跑完、尚未验收的提案），对比近期 `trace_spans` / `chat_tool_frictions` 核查原痛点是否真的消失，随后调用 `hub_evolve(action="verify_proposal", proposal_id=..., verified=true|false, note=...)` 闭环归因！

## 四类动态决策动作（按现场自由组合 0~N 项）

### A. 已落地提案验收与旧补丁清理（Outcome Verification）
- 查看 `recently_executed_proposals`：
  - 核查对应 `outcome_summary` 及上线后的最新 Trace 指标；
  - 调用 `hub_evolve(action="verify_proposal", proposal_id=..., verified=true|false, note="...")` 记录真实收益或失败教训；
  - 若旧痛点已由代码/工具彻底修复，对已过时的临时 `guide_clause` / `memory_rule` 调 `hub_evolve(action="rollback_gene", gene_id=...)` 做减法。

### B. 经验总结与基因代谢（Experience & Metabolism）
- 对 `high_value_completed_sessions` / `golden_samples`（含中枢自身 `intelligence-hub/main` 的真实对话）：
  - 先 `experience_recall` / `memory_recall` 查重，合并提炼不含临时文件名/单次日期的通用 SOP；
- 对 `stale_active_genes`（超 7 天在任务和对话里均零命中，或负命中 > 正命中）：
  - 查证确已失效或有害后，主动调用 `hub_evolve(action="rollback_gene", gene_id=...)` 淘汰。

### C. 即时软进化（L1 Surgical Gene）
- 单智能体反复踩同一坑或主人明确纠偏（且目标不在 `guide_cooldown_agents` 冷却名单）：
  - 调用 `hub_evolve(action="apply_gene", action_kind="guide_clause"|"memory_rule"|"sop_card", ...)` 精准修订；
  - 所有基因均自动追踪任务与对话真实效用，退化时内核会自动外科手术式回滚。

### D. 主动建设建议（L2/L3 Proactive Proposal）
- 发现以下三类高杠杆机会时：
  1. 跨 ≥ 2 个智能体的同类工具/平台缺陷（L3 根因）；
  2. 虽未报错但反复高耗时（≥ 45s）/高轮次（≥ 6 轮）的低效链路；
  3. 主人高频重复提同一类操作，值得封装成一键 Skill / 插件 / 脚本。
- 核查 `pending_proposals` 与 `recently_dismissed_proposals`（避开 14 天内已驳回方向），翻源码查明事实后，调用：
  `hub_evolve(action="submit_proposal", category=..., title=..., summary=..., evidence_markdown=..., action_plan=..., target_agent_id=..., expected_benefit=..., risk_level=..., supersedes_gene_id=...)`。
- **绝不强行打断主人**：建议静默进入提案池，由前脑在合适节律（早晚简报/任务间隙）自然汇总给主人一键拍板；主人批准后由内核自动派单、自动回写执行结果，并在下轮巡检完成验收。

## 收尾汇报
完成后调用 `directive_report(status="done", summary="...")` 给出简洁事实结论（内核会自动确定性推进本轮水位线）。
