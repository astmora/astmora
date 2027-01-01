# Astmora 工作台应用开发指南（`APP.yaml` v1 · 完整版）

Astmora 将产品扩展彻底划分为两套独立体系，**人用界面与 AI 能力清晰解耦**：

| 体系 | 面向谁 | 清单与安装目录 | 商店仓库与 API | SDK / 脚手架 / Skill |
| :--- | :--- | :--- | :--- | :--- |
| **工作台应用（Apps）** | 人直接使用（应用目录内自带 `SKILL.md` + CLI 让 AI 同步操作） | `APP.yaml` + `SKILL.md` · `_ai/apps/<id>/` | `astmora-apps` · `/api/apps/workbench/*` & `/api/apps/store/*` | `@astmora/app-sdk` · `astmora_app_tool.py` · **`astmora-app-dev` 插件** |
| **智能体能力（Capabilities）** | Agent / 系统内核（无独立界面：技能、SOP、守卫、通道） | `PLUGIN.yaml` / `SKILL.md` · `_ai/plugins/<id>/` | `astmora-plugins` · `/api/plugins/*` & `/api/plugins/market/*` | `@astmora/plugin-sdk` · `astmora_plugin_tool.py` |

两套体系仅共享底层安全与运行时原语：零信任静态扫描（`static_scan_pack`）、`tree_sha256` 树哈希、加密凭证库（Vault）、受管进程监督器与事件总线。

---

## 0. 四条核心架构边界（不可违背铁律）

1. **应用自包含边界**：每个工作台应用是一个完整独立目录 `apps/<id>/`（本地运行态 `_ai/apps/<id>/`），`APP.yaml`、`ui/`、`scripts/`、`tests/` 与应用自带 `SKILL.md` 全部保存在应用自身目录下。
2. **外部 AI 协同零拷贝边界**：应用的 `scripts/` 由 Astmora 宿主统一托管并受控访问 Vault 凭据与 `${DATA_DIR}`；应用自带的 `SKILL.md` 只声明 `astmora app call <id> <method>` 与 `astmora app methods <id>`。同步到外部工具（Claude Code / Codex / Antigravity）时**只暴露单个 `SKILL.md`**，绝不向外拷贝后端脚本或凭据。
3. **插件与蓝图归属边界**：面向智能体的通用能力包（包括官方应用开发套件 `astmora-app-dev`）一律作为 **Astmora 插件**（`PLUGIN.yaml` + `SKILL.md`）维护在 `astmora-plugins/plugins/<id>/`、本地装在 `_ai/plugins/<id>/`；专职智能体维护在 `astmora-plugins/blueprints/<id>.yaml`（如「应用工坊」`app-builder.yaml`）。**严禁在 `astmora-apps/` 下新建 `skills/` 目录**。
4. **二元 UI 与零信任边界**：仅允许 `native`（`ui.ui_module` 零 iframe ESM）与 `service`（`ui.url` 托管反代），永久禁止 `html_entry`、`<iframe>`、裸全局 CSS、软链接及任何硬编码密钥/私网主机 IP。

### 双入口共创方式

无论你是普通 Astmora 用户还是专业开源开发者，都复用同一套单一事实来源（`@astmora/app-sdk` + 官方插件 `astmora-plugins/plugins/astmora-app-dev/`）：

1. **Astmora 内部（插件 + 蓝图原生体系）**：在插件市场安装 **`astmora-app-dev` 插件**（装入 `_ai/plugins/astmora-app-dev/`），或在蓝图市场一键拉起 **`应用工坊（app-builder）`** 专职智能体。描述需求即可自动建骨架、写深浅双色零 iframe UI 与后端、跑通 `--strict` 校验并写入 `_ai/apps/<id>/` 热预览。
2. **外部 AI 编程工具（Claude Code / Codex / Antigravity / OpenCode）**：
   ```bash
   bash astmora-apps/tools/install-dev-plugin.sh
   ```

---

## 1. 工作台应用固定二元规范（仅 `native` 与 `service`）

为彻底消除多套渲染路径带来的割裂，`APP.yaml` v1 **强制只允许两种应用形态**，商店构建与严格校验一律拒绝已废弃的 `html_entry`（iframe 沙箱 HTML）：

| 形态 / 层级 | `APP.yaml` UI 入口 | 后端形态 | 渲染与通信 | 典型场景 |
| :--- | :--- | :--- | :--- | :--- |
| **L0 · 原生纯前端** | `ui.ui_module: ui/entry.mjs` | 无（使用 Host A `sdk.storage` SQLite KV） | 零 `<iframe>`，直接挂载宿主 DOM / Shadow DOM；P2P 磁盘 + IndexedDB `304` 毫秒级热缓存 | 便签、工具面板、轻量可视化、纯客户端协作应用（`hello-workbench`） |
| **L1 · 原生 + 脚本 RPC** | `ui.ui_module: ui/entry.mjs` | `runtime.kind: script_rpc`（按需拉起 Python/Node） | 前端经 `sdk.rpc.call()` 透传至 Host A 执行脚本，无需常驻进程 | 本地 CLI 封装、代码分析、批量处理（`script-rpc-toolkit`） |
| **L2 · 原生 + 常驻托管服务** | `ui.ui_module: ui/entry.mjs` | `runtime.kind: http_service`（托管守护进程） | 前端经 `sdk.rpc` / `sdk.hostFetch` / WebSocket 直连 Host A 托管服务 | 运维终端、SQL/Redis、网络管理、IoT 中枢（`ops-studio`、`net-studio`、`mijia-home`） |
| **Service · 完整 Web 服务** | `ui.url: ${runtime.proxy_url}/...` | `runtime.kind: http_service`（或外部 URL） | 宿主反代嵌入已有完整独立 Web 前后端（自动重写 Cookie / WS / SSE） | 已有成熟独立前后端的应用（`astmora-studio`、`astmora-pm`、ComfyUI、Grafana） |

> **硬约束**：`ui.ui_module` 与 `ui.url` 必须**二选一**，不可同时声明，严禁出现 `html_entry`。完整 JSON Schema 见 [`app-yaml-schema.json`](../tools/app-yaml-schema.json)。

---

## 2. 5 分钟快速创建应用

```bash
# L0：零 iframe 原生前端（数据自动存在 Host A `sdk.storage`）
python3 scripts/astmora_app_tool.py init _ai/apps/team-notes --id team-notes --name "团队便签" --tier l0

# L1：零 iframe 前端 + 按需 script_rpc 主机脚本后端
python3 scripts/astmora_app_tool.py init _ai/apps/repo-tool --id repo-tool --name "仓库工具" --tier l1 --lang python

# L2：零 iframe 前端 + 常驻托管 http_service（自带 /health /rpc 与 Skill + CLI 协同）
python3 scripts/astmora_app_tool.py init _ai/apps/my-console --id my-console --name "研发控制台" --tier l2 --lang node
```

*(如仅克隆了 `astmora-apps` 独立商店仓库，将 `scripts/astmora_app_tool.py` 替换为 `tools/astmora_app_tool.py` 即可，自带零依赖 SDK。)*

---

## 3. `APP.yaml` 标准清单示例（`schema_version: 1`）

```yaml
schema_version: 1
id: my-console
name: 研发控制台
version: 1.0.0
category: engineering
tags: [devtools, skill-cli]
license: Apache-2.0
authors: [your-handle]
icon: terminal
description: 零依赖研发控制台，支持人机协同操作与跨端 P2P 访问。

ui:
  ui_module: ui/entry.mjs          # 原生零 iframe ESM 主入口（与 url 二选一）
  title: 研发控制台
  icon: terminal
  open_mode: embed                 # embed | external
  show_in_sidebar: true
  app_chrome: true
  accent_color: "#16774e"          # 推荐与 Astmora 玉石绿保持一致
  bridge_scopes: [rpc, storage, chat:compose, ui:statusbar]

contributes:
  commands:
    - id: open-main
      title: 打开研发控制台
      action: { type: open_ui }
  workbench_panels:
    - id: quick
      title: 快捷面板
      ui_module: ui/panel.mjs
      default_width: 420
      bridge_scopes: [rpc, storage, chat:compose]

runtime:
  kind: http_service               # script_rpc | http_service
  command: node
  args: [scripts/server.mjs, --port, "${PORT}", --data-dir, "${DATA_DIR}"]
  health_path: /health
  rpc_path: /rpc
  auto_start: true
  timeout_secs: 20

agent:                             # 强烈推荐：AI-Native Skill + CLI 协同桥接
  guide: SKILL.md                  # 供中枢与 Agent 按需加载的操作手册
  cli:
    name: my-console
    summary: astmora app call my-console <method> [--json '{...}']
  required_tools: [read, bash]

permissions:
  exec_scripts: true
  filesystem_write: plugin_data_only
  network_domains: ["127.0.0.1"]
```

---

## 4. 官方零依赖 SDK（`@astmora/app-sdk`）

详见 [`tools/sdk/`](../tools/sdk/README.md) 与 [SDK 完整速查手册](./sdk-api-reference.md)：

- **前端零构建注入**：宿主调用 `mount(container, sdk)` 直接注入运行时能力：
  - 数据与后端：`sdk.storage`（带 `expectedVersion` 乐观锁防跨端覆盖）、`sdk.rpc.call`、`sdk.hostFetch`
  - 安全出网与凭据：`sdk.net.fetch`（支持 `credentialId` + `{{secret:<field>}}` 服务端代注，明文永不进浏览器）、`sdk.credentials`（元数据读写）
  - 跨端组网与协同：`sdk.mesh.listNodes`、`sdk.chat.insertContext/send`、`sdk.events.on/emit`、`sdk.queues`、`sdk.theme`、`sdk.ui.statusbar`
  - 辅助函数：`defineApp`、`saveWithOptimisticRetry`、`el`（XSS 安全 DOM 构造）
- **Node.js 后端（>=20）**：`defineHttpAppServer`、`runAppScriptRpc`、`createAppHostClient`（支持 `resolveCredential` / `openMeshForward` / `emitEvent`）
- **Python 后端（>=3.10）**：`serve_http_app`、`run_app_script_rpc`、`AppHostClient`

---

## 5. 视觉统一与零信任安全红线

- **统一 Design System**：详见 [design-tokens.md](./design-tokens.md)
  - 始终读取 `--astmora-*` 变量并监听 `sdk.theme.onChange`，确保亮色（`#f6f8fa/#ffffff`）、暗色（侧边栏 `#0b0e0e` → 画布 `#121515` → 卡片 `#181d1d`）、象牙白三主题无缝一致；
  - 必须使用 **Shadow DOM** 或 `.app-<id>` 前缀隔离样式，禁止任何裸全局选择器（`*`、`body`、`button` 等）。
- **零信任红线**：详见 [security-and-review-gates.md](./security-and-review-gates.md)
  - 严禁 `html_entry` / `<iframe>`、软链接、硬编码密钥/个人路径/私网主机 IP、未声明的外网域名、以及 `node_modules/` / `.data/` 等运行产物。
- **人机共生最佳实践**：所有 L1/L2 应用都应附带 `SKILL.md` 说明全部 `astmora app call <id> <method>` 用法，做到“造一个应用 = 给人类一个好界面 + 教会 AI 一项新能力”。

---

## 6. 校验、调试与发布

```bash
# 1. 严格模式本地校验（必须 0 error）
python3 scripts/astmora_app_tool.py validate _ai/apps/my-console --strict

# 2. 校验整个 astmora-apps 商店仓库并刷新 registry.json
python3 astmora-apps/tools/build_registry.py
```

- **本地热预览**：放在 `<workspace>/_ai/apps/<id>/`，在 Astmora 工作台刷新即可出现在应用栏。
- **工作台一键发布**：在 **「应用 → 应用商店 → 发布本地应用」** 提交至 Hub 审核队列（服务端自动执行零信任扫描与 `tree_sha256` 校验）。
- **开源 PR 发布**：放入 `astmora-apps/apps/<id>/` 并提 PR，GitHub Actions（`verify-apps.yml`）自动校验通过后合并上架。
