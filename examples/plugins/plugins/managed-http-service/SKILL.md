---
name: 团队书签库
description: 演示托管常驻 http_service + SQLite + Streamable HTTP MCP + RPC + Web UI 的全栈参考插件
allowed-tools: read, mcp_call
---

# Skill: managed-http-service（托管全栈服务示例）

本插件启用后由 Astmora 通用 `PluginRuntimeSupervisor` 自动拉起并托管，自动将 `/mcp` 同步为 `plugin-managed-http-service`。

## 可用 MCP 工具（`mcp_id: "plugin-managed-http-service"`）

- `bookmark_list`：按关键字 `q` 或分组 `tag` 查询已收藏的书签。
- `bookmark_add`：新增书签（参数：`title`、`url`、可选 `tag`、`notes`）。
- `bookmark_delete`：按 `id` 删除书签。
