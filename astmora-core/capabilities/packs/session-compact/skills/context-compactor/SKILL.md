---
name: context-compactor
description: 对超阈值会话的 <= watermark_seq 历史区间执行三合一上下文整理（废分支动态摘除 + 结构化延续摘要 + 热/冷记忆整理）。
tools:
  - session_compact_inspect
  - session_compact_apply
---

# Skill: context-compactor（上下文整理规程）

严格按以下 **3 步标准工序** 完成整理，通常 **2 轮工具调用**即可收口：

## Step 1：取切片摸底（Inspect）
- 调用 `session_compact_inspect`，传入目标 `agent_id`、`session_id` 和本次任务的 `watermark_seq`。
- 同时审视返回的：
  - `previous_summary`（上一轮已有延续摘要，须继承其中仍然有效的要点）；
  - `entries`（待整理的 `<= watermark_seq` 历史条目列表，每条带精确 `seq`、`role`、`tool_name`、`tool_path` 与内容）；
  - `hot_memories`（目标智能体及关联领域当前热 `memory.md` 内容，避免重复写入）。

## Step 2：分类与提炼（Triage）
逐条检视 `entries` 中的每个 `seq`，将它精确划入以下两类之一（二者互斥，全部 `<= watermark_seq`）：

1. **`evict_seqs`（直接摘除，不入摘要）**：
   - 已被用户否决、取消或推翻的分支与方案；
   - 最终已修复的中间报错试错过程；
   - 被后续新版覆盖的过期文件快照与超长原始日志；
   - 无实质信息的寒暄、确认噪音。
2. **`fold_seqs`（折叠为延续摘要）**：
   - 推进当前任务的有效对话、最终生效的方案决策、实测命令结果与改动路径、未完成待办。
3. **编写结构化 `summary`**（合并继承 `previous_summary` 里的有效部分 + 本次 `fold_seqs` 精华，严格控制在 `summary_budget.recommended_max_chars` 以内；需要长期留存的细节转入 `memory_ops`，不要把 `summary` 写胖）：
   ```markdown
   ### 当前目标与进展
   - ...
   ### 已定结论与关键资产（路径/端口/命令）
   - ...
   ### 未闭环待办
   - ...
   ```
4. **构造 `memory_ops`（可选，按需提炼）**：
   - 对具有长期复用价值的事实/决策/踩坑规则，产出 `{ "op": "write", "scope": "agent:<id> | domain:<project>", "kind": "fact | rule | todo", "tier": "hot | archive", "content": "..." }`；
   - 若某份热 `memory.md` 已明显冗余或包含过时待办，可产出 `{ "op": "replace_hot", "scope": "...", "content": "<精炼后的完整 markdown>" }`，并把换下来的长尾经验用 `tier: "archive"` 保留到冷索引。

## Step 3：原子提交补丁（Apply）
- 调用 `session_compact_apply` 一次性提交 `evict_seqs`、`fold_seqs`、`summary`、`memory_ops` 与一句简短的 `note`。
- 工具返回 `ok: true` 后，简短回复整理完成摘要并结束本压缩会话。
