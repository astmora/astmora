# `@astmora/plugin-sdk`

Astmora 官方零依赖插件开发工具包（前端零 `<iframe>` 原生 ESM + Node.js / Python 后端 Helper）。

完整开发手册请阅读：[docs/design/plugin-developer-guide.md](../../docs/design/plugin-developer-guide.md)。

## 包含文件

| 文件 | 用途 |
| :--- | :--- |
| `index.d.ts` | 前端零 iframe 原生插件 `AstmoraPluginSdk` 完整 TypeScript 类型定义（全 14 项 `bridge_scopes` 对齐） |
| `index.mjs` | 前端极简辅助函数：`definePlugin`、`saveWithOptimisticRetry`、`formatModuleSourceLabel`、`el` |
| `server/node.mjs` + `node.d.ts` | Node.js (>=20) 零依赖后端 SDK：`defineHttpPluginServer`（自动提供 `/health` `/rpc` `/mcp`）、`runScriptRpc`、`readPluginRuntimeEnv`、`createHostClient` |
| `server/python_sdk.py` | Python (>=3.10) 纯标准库后端 SDK：`serve_http_plugin`、`run_script_rpc`、`PluginRuntimeEnv`、`HostClient`、`McpTool` |

## 快速初始化与验收

```bash
# 生成符合规范的零 iframe 插件骨架（支持 l0 / l1 / l2）
python3 scripts/astmora_plugin_tool.py init ./my-plugin --id my-plugin --name "我的插件" --tier l2 --lang node

# 一键规范 + 安全扫描 + tree_sha256 验收
python3 scripts/astmora_plugin_tool.py validate ./my-plugin --strict
```
