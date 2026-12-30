# Astmora Apps (`astmora-apps`)

Astmora 官方独立应用商店仓库（Independent App Store），与纯智能体技能仓库 `astmora-plugins` 物理分离，严格执行**二元工作台应用规范（`APP.yaml` v1）**——所有工作台应用仅允许两种形态：

1. **原生应用（`native`）**：声明 `ui.ui_module: ui/entry.mjs`（零 `<iframe>` 原生 ESM 模块，直接挂载宿主 DOM / Shadow DOM，支持客户端 P2P 磁盘 + IndexedDB `304` 毫秒级热缓存），可选配 `script_rpc` 或 `http_service` 托管后端。
2. **服务应用（`service`）**：声明 `ui.url: ${runtime.proxy_url}/...`（或 `runtime.ui_path` / 外部 URL）配合 `http_service` 托管后端，用于接入已有完整独立 Web 前后端的服务型软件。

> 旧版 `html_entry`（iframe 沙箱 HTML）已正式废止，商店构建与严格校验一律拒绝入库。

## 仓库结构

```text
astmora-apps/
├── apps/
│   └── <app-id>/
│       ├── APP.yaml       # 应用标准清单（schema_version: 1）
│       ├── ui/            # 原生零 iframe ESM 模块（entry.mjs / panel.mjs / *.css）
│       ├── scripts/       # 可选托管后端（L1 script_rpc / L2 http_service）
│       └── SKILL.md       # 可选 AI 协同使用手册（人机共用）
├── tools/
│   └── build_registry.py  # 脱敏扫描 + SHA-256 校验 + 生成 registry.json
└── registry.json          # 应用商店索引（schema_version: 1）
```

## 常用命令

```bash
# 重新生成应用商店索引并执行零信任脱敏校验
python3 tools/build_registry.py

# 仅校验不写入
python3 tools/build_registry.py --check
```
