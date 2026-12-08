# Astmora 换版后一次性活体验证清单（#87 缺陷①②③ + #93 去重闸）

> 任务来源：del_c8411c72b5（派自 task_fe2e1dc9eefa / #93 卡留痕锚点）。
> **前置条件（唯一）**：已执行单次 `scripts/dual_env_ops.sh deploy-dev` 完成换版，且新二进制
> 包含 commits `e93f802`、`0886eed`、`8339939`、`1ee168a`、`86773dd`。
> **本清单与配套脚本均为纯只读探针**：不含任何 restart / systemctl / deploy 调用
> （`post_restart_live_check.sh` 内置 grep 自检，见 C0）。
>
> 环境常量：
> - Dev API：`http://127.0.0.1:8000`
> - 真源 DB（run_events 活体读点，进程 fd 实证）：`/home/maxen/ai-workbench/.astmora/data/astmora.db`
> - 真源仓：`/home/maxen/ai-workbench/workspace/projects/astmora`
> - 时区纪律：`git log` 是 +0800，`/api/runtime/status.started_at` 是 UTC——比对须统一到同一时区
>   （教训来源 exp-87 缺陷③复测：dev-021715 曾因双时区误读误判「已含修复」）。

---

## 使用方式

```bash
cd /home/maxen/ai-workbench/workspace/projects/astmora/_ai/verification
bash post_restart_live_check.sh          # 一键串行跑完 C0..C9，每步 PASS/FAIL
bash post_restart_live_check.sh --since "2026-12-09T12:00:00"   # 只统计换版时刻之后的事件
```

脚本退出码：0 = 全 PASS；1 = 存在 FAIL；2 = 脚本被部署动作污染（自检失败，禁止运行）。
**换版后请等待 ≥40s 再跑**（缺陷②恢复器启动延时 5s、缺陷①恢复器启动延时 15s + 扫描/续派耗时）。

---

## C0 · 脚本安全自检（脚本自身，先于一切观测）

- [ ] **验证目标**：确认探针脚本不含任何重启/换版/部署调用，可安全在换版后窗口运行。
- **观测命令**：
  ```bash
  grep -nE 'systemctl|deploy-dev|restart|service (start|stop)|pkill|kill ' post_restart_live_check.sh
  # 期望：仅命中自检代码块与注释中的字符串字面量，无任何真实调用
  ```
- **期望结果**：脚本第 3 段 Self-check 断言通过（脚本运行时第一步自动执行并打印 `C0 PASS`）。
- **失败判据**：grep 命中真实 systemctl / deploy-dev / restart 调用行（非注释、非字符串比较）→ 脚本拒绝运行（exit 2）。
- **对应 commit**：本脚本自身（del_c8411c72b5 交付物），无源码 commit。

## C1 · 换版确认：运行二进制已含四项修复（前置闸门）

- [ ] **验证目标**：确认活体已是新二进制，避免再次对旧 sha 空跑探针（exp-87 双时区教训）。
- **观测命令**：
  ```bash
  curl -s http://127.0.0.1:8000/api/runtime/status | jq -r '.status | {git_sha, build_unix, started_at}'
  git -C /home/maxen/ai-workbench/workspace/projects/astmora log -1 --format='%H %ci' 86773dd
  # git_sha 应为新 sha（非 df5fdc346178）；build_unix ≥ 1796758357（86773dd 提交时刻 2026-12-09 03:59:19 +0800 = 1796764759 Unix）
  ```
- **期望结果**：`git_sha != "df5fdc346178"`，且换算后的 `build_unix` 不早于 86773dd 提交时间。
- **失败判据**：git_sha 仍为 `df5fdc346178` 或 build_unix 早于 86773dd → 换版未生效，C2..C9 全部判 N/A 并停止。
- **对应 commit+symbol**：`lifecycle.rs RuntimeStatus{git_sha,build_unix}`（astmora-core/src/runtime/lifecycle.rs L95-101）。

## C2 · #87 缺陷① 重启排空 fail-safe：事件留痕（核心）

- [ ] **验证目标**：重启丢失的在途委派被显式标记 `delegation_aborted_on_restart`，而非静默丢失。
- **观测命令**：
  ```bash
  sqlite3 -readonly /home/maxen/ai-workbench/.astmora/data/astmora.db \
    "SELECT id, session_id, json_extract(payload_json,'\$.task_id'),
            json_extract(payload_json,'\$.target_agent_id'),
            json_extract(payload_json,'\$.reason'), created_at
     FROM run_events WHERE kind='delegation_aborted_on_restart' ORDER BY id DESC LIMIT 10;"
  ```
- **期望结果**：若换版重启前确有在途委派（如本轮 del_c8411c72b5 所属泳道有未闭环 hub_delegated），
  则出现 ≥1 行；payload 五字段齐全：`task_id` / `target_agent_id` / `callback_session_id` /
  `reason="interrupted by server restart"` / `delegated_at`。
- **失败判据**：
  - 换版前存在未闭环 `hub_delegated`（无 fork_callback_delivered/collab_reply 闭环）但**零** aborted 标记 → 恢复器未生效；
  - 事件存在但 payload 缺 task_id/reason → 留痕结构损坏。
- **对应 commit+symbol+行号**：`e93f802` → `hub_control/gatekeeper.rs`：`DELEGATION_ABORTED_ON_RESTART` L136、
  `classify_lost_delegations` L144、`recover_aborted_delegations_on_restart` L536、幂等标记 L640-660；
  `0886eed` → `astmora-core/src/runtime/meta_tools/orchestrate.rs` L80（闭环识别）。

## C3 · #87 缺陷① 自动续派（行为验证）

- [ ] **验证目标**：被标记 aborted 的在途委派触发 mind-ops 自愈脑续派（briefing：「重启排空 fail-safe」）。
- **观测命令**：
  ```bash
  sqlite3 -readonly /home/maxen/ai-workbench/.astmora/data/astmora.db \
    "SELECT seq, role, substr(content,1,120), created_at FROM chat_history
     WHERE agent_id='intelligence-hub' AND session_id='mind-ops'
       AND content LIKE '%（系统续派 · 重启排空 fail-safe）%'
     ORDER BY seq DESC LIMIT 3;"
  ```
- **期望结果**：换版 started_at 之后出现 briefing 行（user 角色），随后有 assistant 回应表明续派决策已做；
  续派会产生新的 `hub_delegated` 事件（同 task_id 或新 task_id 接续）。
- **失败判据**：存在 aborted 标记但 mind-ops 无对应 briefing / 无新 hub_delegated → 只标记不续派（半交付）。
- **对应 commit+symbol+行号**：`e93f802` → `gatekeeper.rs` L645-683（briefing 文案 + `run_fixed_brain_turn(MIND_OPS_SESSION_ID, ...)` L675-687）。

## C4 · #87 缺陷① 幂等防重（二次重启不重复续派）

- [ ] **验证目标**：同一 task_id 不产生第二条 `delegation_aborted_on_restart`（重启循环/并发双跑保护）。
- **观测命令**：
  ```bash
  sqlite3 -readonly /home/maxen/ai-workbench/.astmora/data/astmora.db \
    "SELECT json_extract(payload_json,'\$.task_id'), COUNT(*) FROM run_events
     WHERE kind='delegation_aborted_on_restart' GROUP BY 1 HAVING COUNT(*) > 1;"
  ```
- **期望结果**：空结果（每个 task_id 至多 1 条标记）。
- **失败判据**：同一 task_id 出现 ≥2 条 → 幂等失效（`already_marked_task_ids` 口径未被消费）。
- **对应 commit+symbol+行号**：`e93f802` → `gatekeeper.rs` L604-622（marked 集合查询）+ `classify_lost_delegations` L144-158。
- **备注**：若换版后仅发生一次重启，此条天然 PASS（幂等窗口未触发）；标 N/A 亦可接受，但出现重复即为 FAIL。

## C5 · #87 缺陷② 重启后未响应回调补跑：事件留痕（核心）

- [ ] **验证目标**：重启后中枢脑（mind-ops / mind-tactical / mind-strategy）尾部未获回复的
  `[Delegation Completed]` / `[Background Fork Completed]` 回调被补跑，并留 `delegation_callback_replayed`。
- **观测命令**：
  ```bash
  sqlite3 -readonly /home/maxen/ai-workbench/.astmora/data/astmora.db \
    "SELECT id, session_id, json_extract(payload_json,'\$.tail_seq'),
            json_extract(payload_json,'\$.preview'), created_at
     FROM run_events WHERE kind='delegation_callback_replayed' ORDER BY id DESC LIMIT 10;"
  # 交叉：该 session 尾部在补跑后应出现 assistant 回应
  sqlite3 -readonly /home/maxen/ai-workbench/.astmora/data/astmora.db \
    "SELECT seq, role, substr(content,1,80) FROM chat_history
     WHERE agent_id='intelligence-hub' AND session_id='mind-tactical'
     ORDER BY seq DESC LIMIT 4;"
  ```
- **期望结果**：若换版前某 mind 脑尾部恰为未响应回调（本轮 mind-tactical 尾部多次承接 del_* 回调，概率高），
  则出现 ≥1 条 replayed 事件，payload 含 `tail_seq`/`tail_role`/`preview`；补跑后该 session 末尾出现 assistant 消息。
- **失败判据**：换版前 mind 脑尾部确为 user 回调（可用换版前快照判定）但零 replayed 事件 → 恢复器未生效。
- **对应 commit+symbol+行号**：`8339939` → `gatekeeper.rs`：`is_unresponded_callback_tail` L103-122、
  `recover_unresponded_mind_callbacks` L460-535、replay 事件 L484-497、补跑 brain turn L498-525。

## C6 · #87 缺陷② 幂等防重

- [ ] **验证目标**：同一 session 不重复补跑（24h 窗口内单次）。
- **观测命令**：
  ```bash
  sqlite3 -readonly /home/maxen/ai-workbench/.astmora/data/astmora.db \
    "SELECT session_id, COUNT(*) FROM run_events
     WHERE kind='delegation_callback_replayed' GROUP BY 1 HAVING COUNT(*) > 1;"
  ```
- **期望结果**：空结果（同 session 24h 内至多 1 条）。
- **失败判据**：同 session ≥2 条 → record_event 幂等保护失效。
- **对应 commit+symbol+行号**：`8339939` → `gatekeeper.rs` L456-459（幂等注释）+ L498-533（Err 分支跳过）。
- **备注**：单次换版场景天然 PASS；N/A 可接受。

## C7 · #87 缺陷③ 传感器补盲：unattended_reviewing_tasks 字段在位（核心）

- [ ] **验证目标**：hub sensor 快照暴露 `unattended_reviewing_tasks` 字段（serde 固定 JSON key——
  含修复的活体必然出现该字段，「字段缺失」比 strings 更可靠的负向证据，见 exp-87 复测纪律）。
- **观测命令**：
  ```bash
  curl -s http://127.0.0.1:8000/api/hub/autonomy | jq '.sensor | {has_field: (has("unattended_reviewing_tasks")), unattended_reviewing_tasks, actionable_self_heal_alerts, health_alerts}'
  ```
- **期望结果**：`has_field == true`；`unattended_reviewing_tasks` 为数组（可为空——空数组=当前无断链，
  字段存在本身即修复生效）；数组元素结构为 LaneIssueView（id/status/handler/updated_at）。
- **失败判据**：`has_field == false`（旧二进制 21-keys sensor，无该字段）→ 缺陷③仍在线。
- **对应 commit+symbol+行号**：`1ee168a` → `issues/autonomy.rs` L68（UNATTENDED_REVIEWING_THRESHOLD_SECS=600）、
  L133/L426-456/L493-510（快照采集）；`hub_control/autonomy.rs` L169/L390（透传）、L626-634（告警聚合）、L674（HubSensorReport 字段）。

## C8 · #87 缺陷③ 告警联动（正向用例，可选触发）

- [ ] **验证目标**：存在真实断链时（review 态 + 无活跃复测会话 + 超过 600s 未照看）sensor 上报中文告警。
- **观测命令**：
  ```bash
  curl -s http://127.0.0.1:8000/api/hub/autonomy | jq -r '.sensor.actionable_self_heal_alerts[]?, .sensor.health_alerts[]?' | grep '待复测断链' 
  # 若 sensor.unattended_reviewing_tasks 非空，期望命中「存在 N 个待复测断链任务（reviewing 超阈值且无活跃复测会话，需续派复测）：#id 标题」
  ```
- **期望结果**：`unattended_reviewing_tasks` 非空时，alerts 中出现对应中文文案（`#<id> <标题>` 明细）。
- **失败判据**：`unattended_reviewing_tasks` 非空但 alerts 无对应文案 → 聚合断链（hub_control/autonomy.rs L626 未接通）。
- **对应 commit+symbol+行号**：`1ee168a` → `hub_control/autonomy.rs` L626-634（actionable_self_heal_alerts + health_alerts 双通道）。
- **备注**：当前队列如无 review 态断链任务则数组为空——此条 N/A（PASS-BY-ABSENCE），字段在位（C7）才是硬判据。

## C9 · #93 同卡活跃委派去重闸（行为验证，需一次真实/受控 delegate）

- [ ] **验证目标**：同 task_id 已有活跃委派时 delegate 被拒并留痕 `delegation_dedupe_rejected`；
  completed 后允许重派；`force:true` 允许接管。
- **观测命令（触发需人工/中枢执行一次 delegate，探针只读观测结果）**：
  ```bash
  # 9a. 留痕事件
  sqlite3 -readonly /home/maxen/ai-workbench/.astmora/data/astmora.db \
    "SELECT id, json_extract(payload_json,'\$.task_id'),
            json_extract(payload_json,'\$.in_flight_target_agent_id'),
            json_extract(payload_json,'\$.attempted_target_agent_id'),
            json_extract(payload_json,'\$.force'), created_at
     FROM run_events WHERE kind='delegation_dedupe_rejected' ORDER BY id DESC LIMIT 10;"
  # 9b. 闭环账本完整性：同步委派也应落 fork_callback_delivered（sync_delegation:true）
  sqlite3 -readonly /home/maxen/ai-workbench/.astmora/data/astmora.db \
    "SELECT id, json_extract(payload_json,'\$.fork_session_ids'),
            json_extract(payload_json,'\$.sync_delegation'), created_at
     FROM run_events WHERE kind='fork_callback_delivered'
       AND json_extract(payload_json,'\$.sync_delegation') IS NOT NULL ORDER BY id DESC LIMIT 5;"
  # 9c. 去重判定输入面：换版后新产生的 hub_delegated 与闭环事件可对账
  sqlite3 -readonly /home/maxen/ai-workbench/.astmora/data/astmora.db \
    "SELECT kind, COUNT(*) FROM run_events
     WHERE kind IN ('hub_delegated','fork_callback_delivered','collab_reply','delegation_aborted_on_restart')
       AND created_at >= '<换版时刻RFC3339>' GROUP BY kind;"
  ```
- **期望结果**：
  - 9a：出现被拒事件，payload 含 `task_id`/`in_flight_target_agent_id`/`delegated_at`/`attempted_target_agent_id`/`force:false`；
    拒绝错误文案含 `active delegation already running for task_id`。
  - 9b：换版后同步委派（若发生）均带 `sync_delegation:true` 闭环行，避免去重闸误判同步委派为在途。
  - 9c：`hub_delegated` 与闭环事件数量可对账（在途=发起-闭环-已标记）。
- **失败判据**：
  - 同 task_id 孪生委派并行发生（两条 hub_delegated 同 task_id 且中间无闭环事件）→ 闸门失效；
  - 被拒事件缺失但确有 twin dispatch 企图 → 留痕通道断。
- **对应 commit+symbol+行号**：`86773dd`（+实现随 `0886eed` 入树）→
  `astmora-core/src/runtime/meta_tools/orchestrate.rs`：`find_active_delegation_conflict` L39-89、
  前置校验 L181-228、`delegation_dedupe_rejected` 留痕 L215-227、force 语义 L185-190；
  同步闭环补账 L385-401/L431-447；schema `runtime/tool_defs.rs`（task_id/force 描述）。
- **备注**：单测已覆盖三条路径（dedupe_gate_tests L759 起：reject twin / allow completed / allow after aborted_on_restart）。
  活体触发依赖一次真实中枢 delegate 行为；若本轮无孪生派发企图，9a 判 N/A，但 **9b/9c 的账本口径必须成立**
  （同步委派闭环=闸门误判防线）。C1+C7 是换版本身的硬判据，C9 是行为判据。

## C10 · 事后一致性巡检（汇总）

- [ ] **验证目标**：换版后服务健康、无重启连环（panic_count=0）、事件表无孤儿。
- **观测命令**：
  ```bash
  curl -s http://127.0.0.1:8000/health | jq -r '{ok, env, version, git_sha}'
  curl -s http://127.0.0.1:8000/api/runtime/status | jq -r '.status | {panic_count, draining, active_turns, started_at}'
  curl -s http://127.0.0.1:8000/api/runtime/overview | jq '.triad.last_24h'
  ```
- **期望结果**：health.ok=true；panic_count=0；triad.last_24h.aborted 不因本换版异常放大（重启吞掉的
  Triad run 归入 aborted 属预期，参考 runtime_overview.rs L455 聚合口径 `aborted_on_restart|aborted`）。
- **失败判据**：panic_count>0 或服务不健康 → 立即上报，暂停后续判定。
- **对应 commit+symbol+行号**：`astmora-app/server/src/http/runtime_overview.rs` L455（aborted 聚合）、L1149（activity_feed tone）。

---

## 判定汇总表（跑完脚本后手工勾选）

| 编号 | 缺陷 | 核心判据 | 结果 |
|------|------|----------|------|
| C0 | —（脚本自检） | 无重启/部署调用 | ☐ PASS / ☐ FAIL |
| C1 | 前置闸门 | git_sha≠df5fdc346178 且 build_unix≥86773dd | ☐ PASS / ☐ FAIL / ☐ N/A(未换版，全停) |
| C2 | #87① | delegation_aborted_on_restart 事件（条件性） | ☐ PASS / ☐ FAIL / ☐ N/A(无在途) |
| C3 | #87① | mind-ops 续派 briefing + 新 hub_delegated | ☐ PASS / ☐ FAIL / ☐ N/A |
| C4 | #87① | 同 task_id 标记幂等 | ☐ PASS / ☐ FAIL / ☐ N/A |
| C5 | #87② | delegation_callback_replayed 事件（条件性） | ☐ PASS / ☐ FAIL / ☐ N/A(尾部非回调) |
| C6 | #87② | 同 session 补跑幂等 | ☐ PASS / ☐ FAIL / ☐ N/A |
| C7 | #87③ | sensor.unattended_reviewing_tasks 字段在位（硬判据） | ☐ PASS / ☐ FAIL |
| C8 | #87③ | 断链→中文告警联动 | ☐ PASS / ☐ FAIL / ☐ N/A(无断链样本) |
| C9 | #93 | 去重闸行为 + 同步委派闭环账本 | ☐ PASS / ☐ FAIL / ☐ N/A(无孪生企图) |
| C10 | 巡检 | 服务健康 panic=0 | ☐ PASS / ☐ FAIL |

**关单建议**：C1 + C7 为换版生效硬判据（必 PASS）；C2/C3/C5/C9 为行为判据（换版时窗口条件不满足可 N/A，
但出现「该发生而未发生」即为 FAIL——须以换版前在途快照为判定基准，见脚本 Pre-flight 说明）。
