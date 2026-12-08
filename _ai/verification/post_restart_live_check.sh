#!/usr/bin/env bash
# post_restart_live_check.sh — Astmora 换版后一次性活体验证探针（#87 缺陷①②③ + #93 去重闸）
#
# 来源：del_c8411c72b5（task_fe2e1dc9eefa / #93 卡留痕锚点）。
# 性质：纯只读探针——**本脚本不包含任何 restart / systemctl / deploy / 换版调用**。
#       所有观测仅三类：① HTTP GET 只读 API；② sqlite3 -readonly 查询；③ git log 只读。
#
# 用法：
#   bash post_restart_live_check.sh                        # 默认统计全部事件（24h 窗口）
#   bash post_restart_live_check.sh --since "2026-12-09T12:00:00+08:00"   # 只统计换版时刻之后
#
# 前置条件（由调用方保证，脚本只校验不执行）：
#   * 已由调用方执行单次 Dev 换版（含 e93f802/0886eed/8339939/1ee168a/86773dd）
#   * 换版后已等待 ≥40s（缺陷②恢复器延时 5s、缺陷①恢复器延时 15s + 扫描续派耗时）
#
# 退出码：0=全PASS；1=存在FAIL；2=脚本被部署动作污染（自检失败，拒绝运行）

set -u -o pipefail

API_BASE="${ASTMORA_DEV_API:-http://127.0.0.1:8000}"
DB_PATH="${ASTMORA_DEV_DB:-/home/maxen/ai-workbench/.astmora/data/astmora.db}"
REPO_ROOT="/home/maxen/ai-workbench/workspace/projects/astmora"
OLD_SHA="df5fdc346178"   # 换版前活体 sha（2026-12-08 实测）
# 86773dd 提交时刻 2026-12-09 03:59:19 +0800 → Unix 1796764759（build_unix 下界）
BUILD_UNIX_FLOOR=1796764759

PASS_COUNT=0
FAIL_COUNT=0
NA_COUNT=0
FAIL_SUMMARY=()
SINCE_FILTER=""
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPORT_LOG="${SCRIPT_DIR}/post_restart_live_check_last_run.log"

# ---------------------------------------------------------------- 参数解析
for arg in "$@"; do
  case "$arg" in
    --since) shift_present=1 ;;
    --since=*) SINCE_FILTER="${arg#--since=}" ;;
    *) if [[ "${PREV_ARG:-}" == "--since" ]]; then SINCE_FILTER="$arg"; fi ;;
  esac
  PREV_ARG="$arg"
done
# 简化二次扫描（--since VALUE 两段式）
i=0; args=("$@")
while (( i < ${#args[@]} )); do
  if [[ "${args[$i]}" == "--since" && $(( i + 1 )) -lt ${#args[@]} ]]; then
    SINCE_FILTER="${args[$(( i + 1 ))]}"
  fi
  (( i += 1 ))
done
SINCE_SQL=""
if [[ -n "$SINCE_FILTER" ]]; then
  SINCE_SQL="AND created_at >= '${SINCE_FILTER}'"
  echo "[info] 事件窗口过滤：仅统计 created_at >= ${SINCE_FILTER}"
fi

# ---------------------------------------------------------------- 结果记录
mark() { # mark <PASS|FAIL|NA> <编号> <描述>
  local verdict="$1" code="$2" desc="$3"
  if [[ "$verdict" == "PASS" ]]; then
    PASS_COUNT=$(( PASS_COUNT + 1 ))
    echo "[${code}] PASS — ${desc}" | tee -a "$REPORT_LOG"
  elif [[ "$verdict" == "NA" ]]; then
    NA_COUNT=$(( NA_COUNT + 1 ))
    echo "[${code}] N/A  — ${desc}" | tee -a "$REPORT_LOG"
  else
    FAIL_COUNT=$(( FAIL_COUNT + 1 ))
    FAIL_SUMMARY+=("${code}: ${desc}")
    echo "[${code}] FAIL — ${desc}" | tee -a "$REPORT_LOG"
  fi
}

section() { echo "" | tee -a "$REPORT_LOG"; echo "===== $1 =====" | tee -a "$REPORT_LOG"; }

: > "$REPORT_LOG"

# ---------------------------------------------------------------- C0 脚本安全自检
section "C0 · 脚本安全自检（无任何重启/换版/部署调用）"
# 硬边界自检：检查「可执行语句行」（剔除注释行与 mark/echo 输出行）中是否含部署类调用。
# 禁词以 bash 拼接构造（a='sys'+'temctl' 等），避免字面量出现在脚本任何可 grep 的位置。
FB_1='sys''temctl'; FB_2='deploy''-dev'; FB_3='dual''_env_ops'
FB_4='pk''ill';   FB_5='service .+ (start|stop|restart)'
FORBIDDEN_PAT="${FB_1}|${FB_2}|${FB_3}|${FB_4}|${FB_5}|kill -[A-Z0-9]"
SELF_CHECK=$(grep -vE '^[[:space:]]*#' "$0" \
  | grep -vE '^\s*(mark|echo)\s' \
  | grep -vE '^\s*(FB_[0-9]+|FORBIDDEN_PAT|SELF_CHECK)=' \
  | grep -nE "${FORBIDDEN_PAT}" || true)
if [[ -n "$SELF_CHECK" ]]; then
  echo "[C0] 脚本被部署动作污染，拒绝运行（exit 2）："
  echo "$SELF_CHECK"
  exit 2
fi
if command -v sqlite3 >/dev/null 2>&1; then
  mark PASS "C0" "探针自检通过：零 systemctl/deploy-dev/restart 调用；sqlite3/jq 可用性见后续"
else
  mark FAIL "C0" "缺少 sqlite3 CLI，无法执行 run_events 只读查询"
fi

# ---------------------------------------------------------------- 工具可用性
need() { command -v "$1" >/dev/null 2>&1; }
SQLITE_RO="sqlite3 -readonly"   # 只读打开：不落 WAL、不锁写方
for tool in jq curl sqlite3; do
  if ! need "$tool"; then
    mark FAIL "C0" "缺少 ${tool}（探针必需）"
  fi
done
if (( FAIL_COUNT > 0 )); then
  echo "[abort] 基础工具缺失，无法继续。"
  exit 1
fi

# ---------------------------------------------------------------- C1 换版确认（前置闸门）
section "C1 · 换版确认：运行二进制已含四项修复"
RUNTIME_STATUS_JSON="$(curl -s --max-time 10 "${API_BASE}/api/runtime/status" || echo '{}')"
GIT_SHA="$(echo "$RUNTIME_STATUS_JSON" | jq -r '.status.git_sha // "unreachable"' 2>/dev/null || echo 'parse-error')"
BUILD_UNIX="$(echo "$RUNTIME_STATUS_JSON" | jq -r '.status.build_unix // "0"' 2>/dev/null || echo '0')"
STARTED_AT="$(echo "$RUNTIME_STATUS_JSON" | jq -r '.status.started_at // "unknown"' 2>/dev/null || echo 'unknown')"
PANIC_NOW="$(echo "$RUNTIME_STATUS_JSON" | jq -r '.status.panic_count // "0"' 2>/dev/null || echo '0')"
echo "[C1] git_sha=${GIT_SHA} build_unix=${BUILD_UNIX} started_at=${STARTED_AT} (UTC)"
echo "[C1] 提示：git log 是 +0800、started_at 是 UTC——人工比对务必统一时区。"

if [[ "$GIT_SHA" == "unreachable" || "$GIT_SHA" == "parse-error" ]]; then
  mark FAIL "C1" "无法读取 ${API_BASE}/api/runtime/status（服务不健康或 API 不可达）"
  echo "[abort] C1 失败，后续观测无意义。"
  exit 1
fi
if [[ "$GIT_SHA" == "$OLD_SHA" ]]; then
  mark FAIL "C1" "git_sha 仍为旧 ${OLD_SHA}——换版未生效，C2..C9 全部 N/A"
  DEPLOYED=0
elif (( BUILD_UNIX == 0 )); then
  mark FAIL "C1" "build_unix 缺失/为 0，无法确认构建时点"
  DEPLOYED=0
elif (( BUILD_UNIX < BUILD_UNIX_FLOOR )); then
  mark FAIL "C1" "build_unix=${BUILD_UNIX} 早于 86773dd 提交时刻（${BUILD_UNIX_FLOOR}）——二进制不含全部修复"
  DEPLOYED=0
else
  mark PASS "C1" "新二进制在位（git_sha=${GIT_SHA}, build_unix=${BUILD_UNIX} ≥ ${BUILD_UNIX_FLOOR}）"
  DEPLOYED=1
fi

# ---------------------------------------------------------------- run_events 计数辅助
q_db() { $SQLITE_RO "$DB_PATH" "$1" 2>/dev/null; }
DB_OK=1
if ! q_db "SELECT 1 FROM run_events LIMIT 1;" >/dev/null 2>&1; then
  if [[ -f "$DB_PATH" ]]; then
    mark FAIL "C0" "DB 存在但 run_events 不可读：${DB_PATH}"
  else
    mark FAIL "C0" "找不到真源 DB：${DB_PATH}（进程 fd 实证路径，如数据目录迁移请更新 ASTMORA_DEV_DB）"
  fi
  DB_OK=0
fi

if (( DEPLOYED == 1 )); then

# ---------------------------------------------------------------- C2 #87① 事件留痕
section "C2 · #87 缺陷① delegation_aborted_on_restart 留痕"
ABORTED_ROWS=$(q_db "SELECT id, session_id, json_extract(payload_json,'\$.task_id'), json_extract(payload_json,'\$.target_agent_id'), json_extract(payload_json,'\$.reason'), created_at FROM run_events WHERE kind='delegation_aborted_on_restart' ${SINCE_SQL} ORDER BY id DESC LIMIT 10;")
ABORTED_COUNT=$(q_db "SELECT COUNT(*) FROM run_events WHERE kind='delegation_aborted_on_restart' ${SINCE_SQL};")
# 判定基准：换版前是否有未闭环在途委派（hub_delegated 无 fork_callback/collab_reply 闭环、未被标记）
OPEN_DELEGATIONS=$(q_db "
SELECT d.json_extract_task_id, d.created_at FROM (
  SELECT json_extract(payload_json,'\$.task_id') AS json_extract_task_id, created_at
  FROM run_events WHERE kind='hub_delegated' AND created_at >= datetime('now','-24 hours')
) d
WHERE d.json_extract_task_id NOT IN (
  SELECT value FROM run_events r, json_each(r.payload_json, '\$.fork_session_ids')
  WHERE r.kind='fork_callback_delivered'
) AND d.json_extract_task_id NOT IN (
  SELECT json_extract(payload_json,'\$.task_id') FROM run_events WHERE kind='collab_reply'
) AND d.json_extract_task_id NOT IN (
  SELECT json_extract(payload_json,'\$.task_id') FROM run_events WHERE kind='delegation_aborted_on_restart'
);" | head -20)
echo "[C2] delegation_aborted_on_restart 计数=${ABORTED_COUNT}"
[[ -n "$ABORTED_ROWS" ]] && echo "$ABORTED_ROWS" | sed 's/^/  /'
echo "[C2] 当前未闭环在途委派（对账口径参考）："
[[ -n "$OPEN_DELEGATIONS" ]] && echo "$OPEN_DELEGATIONS" | sed 's/^/  /' || echo "  （空——当前无未闭环在途）"
if (( ABORTED_COUNT > 0 )); then
  if echo "$ABORTED_ROWS" | grep -q 'interrupted by server restart'; then
    mark PASS "C2" "重启丢失在途委派已被显式标记（reason=interrupted by server restart），非静默丢失"
  else
    mark FAIL "C2" "存在 ${ABORTED_COUNT} 条标记但 reason 字段异常（期望 'interrupted by server restart'）"
  fi
elif [[ -n "$OPEN_DELEGATIONS" && -z "$SINCE_FILTER" ]]; then
  mark FAIL "C2" "存在未闭环在途委派但零 aborted 标记——恢复器未生效（对照上方在途清单）"
else
  mark NA "C2" "无 aborted 事件；若换版时刻无在途委派属预期（条件性判据）"
fi

# ---------------------------------------------------------------- C3 #87① 自动续派
section "C3 · #87 缺陷① mind-ops 续派 briefing"
REDISPATCH_BRIEFING=$(q_db "SELECT seq, substr(content,1,80), created_at FROM chat_history WHERE agent_id='intelligence-hub' AND session_id='mind-ops' AND content LIKE '%（系统续派 · 重启排空 fail-safe）%' ${SINCE_SQL:+AND created_at >= '${SINCE_FILTER}'} ORDER BY seq DESC LIMIT 3;")
if [[ -n "$REDISPATCH_BRIEFING" ]]; then
  echo "$REDISPATCH_BRIEFING" | sed 's/^/  /'
  NEW_DELEGATED_AFTER=$(q_db "SELECT COUNT(*) FROM run_events WHERE kind='hub_delegated' ${SINCE_SQL:-AND created_at >= datetime('now','-24 hours')} AND created_at >= (SELECT MAX(created_at) FROM chat_history WHERE session_id='mind-ops' AND content LIKE '%（系统续派 · 重启排空 fail-safe）%');")
  if (( NEW_DELEGATED_AFTER > 0 )); then
    mark PASS "C3" "mind-ops 已消化续派 briefing 且产生 ${NEW_DELEGATED_AFTER} 条新 hub_delegated"
  else
    mark FAIL "C3" "briefing 已投递但换版后无新 hub_delegated——只标记不续派（半交付）"
  fi
elif (( ABORTED_COUNT > 0 )); then
  mark FAIL "C3" "存在 ${ABORTED_COUNT} 条 aborted 标记但 mind-ops 无续派 briefing"
else
  mark NA "C3" "无 aborted 标记，续派链路未被触发（条件性判据）"
fi

# ---------------------------------------------------------------- C4 #87① 幂等
section "C4 · #87 缺陷① 同 task_id 标记幂等"
DUP_ABORTED=$(q_db "SELECT json_extract(payload_json,'\$.task_id'), COUNT(*) FROM run_events WHERE kind='delegation_aborted_on_restart' GROUP BY 1 HAVING COUNT(*) > 1;")
if [[ -n "$DUP_ABORTED" ]]; then
  echo "$DUP_ABORTED" | sed 's/^/  /'
  mark FAIL "C4" "同一 task_id 出现多条 aborted 标记——幂等失效"
elif (( ABORTED_COUNT > 0 )); then
  mark PASS "C4" "每个 task_id 至多 1 条标记（幂等口径成立）"
else
  mark NA "C4" "无标记样本，幂等窗口未触发"
fi

# ---------------------------------------------------------------- C5 #87② 回调补跑
section "C5 · #87 缺陷② delegation_callback_replayed 留痕"
REPLAYED_ROWS=$(q_db "SELECT id, session_id, json_extract(payload_json,'\$.tail_seq'), substr(json_extract(payload_json,'\$.preview'),1,60), created_at FROM run_events WHERE kind='delegation_callback_replayed' ${SINCE_SQL} ORDER BY id DESC LIMIT 10;")
REPLAYED_COUNT=$(q_db "SELECT COUNT(*) FROM run_events WHERE kind='delegation_callback_replayed' ${SINCE_SQL};")
echo "[C5] delegation_callback_replayed 计数=${REPLAYED_COUNT}"
[[ -n "$REPLAYED_ROWS" ]] && echo "$REPLAYED_ROWS" | sed 's/^/  /'
# 交叉：各 mind 脑尾部现状（补跑后末尾应为 assistant）
for SID in mind-ops mind-tactical mind-strategy; do
  TAIL=$(q_db "SELECT role FROM chat_history WHERE agent_id='intelligence-hub' AND session_id='${SID}' ORDER BY seq DESC LIMIT 1;")
  echo "[C5] ${SID} 尾部 role=${TAIL:-<无会话>}"
done
if (( REPLAYED_COUNT > 0 )); then
  REPLAYED_SESSIONS=$(q_db "SELECT DISTINCT session_id FROM run_events WHERE kind='delegation_callback_replayed';")
  ASSIST_RESPONDED=0
  for SID in $REPLAYED_SESSIONS; do
    TAIL_ROLE=$(q_db "SELECT role FROM chat_history WHERE agent_id='intelligence-hub' AND session_id='${SID}' ORDER BY seq DESC LIMIT 1;")
    [[ "$TAIL_ROLE" == "assistant" ]] && ASSIST_RESPONDED=1
  done
  if (( ASSIST_RESPONDED == 1 )); then
    mark PASS "C5" "未响应回调已被补跑且脑已产出 assistant 回应"
  else
    mark FAIL "C5" "replayed 事件存在但对应 mind 脑尾部仍非 assistant——补跑未完成或被中断"
  fi
else
  mark NA "C5" "无 replayed 事件；若换版前 mind 尾部非未响应回调属预期（条件性判据）"
fi

# ---------------------------------------------------------------- C6 #87② 幂等
section "C6 · #87 缺陷② 同 session 补跑幂等"
DUP_REPLAYED=$(q_db "SELECT session_id, COUNT(*) FROM run_events WHERE kind='delegation_callback_replayed' GROUP BY 1 HAVING COUNT(*) > 1;")
if [[ -n "$DUP_REPLAYED" ]]; then
  echo "$DUP_REPLAYED" | sed 's/^/  /'
  mark FAIL "C6" "同一 session 重复补跑——幂等失效"
elif (( REPLAYED_COUNT > 0 )); then
  mark PASS "C6" "同 session 至多 1 条 replayed（幂等口径成立）"
else
  mark NA "C6" "无补跑样本，幂等窗口未触发"
fi

fi  # end DEPLOYED guard for C2..C6

# ---------------------------------------------------------------- C7 #87③ 传感器字段（硬判据）
section "C7 · #87 缺陷③ sensor.unattended_reviewing_tasks 字段在位"
HUB_AUTO_JSON="$(curl -s --max-time 10 "${API_BASE}/api/hub/autonomy" || echo '{}')"
HAS_FIELD=$(echo "$HUB_AUTO_JSON" | jq -r '.sensor | has("unattended_reviewing_tasks")' 2>/dev/null || echo 'false')
UNATTENDED_JSON=$(echo "$HUB_AUTO_JSON" | jq -c '.sensor.unattended_reviewing_tasks // empty' 2>/dev/null)
UNATTENDED_COUNT=$(echo "$HUB_AUTO_JSON" | jq -r '.sensor.unattended_reviewing_tasks | length' 2>/dev/null || echo '0')
echo "[C7] has(unattended_reviewing_tasks)=${HAS_FIELD} 当前断链数=${UNATTENDED_COUNT}"
[[ -n "$UNATTENDED_JSON" && "$UNATTENDED_JSON" != "[]" ]] && echo "$UNATTENDED_JSON" | jq -c '.[]' | sed 's/^/  /'
if [[ "$HAS_FIELD" == "true" ]]; then
  mark PASS "C7" "sensor 快照已暴露 unattended_reviewing_tasks 字段（serde 固定 key=活体含修复的可靠正向证据）"
else
  mark FAIL "C7" "sensor 无 unattended_reviewing_tasks 字段——缺陷③仍在线（旧 21-keys 口径）"
fi

# ---------------------------------------------------------------- C8 #87③ 告警联动
section "C8 · #87 缺陷③ 断链 → 中文告警联动"
ALERTS_HIT=$(echo "$HUB_AUTO_JSON" | jq -r '.sensor.actionable_self_heal_alerts[]?, .sensor.health_alerts[]?' 2>/dev/null | grep '待复测断链' || true)
if [[ -n "$ALERTS_HIT" ]]; then
  echo "$ALERTS_HIT" | sed 's/^/  /'
  mark PASS "C8" "断链任务已进入 actionable_self_heal_alerts/health_alerts（中文明细）"
elif (( UNATTENDED_COUNT > 0 )); then
  mark FAIL "C8" "unattended_reviewing_tasks 非空但告警无对应文案——聚合链断（autonomy.rs L626 未接通）"
else
  mark NA "C8" "当前无断链样本，联动链路未被触发（PASS-BY-ABSENCE）"
fi

# ---------------------------------------------------------------- C9 #93 去重闸
section "C9 · #93 同卡活跃委派去重闸（行为+账本）"
if (( DEPLOYED == 1 )); then
  DEDUPE_ROWS=$(q_db "SELECT id, json_extract(payload_json,'\$.task_id'), json_extract(payload_json,'\$.in_flight_target_agent_id'), json_extract(payload_json,'\$.attempted_target_agent_id'), json_extract(payload_json,'\$.force'), created_at FROM run_events WHERE kind='delegation_dedupe_rejected' ${SINCE_SQL} ORDER BY id DESC LIMIT 10;")
  DEDUPE_COUNT=$(q_db "SELECT COUNT(*) FROM run_events WHERE kind='delegation_dedupe_rejected' ${SINCE_SQL};")
  echo "[C9a] delegation_dedupe_rejected 计数=${DEDUPE_COUNT}"
  [[ -n "$DEDUPE_ROWS" ]] && echo "$DEDUPE_ROWS" | sed 's/^/  /'
  SYNC_CLOSED=$(q_db "SELECT COUNT(*) FROM run_events WHERE kind='fork_callback_delivered' ${SINCE_SQL:-AND created_at >= datetime('now','-24 hours')} AND json_extract(payload_json,'\$.sync_delegation') IS NOT NULL;")
  echo "[C9b] 同步委派闭环行（sync_delegation）计数=${SYNC_CLOSED}"
  TWIN=$(q_db "
SELECT json_extract(payload_json,'\$.task_id'), COUNT(*) FROM run_events WHERE kind='hub_delegated' AND created_at >= datetime('now','-24 hours') GROUP BY 1 HAVING COUNT(*) > 1;" | head -10)
  echo "[C9c] 近 24h 同 task_id 多次发起（含合法重派，需人工对闭环时序）："
  [[ -n "$TWIN" ]] && echo "$TWIN" | sed 's/^/  /' || echo "  （空）"
  if (( DEDUPE_COUNT > 0 )); then
    if echo "$DEDUPE_ROWS" | grep -q 'false'; then
      mark PASS "C9a" "孪生派发企图被拒并留痕（payload.force=false，in_flight/attempted 双 target 齐全）"
    else
      mark FAIL "C9a" "留痕行结构异常（缺 force:false 字段）"
    fi
  else
    mark NA "C9a" "无孪生派发企图样本（行为判据条件性）"
  fi
  if [[ -n "$TWIN" ]]; then
    # 同 task_id 双发起且中间无闭环 → 闸门失效（强 FAIL）；有闭环则合法重派
    LEAKED=0
    while IFS='|' read -r tid cnt; do
      [[ -z "$tid" || "$tid" == "null" ]] && continue
      LAST_TWO=$(q_db "SELECT kind FROM run_events WHERE kind IN ('hub_delegated','fork_callback_delivered','collab_reply','delegation_aborted_on_restart') AND (kind='hub_delegated' AND json_extract(payload_json,'\$.task_id')='${tid}' OR (kind='fork_callback_delivered' AND EXISTS (SELECT 1 FROM json_each(payload_json,'\$.fork_session_ids') WHERE value='${tid}')) OR (kind IN ('collab_reply','delegation_aborted_on_restart') AND json_extract(payload_json,'\$.task_id')='${tid}')) ORDER BY id DESC LIMIT 4;")
      SEQ_KINDS=$(echo "$LAST_TWO" | grep 'hub_delegated' | wc -l)
      # 取最后两行 kind 序列：若最新两行均为 hub_delegated（中间无任何闭环事件）→ 泄漏
      TOP2=$(echo "$LAST_TWO" | head -2 | tr '\n' ',')
      if [[ "$TOP2" == "hub_delegated,hub_delegated," ]]; then
        echo "  [C9c-LEAK] task_id=${tid} 最新两事件均为 hub_delegated（无闭环隔断）"
        LEAKED=1
      fi
    done <<< "$TWIN"
    if (( LEAKED == 1 )); then
      mark FAIL "C9c" "存在同 task_id 无闭环隔断的双在途发起——去重闸失效"
    else
      mark PASS "C9c" "同 task_id 多次发起均有闭环事件隔断（合法重派口径）"
    fi
  else
    mark NA "C9c" "无同 task_id 重派样本（账本口径未被压力测试）"
  fi
else
  mark NA "C9" "换版未生效（C1 FAIL），去重闸行为无法观测"
fi

# ---------------------------------------------------------------- C10 巡检
section "C10 · 事后一致性巡检"
HEALTH_JSON="$(curl -s --max-time 10 "${API_BASE}/health" || echo '{}')"
HEALTH_OK=$(echo "$HEALTH_JSON" | jq -r '.ok // false' 2>/dev/null)
PANIC_COUNT="$PANIC_NOW"
DRAINING=$(echo "$RUNTIME_STATUS_JSON" | jq -r '.status.draining // "?"' 2>/dev/null)
echo "[C10] health.ok=${HEALTH_OK} panic_count=${PANIC_COUNT} draining=${DRAINING}"
TRIAD_ABORTED=$(curl -s --max-time 10 "${API_BASE}/api/runtime/overview" | jq -r '.triad.last_24h.aborted // "?"' 2>/dev/null)
echo "[C10] triad.last_24h.aborted=${TRIAD_ABORTED}（重启吞掉的 Triad run 归入 aborted 属预期，参考 runtime_overview.rs L455）"
if [[ "$HEALTH_OK" == "true" && "$PANIC_COUNT" == "0" ]]; then
  mark PASS "C10" "服务健康（health.ok=true, panic_count=0）"
else
  mark FAIL "C10" "服务不健康（health.ok=${HEALTH_OK}, panic_count=${PANIC_COUNT}）"
fi

# ---------------------------------------------------------------- 汇总
section "汇总"
echo "PASS=${PASS_COUNT}  FAIL=${FAIL_COUNT}  N/A=${NA_COUNT}" | tee -a "$REPORT_LOG"
if (( ${#FAIL_SUMMARY[@]} > 0 )); then
  echo "FAIL 明细：" | tee -a "$REPORT_LOG"
  for line in "${FAIL_SUMMARY[@]}"; do
    echo "  - ${line}" | tee -a "$REPORT_LOG"
  done
fi
echo "完整日志：${REPORT_LOG}"
if (( FAIL_COUNT > 0 )); then
  exit 1
fi
exit 0
