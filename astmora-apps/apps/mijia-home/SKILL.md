---
name: mijia-home
description: "控制米家（Mi Home / MIoT）智能家居设备、查询家庭/房间实时状态、调光调温、执行手动场景与耗材监控。通过 `astmora app call mijia-home <method>` CLI 调用。"
tools:
  - read
  - bash
---

# 米家智能家居控制手册（`mijia-home` · Skill + CLI）

本应用为 Astmora 接入米家（Mi Home / MIoT）生态，提供全屏原生控制面板、右侧快捷面板以及通过统一 CLI（`astmora app call mijia-home <method>`）调用的 11 个智能家居控制能力。

## 快速上手

```bash
# 查看全部方法与参数说明
astmora app methods mijia-home

# 1. 确认登录状态
astmora app call mijia-home auth.status

# 2. 按房间或关键词查找设备
astmora app call mijia-home devices.list --room_name 客厅 --online_only true

# 3. 查规格与实时状态
astmora app call mijia-home devices.spec --did <did>
astmora app call mijia-home devices.state_slim --did <did>

# 4. 控制属性（开关 / 亮度 / 温度 / 批量设置）
astmora app call mijia-home devices.set_property --json '{"did":"<did>","prop_name":"on","value":true}'
astmora app call mijia-home devices.set_property --json '{"did":"<did>","items":[{"prop_name":"on","value":true},{"prop_name":"brightness","value":60}]}'

# 5. 执行动作 / 手动场景 / 耗材检查
astmora app call mijia-home devices.run_action --json '{"did":"<did>","action_name":"start-sweep"}'
astmora app call mijia-home scenes.list
astmora app call mijia-home scenes.run --scene_name 回家模式
astmora app call mijia-home consumables.list
```

## 标准操作流程

1. **确认登录状态**：首次操作前执行 `astmora app call mijia-home auth.status`。
   - 若 `logged_in` 为 `false`，执行 `astmora app call mijia-home auth.start_qr_slim` 发起扫码登录，并提醒用户在 Astmora 左侧「米家家居」界面或右侧快捷面板中打开手机「米家 App」扫码确认。
   - 不要向用户索要小米账号明文密码；统一使用官方扫码登录或自动续期。
2. **定位目标设备**：执行 `astmora app call mijia-home devices.list`（支持 `--room_name`、`--keyword`、`--category`、`--online_only true`）获取精确 `did`、`name`、`room_name`、`online` 与 `sensitive` 标记。
   - 若同一关键词匹配到多个设备，先列举房间与设备名请用户确认，避免误控其他房间设备。
   - 若设备 `online` 为 `false`，明确告知用户该设备当前离线。
3. **先查规格再写入**：控制不熟悉型号的设备前，先执行 `astmora app call mijia-home devices.spec --did <did>`，确认属性名（`prop_name`）、取值范围（`range`）或枚举项（`value_list`）及动作名（`action_name`）。
4. **读取状态或执行控制**：优先使用 `--json '{...}'` 传入布尔值、数字与数组，避免类型歧义。

## 安全与体验守则

- **敏感设备二次确认**：遇到 `sensitive: true` 的设备（如智能门锁 `lock`、摄像机 `camera`）或可能影响居家安全的动作（开锁、关闭安防监控、断电冰箱/路由器）前，**必须先向用户明确复述设备名、房间与拟执行操作，获得用户确认后再执行写操作**。
- **不要编造状态**：如果设备返回离线或属性不可读，如实反馈错误原因，不要猜测当前开关或温度。
- **回复清晰简明**：执行控制后简洁汇报「设备名（房间）· 变更项 → 目标值 / 执行结果」。

## 可用 CLI 方法速查（`astmora app call mijia-home <method>`）

| 方法 (`method`) | 用途 |
| :--- | :--- |
| `auth.status` | 查看登录状态、服务器区域与缓存设备数 |
| `auth.start_qr_slim` | 发起米家 App 扫码登录或静默续期 |
| `homes.list` | 列出所有家庭及房间 |
| `devices.list` | 按家庭/房间/关键词/类别检索设备 |
| `devices.spec` | 获取设备 MIoT-Spec 属性与动作定义 |
| `devices.state_slim` | 读取设备当前实时属性 |
| `devices.set_property` | 设置设备单个或批量属性 |
| `devices.run_action` | 执行设备 MIoT 动作 |
| `scenes.list` | 列出手动场景 |
| `scenes.run` | 触发执行手动场景 |
| `consumables.list` | 查询滤芯等耗材余量 |
