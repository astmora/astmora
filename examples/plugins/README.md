# Astmora 通用插件开发者参考示例集 (`examples/plugins`)

> **完整开发规范、零 `<iframe>` SDK 参考与脚手架手册**：请优先阅读 [docs/design/plugin-developer-guide.md](../../docs/design/plugin-developer-guide.md)，配套 SDK 位于 [packages/astmora-plugin-sdk/](../../packages/astmora-plugin-sdk/README.md)，脚手架与规范校验工具为 [scripts/astmora_plugin_tool.py](../../scripts/astmora_plugin_tool.py)。

本目录提供 **4 个渐进式、零宿主源码修改、开箱即跑** 的参考示例插件，完整覆盖 Astmora 通用插件平台的全部能力——且本目录本身就是一个标准的本地插件市场源（内置 `registry.json`）。

---

## 1. 四个示例怎么选？

| 示例目录 | 难度 | 形态 | 演示的核心能力 |
| :--- | :--- | :--- | :--- |
| `plugins/hello-workbench/` | 入门 | **原生 ESM 零 iframe**（无后端） | `nav_entry.ui_module: ui/entry.mjs` + `workbench_panels[].ui_module: ui/panel.mjs`（P2P 自动同步安装到本地客户端 + 直接挂载宿主 DOM，零 `<iframe>`，同时保留 `html_entry` 兼容兜底）+ 5 类工作台 `contributes` + 统一主控主机存储（乐观锁 KV / SSE 实时同步 / 对话上下文注入 / 动态状态栏） |
| `plugins/script-rpc-toolkit/` | 进阶 | **按需脚本后端 (`script_rpc`)** | 零常驻进程后端 `scripts/rpc.py`、前端 `window.astmora.rpc.call()`、Cmd+K 直接调用 RPC、Vault 加密凭据自动注入（`secret: true`）、插件独立 `${DATA_DIR}` 读写、`SKILL.md` 给 Agent 赋能 |
| `plugins/managed-http-service/` | 全栈 | **自动托管常驻服务 (`http_service`)** | 纯 Python 标准库常驻服务（SQLite + `/health` + `/ui` + `/rpc` + Streamable HTTP `/mcp`），Astmora 自动分配空闲端口、拉起/重启/停用回收、自动同步 3 个 MCP 工具给 Agent、`${runtime.proxy_url}/ui` 自动通过宿主反向代理挂到侧栏和右侧面板（无状态 P2P 客户端零安装直接访问） |
| `plugins/guard-hook-policy/` | 安全 | **声明式安全守卫 (`guard` / `hooks`)** | 不改内核源码实现 `before_tool` 阻断、生产变更人工审批、脚本审查与 `--dry-run` 降级参数、`after_tool` 敏感凭据/手机号自动脱敏 |

---

## 2. 两种快速体验方式

### 方式 A：作为本地市场源一键安装（推荐，完整体验零信任扫描与 SHA-256 校验）
1. 打开 Astmora 工作台 → **插件管理 (`/plugins`)** → 切到 **插件市场**；
2. 点击 **添加市场源**：
   - ID：`examples`
   - 名称：`官方示例插件源`
   - 地址：填写本仓库 `examples/plugins` 的本地绝对路径；
3. 点击 **同步市场索引**，即可一键安装、启用、配置、卸载以上 4 个示例插件。

### 方式 B：直接拷贝到运行时目录本地开发调试
```bash
mkdir -p _ai/plugins
cp -r examples/plugins/plugins/hello-workbench _ai/plugins/
```
刷新 `/plugins` 页面即可看到插件生效（托管服务 `managed-http-service` 启用后会自动拉起进程）。

---

## 3. 插件开发规范速查

### 目录结构（全形态统一）
```text
my-plugin/
├── PLUGIN.yaml          # 必需：统一清单（元数据 / config_schema / contributes / runtime / hooks / mcp_servers）
├── SKILL.md             # 可选：给 Agent 读的操作手册（纯 UI 插件可省略，避免污染 Agent Skill 池）
├── ui/                  # 可选：原生零 iframe 模块（推荐：entry.mjs + entry.css / panel.mjs）或兼容 HTML 沙箱（index.html）
└── scripts/             # 可选：script_rpc 脚本、http_service 启动器、或 Guard Hook 脚本
```

### 工作台贡献点（`contributes`）
- `commands`：挂载到 `Cmd/Ctrl+K` 命令面板，支持动作 `open_ui` | `open_panel` | `run_prompt` | `emit_event` | `rpc` | `open_url`
- `slash_commands`：挂载到聊天输入框 `/` 自动补全，支持 `{{args}}` 参数插值
- `workbench_panels`：挂载到聊天页右侧工作台 Tab（支持 `ui_module` 原生零 iframe 模块、`html_entry` 本地沙箱或 `url: "${runtime.proxy_url}/ui"` 宿主反向代理）
- `status_bar`：挂载到底部状态栏（`left` / `right`），点击可触发任意已声明 `command`
- `composer_actions`：挂载到聊天输入框工具栏快捷按钮

### `window.astmora` v2 沙箱桥接权限（`bridge_scopes`）
- **免鉴权**：`plugin.info`、`theme.get/onChange`、`context.get/onChange`、`ui.toast/setPageContext/navigate/openPanel`、`commands.execute`、`events.on`
- **需声明 Scope**：
  - `storage`：`window.astmora.storage.{list, get, set, delete}`（SQLite 私有隔离 KV + 乐观锁）
  - `rpc`：`window.astmora.rpc.call(method, params)`（安全代理到本插件后端）
  - `chat:compose`：`window.astmora.chat.{insertContext, send}`
  - `ui:statusbar`：`window.astmora.statusBar.{set, clear}`
  - `workspace:read`：`window.astmora.workspace.{listFiles, readFile}`
  - `agents:read` / `queues:read` / `queues:write` / `board:read` / `events:emit`

### 托管运行时自动注入的标准环境变量
| 环境变量 | 说明 |
| :--- | :--- |
| `ASTMORA_PLUGIN_ID` | 当前插件 ID |
| `ASTMORA_PLUGIN_DIR` | 插件根目录 |
| `ASTMORA_PLUGIN_DATA_DIR` | 插件专属持久化目录（`${DATA_DIR}`） |
| `ASTMORA_PLUGIN_PORT` | 自动分配的本机空闲端口（`${PORT}`，仅 `http_service`） |
| `ASTMORA_SERVER_URL` | Astmora 主服务地址（用于双向事件回推） |
| `ASTMORA_PLUGIN_CFG_<KEY>` | `config_schema` 中用户配置的非敏感字段 |
| `ASTMORA_PLUGIN_<ID>_<KEY>` | Vault 加密托管的 `secret: true` 字段（绝不回显给前端） |

---

## 4. 本地自检与索引生成

运行自带端到端自检脚本（编译检查所有脚本、生成/校验 `registry.json` 并实测 4 个示例的真实运行链路）：

```bash
python3 examples/plugins/verify_examples.py --write-registry
```
