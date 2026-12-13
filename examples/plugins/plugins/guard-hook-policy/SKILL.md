---
name: 安全守卫与脱敏钩子
description: 演示 before_tool 阻断/人工审批/降级参数与 after_tool 输出脱敏的安全插件范例
allowed-tools: read
---

# Skill: guard-hook-policy（工具执行守卫与脱敏）

当本插件挂载到智能体后，以下守卫策略自动在内核工具调度前后生效（所有钩子脚本异常均严格 fail-closed）：

1. **直接阻断（`block`）**：命中 `DROP DATABASE` 的 `bash` 命令直接拦截。
2. **人工审批（`require_approval`）**：携带 `--env prod` 的命令需人工审批通过后才能执行。
3. **脚本审查与降级（`before_tool` -> `scripts/guard_hook.py`）**：
   - 检测到 `--force-delete` 时弹出人工审批，并提供 `--dry-run` 安全降级选项；
   - 其它常规命令放行并记录审计标记。
4. **输出自动脱敏（`after_tool` -> `scripts/guard_hook.py`）**：
   - 自动将工具输出中的 `BEARER_TOKEN=...` 或中国大陆 11 位手机号替换为脱敏掩码。
