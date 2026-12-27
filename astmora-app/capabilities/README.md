# Capabilities 能力资产根目录

`astmora-app` 保持极简内核（[../astmora-core](../../astmora-core) 自动叠加内置 `session-compact` 内核包，本目录不预置业务能力包）：

- `plugins/`：通过「应用商店 (`/apps`)」或「能力中心 (`/plugins`)」从 `astmora-plugins` 官方市场按需零信任安装的工作台应用（`kind: app`）、智能体技能（`kind: skill`）与系统扩展（`kind: extension`），或用户自建自定义包。
- `packs/` 与 `blueprints/`：从官方市场安装的 SOP 组合包与角色模板（不在仓库内预置业务包）。
