---
name: 脚本 RPC 工具箱
description: 演示按需 script_rpc 后端、Vault 加密凭据注入与插件数据目录持久化的参考插件
allowed-tools: read, bash
---

# Skill: script-rpc-toolkit（按需脚本 RPC 示例）

本插件演示如何在无需常驻后台进程的前提下，通过 `scripts/rpc.py` 同时服务前端沙箱 UI（`window.astmora.rpc.call`）与智能体 CLI 调用。

## 支持的 RPC 方法（stdin/stdout JSON 协议）

- `ping`：返回插件运行时信息、已配置的 `tag_prefix` 以及是否已配置 Vault 加密密钥（不泄露明文）。
- `hash_text`：参数 `{ "text": "..." }`，计算 SHA-256；若配置了 Vault 密钥，额外返回 HMAC-SHA256 签名。
- `list_snippets`：读取 `${ASTMORA_PLUGIN_DATA_DIR}/snippets.json` 中的全部代码/命令片段。
- `save_snippet`：参数 `{ "title": "...", "body": "..." }`，向插件私有数据目录追加一条片段。
- `delete_snippet`：参数 `{ "id": "..." }`，删除指定片段。
