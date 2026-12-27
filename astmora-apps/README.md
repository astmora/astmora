# Astmora Apps (`astmora-apps`)

Astmora 官方独立应用商店仓库（Independent App Store），与纯智能体技能仓库 `astmora-plugins` 物理分离，专门托管带有原生零 `<iframe>` 界面与可选托管后端的 **Astmora 工作台应用（`APP.yaml`）**。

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
