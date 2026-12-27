---
name: 团队书签库
description: "演示托管常驻 http_service + SQLite + Skill + CLI + RPC + Web UI 的全栈参考应用。通过 `astmora app call managed-http-service <method>` 操作。"
tools:
  - read
  - bash
---

# Skill: managed-http-service（托管全栈服务示例 · Skill + CLI）

本应用启用后由 Astmora 通用运行时自动拉起，UI 与智能体共用 `/rpc` 网关，支持通过 `astmora app call managed-http-service <method>` 命令行调用。

## 可用 CLI 方法

```bash
astmora app call managed-http-service stats
astmora app call managed-http-service list --json '{"q":"关键词"}'
astmora app call managed-http-service add --json '{"title":"Astmora 文档","url":"https://example.com","tag":"docs"}'
astmora app call managed-http-service delete --json '{"id":1}'
```
