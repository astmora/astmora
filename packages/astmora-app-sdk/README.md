# `@astmora/app-sdk`

零外部依赖的 **Astmora 工作台应用（Workbench Apps）** 官方开发 SDK（基于 `APP.yaml` v1 规范）。

- **前端原生零 iframe**：`index.mjs` + `index.d.ts`（`defineApp`、`saveWithOptimisticRetry`、`el`、`formatModuleSourceLabel`）
- **Node.js 托管后端（L1 / L2）**：`server/node.mjs` + `server/node.d.ts`（`defineHttpAppServer`、`runAppScriptRpc`、`readAppRuntimeEnv`、`createAppHostClient`）
- **Python 托管后端（L1 / L2）**：`server/python_sdk.py`（`serve_http_app`、`run_app_script_rpc`、`AppRuntimeEnv`、`AppHostClient`、`McpTool`）

快速脚手架与校验工具：

```bash
# 创建 L0 / L1 / L2 工作台应用（自动生成 APP.yaml）
python3 scripts/astmora_app_tool.py init _ai/apps/my-app --id my-app --name "我的应用" --tier l2 --lang python

# 严格模式校验（APP.yaml、零 iframe ESM、CSS 隔离、零信任安全、tree_sha256）
python3 scripts/astmora_app_tool.py validate _ai/apps/my-app --strict
```

详见 [docs/design/app-developer-guide.md](../../docs/design/app-developer-guide.md)。
