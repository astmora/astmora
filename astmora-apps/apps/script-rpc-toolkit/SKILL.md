---
name: 脚本 RPC 工具箱
description: "演示按需 script_rpc 后端、Vault 加密凭据注入与隔离数据目录持久化的参考应用。通过 `astmora app call script-rpc-toolkit <method>` CLI 调用。"
tools:
  - read
  - bash
---

# Skill: script-rpc-toolkit（按需脚本 RPC 示例 · Skill + CLI）

本应用无需常驻后台进程，通过 `scripts/rpc.py` 同时服务前端沙箱 UI（`window.astmora.rpc.call`）与智能体 CLI（`astmora app call script-rpc-toolkit <method>`）。

```bash
astmora app call script-rpc-toolkit ping
astmora app call script-rpc-toolkit hash_text --json '{"text":"hello"}'
astmora app call script-rpc-toolkit list_snippets
```

## 支持的 RPC 方法

- `ping`：返回应用运行时信息、已配置的 `tag_prefix` 以及是否已配置 Vault 加密密钥（不泄露明文）。
- `hash_text`：参数 `{ "text": "..." }`，计算 SHA-256；若配置了 Vault 密钥，额外返回 HMAC-SHA256 签名。
- `list_snippets`：读取应用私有数据目录中的全部代码/命令片段。
- `save_snippet`：参数 `{ "title": "...", "body": "..." }`，向应用私有数据目录追加一条片段。
- `delete_snippet`：参数 `{ "id": "..." }`，删除指定片段。
