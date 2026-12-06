# 上下文整理验收底线（Quality Bar）

每次提交 `session_compact_apply` 前必须逐条自检：

1. **完整性**：
   - 目标会话当前的**核心目标、未闭环待办（Active Todos）、已敲定技术/业务决策、关键文件路径与端口/标识符**必须全部保留在 `summary` 或已落入 `memory_ops`。
2. **去噪度**：
   - 明确被用户否决/取消的分支、已走通前的中间试错死胡同必须放入 `evict_seqs`，且**不得在 `summary` 中把已废弃方案误写成当前生效方案**。
3. **精确度**：
   - `evict_seqs` 与 `fold_seqs` 必须仅来自 `session_compact_inspect` 返回的真实 `seq`（且全部 `<= watermark_seq`），二者不可重叠；
   - 延续摘要 `summary` 必须紧凑清晰（优先分点，保留关键 `seq` 指针以便回溯），避免复读冗长工具原文。
4. **记忆克制**：
   - 仅把跨会话真正有价值的稳定事实、决策、踩坑规则写入 `memory_ops`；短期细节用 `tier: "archive"` 沉降冷库，保持热 `memory.md` 短小精悍。
5. **必然闭环**：
   - 必须调用 `session_compact_apply` 一次性原子提交整理补丁，严禁只输出口头分析而不落盘。
