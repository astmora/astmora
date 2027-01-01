# Astmora Apps (`astmora-apps`)

Astmora 官方开放应用商店与共创仓库（Independent App Store），与纯智能体技能仓库 `astmora-plugins` 物理分离，严格执行**二元工作台应用规范（`APP.yaml` v1）**——所有工作台应用仅允许两种形态：

1. **原生应用（`native`）**：声明 `ui.ui_module: ui/entry.mjs`（零 `<iframe>` 原生 ESM 模块，直接挂载宿主 DOM / Shadow DOM，支持客户端 P2P 磁盘 + IndexedDB `304` 毫秒级热缓存），可选配 `script_rpc`（L1）或 `http_service`（L2）托管后端。
2. **服务应用（`service`）**：声明 `ui.url: ${runtime.proxy_url}/...`（或 `runtime.ui_path` / 外部 URL）配合 `http_service` 托管后端，用于接入已有完整独立 Web 前后端的服务型软件。

> 旧版 `html_entry`（iframe 沙箱 HTML）已正式废止，商店构建与严格校验一律拒绝入库。

---

## 一键安装 AI 共创开发 Skill（推荐）

内置官方跨 Agent 开发 Skill **[`skills/astmora-app-dev/`](./skills/astmora-app-dev/SKILL.md)**（支持 Astmora Workbench、Claude Code、Codex、Antigravity、OpenCode），自带 `APP.yaml` JSON Schema、`@astmora/app-sdk` 速查、统一玉石绿 Design Tokens、零信任安全红线与独立脚手架工具：

```bash
bash skills/astmora-app-dev/scripts/install-skill.sh
```

安装后直接向你的 AI 助手提出需求（如 *「帮我开发一个 Astmora 应用……」*），即可自动完成选型、脚手架生成、深浅主题 UI、后端与 `SKILL.md` 编写及 `--strict` 校验。

---

## 仓库结构

```text
astmora-apps/
├── apps/
│   └── <app-id>/
│       ├── APP.yaml          # 应用标准清单（schema_version: 1）
│       ├── ui/               # 原生零 iframe ESM 模块（entry.mjs / panel.mjs / *.css）
│       ├── scripts/          # 可选托管后端（L1 script_rpc / L2 http_service）
│       ├── tests/            # 推荐：RPC 与核心逻辑自动化测试
│       └── SKILL.md          # 推荐：AI 协同使用手册（astmora app call <id> <method>）
├── skills/
│   └── astmora-app-dev/      # 官方跨 Agent 应用共创 Skill（含 references/templates/scripts）
├── tools/
│   ├── astmora_app_tool.py   # 独立版脚手架（init）与严格校验器（validate --strict）
│   ├── build_registry.py     # 脱敏扫描 + SHA-256 校验 + 生成 registry.json
│   ├── app-yaml-schema.json  # APP.yaml v1 JSON Schema（IDE 自动补全）
│   └── sdk/                  # 零依赖 @astmora/app-sdk（前端 + Node + Python）
├── CONTRIBUTING.md           # 社区共创与 PR 审核指南
└── registry.json             # 应用商店索引（schema_version: 1）
```

## 常用命令

```bash
# 1. 创建新应用骨架（支持 l0 / l1 / l2 与 node / python）
python3 tools/astmora_app_tool.py init apps/my-app --id my-app --name "我的应用" --tier l2 --lang node

# 2. 严格校验单个应用（APP.yaml、零 iframe ESM、CSS 作用域、零信任安全、tree_sha256）
python3 tools/astmora_app_tool.py validate apps/my-app --strict

# 3. 校验整个商店仓库并重新生成 registry.json
python3 tools/build_registry.py

# 4. 仅校验不写入（CI 模式）
python3 tools/build_registry.py --check
```

更多共创规范与提交流程请见 [CONTRIBUTING.md](./CONTRIBUTING.md)。
