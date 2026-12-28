# plugin_restart MCP 工具落地（fb_f3074e7c6147 平台侧根治）
2026-12-28 落盘。本文档为交付物之一：给后续 SKILL/GUIDE 固化提供唯一事实源。

## 落点（astmora-app/server/src/plugins/registry.rs）
WorkbenchAppToolProvider（app_call 宿主，id=astmora-workbench-apps）旁新增第 2 个工具 `plugin_restart`：

| 钩子 | plugin_restart 处理 |
|---|---|
| tools_for_session | Main/Fork/Background → [app_call, plugin_restart]；Compact/Review → 空 |
| hub_tool_scope | MAIN_DECISION \| FORK_GENERAL（与 app_call 同权限面） |
| tool_activation_policy | Resident（Round 0 即挂载） |
| classify_safety | ExclusiveSerial（非 workspace 写） |
| execute | dispatch → exec_plugin_restart → registry.restart_runtime(id) → snapshot |

exec_plugin_restart：解析 plugin_id（别名 id 兼容）→ validate_id → restart_runtime → 返回 {ok, plugin_id, action:"restart", runtime:{pid,port,base_url,mcp_url,...}}。
restart_runtime 复用 supervisor.stop（精确 PID kill，天然防 pkill -f 自匹配）+ ensure_started（含 FAILED_START_COOLDOWN 退避）+ sync_declared_mcp_servers。

## 内部机制链（已核验，勿再侦察）
- registry.rs restart_runtime L715-726 → supervisor.rs restart L857-863（stop + ensure_started）。
- HTTP 侧既有路由 POST /api/plugins/{id}/restart（http/plugins.rs L918）——plugin_restart 工具是其 agent 面镜像。
- app_call 工具已在 http/mod.rs L481 注册 tool_provider，plugin_restart 随同一 provider 自动注册，零额外接线。

## auto_start 语义核实（只读走读结论）
「插件停后未自动拉起」根因＝**无常驻监督循环**：auto_start 仅在惰性 reconcile 时生效——
registry.rs L220/L264（enabled && http_service && auto_start → ensure_started）只在 list_all / install / apply_synced_plugin_state 等操作触发时跑；
进程意外退出后，直到下一次有人调 list_all/HTTP 状态查询才会被 reconcile 拉起。
FAILED_START_COOLDOWN（supervisor.rs L637-645）防 respawn 风暴：同 fingerprint 启动失败冷却期内直接返回缓存错误不再拉起。
**语义结论：auto_start ≠ 常驻看门狗，是「惰性自愈」——实测停后未拉起属预期行为，与配置一致，无缺陷。**
（supervisor.rs L592-631 的 restarts 计数是 ensure_started 内对既有进程的 kill+respawn 计数，非 crash 看门狗。）

## 插件 SKILL/GUIDE 固化建议（第 ③ 步，未尽事项）
- _ai/plugins/<id>/SKILL.md 增补：「改插件 scripts 后调 plugin_restart(plugin_id) 重启生效」；
- 全局基因 gene-0db0b1708c24 的「平台侧托管重启入口已入提案池」更新为「已落地，配方降级为兜底手段」。

## 验证口径
cargo build --lib + 定向 cargo test（plugins 相关过滤词）→ 唯一判定行 VERIFY-OK-PLUGIN-RESTART。
