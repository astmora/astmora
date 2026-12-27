//! Astmora Live Phase 2 Streaming Line-by-Line Vision Planner (`live_planner`).
//!
//! Observes the screen (reusing `LiveFrameRing` change-gated frames or `control.observe` +
//! Private Mode masking + per-app notes), streams DSL from any `LlmClient`, and executes each
//! complete DSL line immediately as `\n` arrives while the model continues generating.

use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};

use base64::Engine as _;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::{
    devices::{
        live_control::{
            execute_live_dsl_line, LiveMetricsStore, SixClocksRecord, StreamingLineBuffer,
        },
        live_motor::LocalMotorClient,
        live_vision::{AppNotesStore, LiveFrameRing, LocalVisualGrounder},
        super_control::{
            cached_legend_for_device, compute_diff_percent, compute_frame_thumb,
            run_control_observe,
        },
        takeover::{ControlMode, DeviceTakeoverArbiter},
    },
    llm::{CompletionRequest, ImageAttachment, LlmClient, LlmMessage, LlmStreamEvent},
};

const FRESH_FRAME_MAX_AGE: Duration = Duration::from_secs(3);
const MAX_PLANNER_ROUNDS: usize = 12;
const STAGNANT_DIFF_THRESHOLD: f32 = 0.5;

fn live_planner_reasoning_effort() -> String {
    std::env::var("ASTMORA_LIVE_REASONING_EFFORT")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "none".to_owned())
}

fn format_window_context(obs: &Value) -> (Option<String>, String) {
    let mut active_app: Option<String> = None;
    let mut lines: Vec<String> = Vec::new();

    if let Some(fw) = obs.get("focused_window").and_then(Value::as_object) {
        let app_id = fw
            .get("app_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let title = fw
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let floating = fw
            .get("is_floating")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !app_id.is_empty() || !title.is_empty() {
            active_app = Some(format!("{app_id} {title}").trim().to_owned());
            let float_tag = if floating { " [浮动弹窗]" } else { "" };
            lines.push(format!(
                "当前聚焦前景窗口：[{app_id}] 「{title}」{float_tag}"
            ));
        }
    } else if let Some(win) = obs.get("window").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        let app_id = obs.get("app_id").and_then(Value::as_str).unwrap_or("").trim();
        active_app = Some(format!("{app_id} {win}").trim().to_owned());
        lines.push(format!("当前聚焦前景窗口：「{win}」"));
    }

    if let Some(wins) = obs.get("windows").and_then(Value::as_array) {
        let others: Vec<String> = wins
            .iter()
            .filter(|w| !w.get("is_focused").and_then(Value::as_bool).unwrap_or(false))
            .take(5)
            .filter_map(|w| {
                let aid = w.get("app_id").and_then(Value::as_str).unwrap_or("").trim();
                let ttl = w.get("title").and_then(Value::as_str).unwrap_or("").trim();
                if aid.is_empty() && ttl.is_empty() {
                    None
                } else {
                    let short: String = ttl.chars().take(42).collect();
                    Some(format!("[{aid}] {short}"))
                }
            })
            .collect();
        if !others.is_empty() {
            lines.push(format!("桌面其他可见窗口：{}", others.join(" | ")));
        }
    }

    let block = if lines.is_empty() {
        "当前桌面无任何已打开窗口（空白桌面）！如果目标软件尚未启动，第 1 行必须先执行 `open \"应用名\"` 并 `wait 1800`，严禁在空白桌面上直接 `click` 或 `motor`！\n".to_owned()
    } else {
        format!("{}\n", lines.join("\n"))
    };
    (active_app, block)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LivePlannerEvent {
    Status {
        phase: String,
        message: String,
    },
    LinePlanned {
        index: usize,
        line: String,
    },
    LineExecuted {
        index: usize,
        line: String,
        ok: bool,
        detail: Value,
        elapsed_ms: u64,
    },
    Done {
        total_lines: usize,
        executed_lines: usize,
        clocks: Value,
    },
}

fn emit_planner_event(tx: Option<&mpsc::UnboundedSender<LivePlannerEvent>>, ev: LivePlannerEvent) {
    if let Some(sender) = tx {
        let _ = sender.send(ev);
    }
}

/// Built-in high-reliability SOP hints for complex everyday apps (WeChat / Office / Browser)
/// that frequently lack complete accessibility trees on Linux/Windows desktops.
pub(crate) fn builtin_app_playbook(
    instruction: &str,
    active_app: Option<&str>,
    is_phone: bool,
) -> Option<&'static str> {
    if is_phone {
        return None;
    }
    let combined = format!(
        "{} {}",
        instruction.to_ascii_lowercase(),
        active_app.unwrap_or("").to_ascii_lowercase()
    );
    if ["微信", "wechat", "企业微信", "企微", "wecom", "钉钉", "dingtalk", "飞书", "feishu"]
        .iter()
        .any(|k| combined.contains(k))
    {
        return Some(
            "【高频软件稳健策略 · 聊天软件（微信/企微/钉钉/飞书）】：\n\
             - 【启动/登录确认页必点规则（极重要）】：Linux/Windows 微信刚打开时，经常停留在「进入微信」一键登录确认页（画面中央只有头像、账号名与绿色「进入微信」按钮，左侧没有联系人/消息列表），但窗口标题同样叫「微信」！\n\
               严禁把「进入微信」确认页或扫码登录页误判为「主界面」直接输出 `done`！只要截图中可见「进入微信」/「登录」按钮，且用户要求进入微信、点击进入微信或操作微信，第一步必须执行 `point_click \"green 进入微信 login button in the center of the WeChat window\"`（若点击无效再改 `motor`）→ `wait 2200`，等下一帧截图真实出现左侧聊天列表后再继续或 `done`。\n\
             - 绝对禁止在同一轮里把「搜索联系人」和「输入聊天消息 + done」连着盲发！Linux 微信在搜索框直接按 Enter 往往不会切进聊天窗口，会导致消息误输进搜索框。\n\
             - 必须分步确认：\n\
               ① 搜索轮：先 `key ctrl+f` → `wait 300` → `key ctrl+a` → `type \"联系人名\"` → `wait 700` 后立刻结束本轮等待下一帧截图；\n\
               ② 点进会话轮：看到真实下拉列表后，用 `point_click \"contact row for 联系人名 under Contacts in the WeChat search dropdown\"`（优先单步视觉定位，~0.5秒精准直达）→ `wait 600` 后结束本轮等待下一帧截图；\n\
               ③ 确认输入轮：必须先从最新截图确认右侧顶部已显示目标联系人名、底部有聊天输入框，再 `point_click \"white chat message input box at bottom of WeChat\"` 并 `type \"消息内容\"`（严禁误按 Enter 发送，除非用户明确要发送），确认无误才 `done`。",
        );
    }
    if [
        "excel",
        "word",
        "ppt",
        "powerpoint",
        "wps",
        "libreoffice",
        "calc",
        "writer",
        "表格",
        "文档",
        "幻灯片",
        "office",
    ]
    .iter()
    .any(|k| combined.contains(k))
    {
        return Some(
            "【高频软件稳健策略 · Office / WPS / LibreOffice】：\n\
             - 表格跳转单元格：LibreOffice Calc 优先用 `key ctrl+shift+t` 聚焦左上角名称框（Excel/WPS 用 `key ctrl+g`）→ `type \"A1\"` → `key enter`；若目标格（如 A1）已选中可直接 `type \"内容\"` + `key tab`（右移）/ `key enter`（下移），编辑当前格用 `key f2`。\n\
             - 多格录入时每轮可按行连续输出完整 DSL（如输入 A1 → `key tab` → 输入 B1 → `key enter`），避免一次输出过长；保存/新建/撤销/加粗/全选优先用快捷键（`key ctrl+s`、`key ctrl+n`、`key ctrl+z`、`key ctrl+b`、`key ctrl+a`）。\n\
             - 顶部功能区小图标、滑块或图形拖拽优先用 `motor \"...\"` 避免纯像素坐标偏差。",
        );
    }
    if ["浏览器", "chrome", "chromium", "firefox", "edge", "网页", "标签页", "地址栏"]
        .iter()
        .any(|k| combined.contains(k))
    {
        return Some(
            "【高频软件稳健策略 · 浏览器】：\n\
             - 切地址栏优先 `key ctrl+l` → `type \"网址或关键词\"` → `key enter`；新标签 `key ctrl+t`；页内搜索 `key ctrl+f`；后退 `key alt+left`。\n\
             - 遇到 Canvas 画布、视频进度条、滑块或自绘控件时，直接用 `motor \"清晰视觉目标\"` 交给本地视觉小脑连续拖拽/点按。",
        );
    }
    None
}

fn build_planner_system_prompt(
    mode: ControlMode,
    is_phone: bool,
    grounder_available: bool,
    motor_available: bool,
    playbook: Option<&str>,
    app_notes: Option<&str>,
) -> String {
    let point_click_clause = if grounder_available {
        " | point_click \"画面上静态按钮/图标/输入框的简短精准描述（支持中英文，~0.5s 粗精两阶段定位）\""
    } else {
        " | point_click \"控件标签\""
    };
    let motor_clause = if motor_available && !is_phone {
        " | motor \"ONLY for continuous drag/slider/timeline/canvas servo (e.g. 'Drag the Exposure slider to 85%')\""
    } else {
        ""
    };
    let mode_rules = match mode {
        ControlMode::Guide => {
            "当前为【引导模式 Guide】：绝对禁止点击/输入/按键，只输出屏幕标注与口头提示：\n\
             point X Y \"标签\" | circle X Y R \"标签\" | arrow X1 Y1 X2 Y2 \"标签\" | highlight X Y W H \"标签\" | clear | say \"短提示\" | done \"总结\""
                .to_owned()
        }
        ControlMode::Background => format!(
            "当前为【隔离屏模式 Background】（操作运行在独立隔离屏中，不抢占物理主屏键鼠）：\n\
             若目标软件尚未打开，第 1 行必须先 `open \"应用名或网址\"` + `wait 1800`；随后严格按三层优先级选择原语：\n\
             ① L1 确定性语义控件 `#N` / 快捷键（最快最稳） > ② L2 单步视觉定位 `point_click`（静态按钮/图标/输入框 ~0.5s 精准直达） > ③ L3 `motor` 仅用于连续拖拽/滑块 > 裸坐标：\n\
             open \"应用名或网址\" | press #N | type #N \"文本\" | focus #N{point_click_clause}{motor_clause} | click X Y [left|right] | double X Y | drag X1 Y1 X2 Y2 | scroll X Y DX DY | type \"文本\" | key KEY | wait MS | say \"短提示\" | done \"总结\""
        ),
        ControlMode::DryRun => {
            "当前为【演练模式 DryRun】：输出你想执行的操作行（系统会自动转为黄色虚线预览而不真正点击）：\n\
             press #N | type #N \"文本\" | click X Y | double X Y | drag X1 Y1 X2 Y2 | scroll X Y DX DY | key KEY | open \"网址\" | done \"总结\""
                .to_owned()
        }
        ControlMode::Drive => format!(
            "当前为【主屏幕模式 Drive】：严格按三层优先级选择原语：\n\
             ① L1 确定性语义控件 `#N` / 快捷键 > ② L2 单步视觉定位 `point_click`（静态按钮/图标/输入框 ~0.5s 精准直达） > ③ L3 `motor` 仅用于连续拖拽/滑块 > 裸坐标：\n\
             press #N | type #N \"文本\" | focus #N{point_click_clause}{motor_clause} | click X Y [left|right] | double X Y | drag X1 Y1 X2 Y2 | scroll X Y DX DY | type \"文本\" | key KEY | open \"网址\" | wait MS | point X Y \"标签\" | highlight X Y W H \"标签\" | say \"短提示\" | done \"总结\""
        ),
    };

    let target_kind = if is_phone { "Android 手机" } else { "桌面电脑" };
    let mut prompt = format!(
        "你是 Astmora Live 实时屏幕规划器（目标设备：{target_kind}）。\n\
         输出规则（严格遵守）：\n\
         1. 只输出 Astmora Live DSL 指令，**一行一条**，**禁止** Markdown 代码块（```）、反引号、编号、解释或额外废话。\n\
         2. 每行写完立即被实时执行，因此把最关键的首个动作写在第一行。\n\
         3. {mode_rules}\n\
         4. 任务完成时最后一行输出 `done \"简短结果\"`。\n\
         5. 若用户输入只是闲聊、试音或无明确操作意图（如「没事」「有有有」「还不错」），禁止点击或打开任何程序，只输出 `done \"无需操作\"`。\n\
         6. 使用 open 时必须同行附带非空 URL 或应用名（如 `open \"https://www.baidu.com/s?wd=qq\"`），禁止单独输出 `open`。\n\
         7. 每次只规划「当前可见画面」能立刻执行的动作；若某一步（如 `open` 或点击跳转/弹窗）会打开新界面且尚未看到新画面，先停止输出并等待下一轮最新截图，确认新画面后再继续，只有整个目标彻底完成才输出 `done \"简短结果\"`。\n\
         8. 当画面附带标尺网格与真实屏幕分辨率时，裸坐标 `click X Y` 必须使用**真实屏幕像素坐标**；若上一轮提示屏幕无变化（点偏/未聚焦），严禁重复盲点同一坐标，立刻改用快捷键或 `motor \"English visual target + screen region\"` 纠偏。\n\
         9. 先核对「当前聚焦前景窗口」：若前景窗口不是目标软件或被浮动弹窗遮挡，禁止直接盲发快捷键，请先点击目标窗口内部聚焦或先处理遮挡弹窗。\n\
         10. 调用 `motor \"...\"` 派发给本地视觉小脑时，参数必须用**简短清晰的英文描述 + 画面可见文字与方位**（如 `motor \"Click the white message input box at the bottom of the chat window\"`），以获得最高命中率。\n\
         11. 【严禁凭窗口名假报完成】当用户要求「进入 / 点击 / 登录 / 确认」某个应用或按钮时，绝不能因为窗口标题已在前台就 0 操作直接 `done`；必须仔细看清截图内容——若页面还停在确认页、启动页或登录按钮上，必须先真实点击并等下一帧确认画面已切换！"
    );

    if let Some(pb) = playbook {
        prompt.push_str("\n\n");
        prompt.push_str(pb);
    }
    if let Some(notes) = app_notes {
        prompt.push_str("\n\n");
        prompt.push_str(notes);
    }
    prompt
}

fn looks_like_explicit_click_or_enter_request(instruction: &str) -> bool {
    let trimmed = instruction.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    [
        "进入", "点进", "点击", "按下", "登录", "登陆", "确认", "按钮", "click", "enter", "login",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn is_skippable_stream_line(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with("```")
}

fn is_done_line(line: &str) -> bool {
    let t = line.trim().to_ascii_lowercase();
    t == "done" || t.starts_with("done ") || t.starts_with("done\t")
}

fn is_open_line(line: &str) -> bool {
    let t = line.trim().to_ascii_lowercase();
    t == "open" || t.starts_with("open ") || t.starts_with("open\t")
}

fn is_recoverable_dsl_syntax_error(err: &str) -> bool {
    if err.contains("human_takeover")
        || err.contains("确认")
        || err.contains("拒绝")
        || err.contains("禁止")
        || err.contains("取消")
        || err.contains("模式")
    {
        return false;
    }
    [
        "缺少按键名",
        "缺少文本",
        "缺少坐标",
        "缺少目标",
        "未知指令",
        "未知 Live DSL",
        "不支持的指令",
        "无法解析",
        "未闭合",
        "参数格式",
        "无效坐标",
        "需要整数",
        "缺少参数",
    ]
    .iter()
    .any(|kw| err.contains(kw))
}

struct RoundExecState<'a> {
    total_lines: &'a mut usize,
    executed_lines: &'a mut usize,
    executed_this_round: &'a mut usize,
    saw_done: &'a mut bool,
    saw_open: &'a mut bool,
    first_line_infer_ms: &'a mut Option<u64>,
    infer_start: Instant,
    completed_history: &'a mut Vec<String>,
    step_results: &'a mut Vec<Value>,
    syntax_errors_this_round: &'a mut Vec<String>,
    abort_err: &'a mut Option<String>,
}

#[allow(clippy::too_many_arguments)]
async fn execute_and_record_planned_line<F, Fut>(
    state: &mut RoundExecState<'_>,
    device_id: &str,
    is_phone: bool,
    display_id: i32,
    line: String,
    allow_confirm: bool,
    progress_tx: Option<&mpsc::UnboundedSender<LivePlannerEvent>>,
    invoke_raw: &mut F,
) -> bool
where
    F: Fn(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    if is_skippable_stream_line(&line) {
        return true;
    }
    if state.first_line_infer_ms.is_none() {
        *state.first_line_infer_ms = Some(state.infer_start.elapsed().as_millis() as u64);
    }
    let idx = *state.total_lines;
    *state.total_lines += 1;
    emit_planner_event(
        progress_tx,
        LivePlannerEvent::LinePlanned {
            index: idx,
            line: line.clone(),
        },
    );

    let exec_t0 = Instant::now();
    let res = execute_live_dsl_line(
        device_id,
        is_phone,
        display_id,
        &line,
        allow_confirm,
        invoke_raw,
    )
    .await;
    let elapsed_ms = exec_t0.elapsed().as_millis() as u64;
    match res {
        Ok(detail) => {
            *state.executed_lines += 1;
            *state.executed_this_round += 1;
            if is_done_line(&line) {
                *state.saw_done = true;
            }
            if is_open_line(&line) {
                *state.saw_open = true;
            }
            state.completed_history.push(line.clone());
            emit_planner_event(
                progress_tx,
                LivePlannerEvent::LineExecuted {
                    index: idx,
                    line: line.clone(),
                    ok: true,
                    detail: detail.clone(),
                    elapsed_ms,
                },
            );
            state.step_results.push(json!({
                "index": idx,
                "line": line,
                "ok": true,
                "detail": detail,
                "elapsed_ms": elapsed_ms,
            }));
            // Fast non-thinking models stream 15+ DSL lines in milliseconds; give desktop apps
            // (LibreOffice/WeChat/Chrome) a 45ms settle beat after type/key so Wayland clipboard
            // paste & focus transitions never race with the next keystroke.
            let line_lower = line.trim_start().to_ascii_lowercase();
            if !is_phone && (line_lower.starts_with("type ") || line_lower.starts_with("key ")) {
                tokio::time::sleep(Duration::from_millis(45)).await;
            }
            true
        }
        Err(err) => {
            emit_planner_event(
                progress_tx,
                LivePlannerEvent::LineExecuted {
                    index: idx,
                    line: line.clone(),
                    ok: false,
                    detail: json!({ "error": err }),
                    elapsed_ms,
                },
            );
            state.step_results.push(json!({
                "index": idx,
                "line": line,
                "ok": false,
                "detail": json!({ "error": err }),
                "elapsed_ms": elapsed_ms,
            }));
            if is_recoverable_dsl_syntax_error(&err) {
                state
                    .syntax_errors_this_round
                    .push(format!("`{line}` -> {err}"));
                return true;
            }
            *state.abort_err = Some(err);
            false
        }
    }
}

/// Runs a streaming vision-action plan: captures/reuses fresh frame, streams DSL tokens from `llm`,
/// and dispatches every complete line immediately on newline while generation continues.
#[allow(clippy::too_many_arguments)]
pub async fn run_streaming_live_plan<F, Fut>(
    llm: Arc<dyn LlmClient>,
    model_override: Option<String>,
    device_id: &str,
    is_phone: bool,
    display_id: i32,
    instruction: &str,
    allow_confirm: bool,
    cancel_rx: watch::Receiver<bool>,
    progress_tx: Option<mpsc::UnboundedSender<LivePlannerEvent>>,
    mut invoke_raw: F,
) -> Result<Value, String>
where
    F: Fn(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let total_start = Instant::now();
    let arbiter = DeviceTakeoverArbiter::global();
    let snap = arbiter.snapshot(device_id);
    let mode = snap.control_mode;

    if snap.human_takeover && mode != ControlMode::Guide {
        return Err("human_takeover_active: 当前由人工接管中，请先点击「交还 AI」再发起规划。".to_owned());
    }

    let mut completed_history: Vec<String> = Vec::new();
    let mut total_lines = 0usize;
    let mut executed_lines = 0usize;
    let mut step_results = Vec::new();
    let mut total_observe_ms = 0u64;
    let mut first_line_infer_ms: Option<u64> = None;
    let mut first_infer_start: Option<Instant> = None;
    let mut abort_err: Option<String> = None;
    let mut saw_done = false;
    let mut rounds_run = 0usize;
    let mut prev_thumb: Option<[u8; 1024]> = None;
    let mut last_round_executed = 0usize;
    let mut stagnant_rounds = 0usize;
    let mut syntax_retry_rounds = 0usize;
    let mut zero_action_verified = false;
    let mut last_syntax_note = String::new();
    let grounder_client = LocalVisualGrounder::from_env();
    let (grounder_available, motor_available) = if !is_phone {
        tokio::join!(grounder_client.is_available(), async {
            LocalMotorClient::from_env().health().await.healthy
        })
    } else {
        (grounder_client.is_available().await, false)
    };

    for round in 0..MAX_PLANNER_ROUNDS {
        if *cancel_rx.borrow() {
            abort_err = Some("规划已被用户取消".to_owned());
            break;
        }
        rounds_run = round + 1;

        emit_planner_event(
            progress_tx.as_ref(),
            LivePlannerEvent::Status {
                phase: "observe".to_owned(),
                message: if round == 0 {
                    "正在读取屏幕画面与无障碍控件…".to_owned()
                } else {
                    format!("第 {}/{} 轮：正在采集最新屏幕画面…", round + 1, MAX_PLANNER_ROUNDS)
                },
            },
        );

        let obs_start = Instant::now();
        let private_cfg = LiveFrameRing::global().get_private_mode(device_id);
        let cached_legend = cached_legend_for_device(device_id, display_id);
        // Only reuse raw LiveFrameRing cache on round 0 when SoM legend is already populated;
        // otherwise run `control.observe` so the VLM receives either SoM marks OR the calibrated
        // pixel ruler grid + real screen dimensions (preventing blind-coordinate scale misses).
        let cached_frame = if round == 0 && !cached_legend.trim().is_empty() {
            LiveFrameRing::global().latest_fresh_frame(device_id, display_id, FRESH_FRAME_MAX_AGE)
        } else {
            None
        };
        let (frame_b64, legend, active_app, window_ctx, screen_dims, cur_thumb) = if let Some(fresh) = cached_frame {
            (
                fresh.jpeg_b64,
                cached_legend,
                fresh.private_app.or(private_cfg.app_name.clone()),
                String::new(),
                (fresh.width, fresh.height),
                Some(fresh.thumb),
            )
        } else {
            let invoke_ref = &invoke_raw;
            let obs = run_control_observe(
                device_id,
                is_phone,
                &json!({
                    "display_id": display_id,
                    "som": true,
                    "max_edge": 1024,
                    "quality": 74,
                }),
                move |a, p| invoke_ref(a, p),
            )
            .await?;
            let raw_b64 = obs
                .get("image_b64")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let sw = obs
                .get("screen_width")
                .or_else(|| obs.get("width"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let sh = obs
                .get("screen_height")
                .or_else(|| obs.get("height"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let legend = obs
                .get("legend")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let (obs_app, win_ctx) = format_window_context(&obs);
            let app_name = obs_app.or_else(|| private_cfg.app_name.clone());

            let (effective_b64, thumb) = if !raw_b64.is_empty() {
                if let Ok(raw_bytes) = base64::engine::general_purpose::STANDARD.decode(raw_b64) {
                    if private_cfg.enabled && private_cfg.mask_rect.is_some() {
                        match LiveFrameRing::global().ingest_frame_bytes(
                            device_id,
                            display_id,
                            &raw_bytes,
                            0.0,
                            private_cfg.mask_rect,
                            app_name.clone(),
                            1024,
                            74,
                        ) {
                            Ok(Some(f)) => (f.jpeg_b64, Some(f.thumb)),
                            _ => (raw_b64.to_owned(), None),
                        }
                    } else if let Ok(decoded_img) = image::load_from_memory(&raw_bytes) {
                        // Zero-reencode fast path: store already-encoded JPEG directly into frame ring.
                        let computed_thumb = compute_frame_thumb(&decoded_img);
                        let f = LiveFrameRing::global().ingest_ready_jpeg(
                            device_id,
                            display_id,
                            raw_bytes,
                            raw_b64.to_owned(),
                            decoded_img.width(),
                            decoded_img.height(),
                            computed_thumb,
                            app_name.clone(),
                        );
                        (f.jpeg_b64, Some(f.thumb))
                    } else {
                        (raw_b64.to_owned(), None)
                    }
                } else {
                    (raw_b64.to_owned(), None)
                }
            } else {
                (String::new(), None)
            };
            (effective_b64, legend, app_name, win_ctx, (sw, sh), thumb)
        };
        total_observe_ms += obs_start.elapsed().as_millis() as u64;

        let mut round_diff_note = String::new();
        if round > 0 && last_round_executed > 0 {
            if let (Some(prev), Some(curr)) = (prev_thumb.as_ref(), cur_thumb.as_ref()) {
                let diff = compute_diff_percent(prev, curr);
                if diff < STAGNANT_DIFF_THRESHOLD {
                    stagnant_rounds += 1;
                    round_diff_note = if grounder_available {
                        format!(
                            "\n⚠️ 反馈校验：上一轮动作后屏幕几乎无变化（diff={diff:.2}%，连续停滞 {stagnant_rounds} 轮）。说明坐标可能点偏、窗口未聚焦或需双击激活——**严禁重复盲点同一坐标**，请立刻改用快捷键（如 Ctrl+F / Ctrl+L / Enter / Tab）、`point_click \"清晰视觉目标\"`（本地粗精两阶段视觉定位），或需要拖拽/双击时改 `double` / `motor`！\n"
                        )
                    } else if motor_available && !is_phone {
                        format!(
                            "\n⚠️ 反馈校验：上一轮动作后屏幕几乎无变化（diff={diff:.2}%，连续停滞 {stagnant_rounds} 轮）。说明坐标可能点偏、窗口未聚焦或按钮无语义编号——**严禁重复盲点同一坐标**，请立刻改用快捷键或输出 `motor \"清晰目标描述\"` 精准纠偏！\n"
                        )
                    } else {
                        format!(
                            "\n⚠️ 反馈校验：上一轮动作后屏幕几乎无变化（diff={diff:.2}%，连续停滞 {stagnant_rounds} 轮）。说明坐标可能点偏或窗口未聚焦——严禁重复盲点同一坐标，请改用快捷键或调整坐标位置。\n"
                        )
                    };
                } else {
                    stagnant_rounds = 0;
                }
            }
        }
        if cur_thumb.is_some() {
            prev_thumb = cur_thumb;
        }

        let notes_prompt = active_app
            .as_deref()
            .and_then(|app| AppNotesStore::global().format_notes_prompt(app));
        let playbook = builtin_app_playbook(instruction, active_app.as_deref(), is_phone);
        let system_prompt = build_planner_system_prompt(
            mode,
            is_phone,
            grounder_available,
            motor_available,
            playbook,
            notes_prompt.as_deref(),
        );

        let dim_str = if screen_dims.0 > 0 && screen_dims.1 > 0 {
            format!("真实屏幕分辨率：{}x{}（裸坐标须在此范围内）\n", screen_dims.0, screen_dims.1)
        } else {
            String::new()
        };
        let mut user_content = format!(
            "用户目标：{instruction}\n当前轮次：第 {}/{} 轮。\n{dim_str}{window_ctx}{round_diff_note}{last_syntax_note}",
            round + 1,
            MAX_PLANNER_ROUNDS
        );
        last_syntax_note.clear();
        if !completed_history.is_empty() {
            user_content.push_str("\n已完成历史动作（禁止重复执行已成功的步骤）：\n");
            for (idx, act) in completed_history.iter().enumerate() {
                user_content.push_str(&format!("{}. {}\n", idx + 1, act));
            }
        }
        if !legend.trim().is_empty() {
            user_content.push_str("\n当前可用语义控件（SoM）：\n");
            user_content.push_str(&legend);
        } else if grounder_available {
            user_content.push_str("\n当前无可用语义控件：常规操作优先快捷键，静态按钮/输入框/图标优先 `point_click \"清晰视觉目标\"`（~0.5s 粗精定位），连续拖拽/滑块再用 `motor \"...\"`。");
        } else if motor_available && !is_phone {
            user_content.push_str("\n当前无可用语义控件：常规操作优先快捷键，复杂按钮/滑块/拖拽优先 `motor \"清晰目标\"`，或结合画面标尺网格输出真实屏幕坐标。");
        } else {
            user_content.push_str("\n当前无可用语义控件，请结合画面标尺网格使用真实屏幕坐标或 point_click。");
        }

        let mut messages = vec![LlmMessage::system(system_prompt)];
        let mut user_msg = LlmMessage::user(user_content);
        if !frame_b64.is_empty() {
            user_msg.images = vec![ImageAttachment {
                mime_type: "image/jpeg".to_owned(),
                data_base64: frame_b64,
            }];
        }
        messages.push(user_msg);

        let req = CompletionRequest {
            model: model_override.clone().unwrap_or_default(),
            messages,
            max_output_tokens: Some(1536),
            temperature: Some(0.2),
            reasoning_effort: Some(live_planner_reasoning_effort()),
            ..Default::default()
        };

        emit_planner_event(
            progress_tx.as_ref(),
            LivePlannerEvent::Status {
                phase: "streaming".to_owned(),
                message: if round == 0 {
                    "流式规划中（边生成边执行）…".to_owned()
                } else {
                    format!("第 {}/{} 轮流式规划中…", round + 1, MAX_PLANNER_ROUNDS)
                },
            },
        );

        let infer_start = Instant::now();
        if first_infer_start.is_none() {
            first_infer_start = Some(infer_start);
        }
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<LlmStreamEvent>();
        let mut llm_cancel = cancel_rx.clone();
        let llm_round = Arc::clone(&llm);
        let llm_handle = tokio::spawn(async move {
            llm_round
                .complete(req, Some(ev_tx), Some(&mut llm_cancel))
                .await
        });

        let mut line_buf = StreamingLineBuffer::new();
        let mut saw_stream_deltas = false;
        let mut executed_this_round = 0usize;
        let mut saw_open_this_round = false;
        let mut syntax_errors_this_round: Vec<String> = Vec::new();

        let mut exec_state = RoundExecState {
            total_lines: &mut total_lines,
            executed_lines: &mut executed_lines,
            executed_this_round: &mut executed_this_round,
            saw_done: &mut saw_done,
            saw_open: &mut saw_open_this_round,
            first_line_infer_ms: &mut first_line_infer_ms,
            infer_start,
            completed_history: &mut completed_history,
            step_results: &mut step_results,
            syntax_errors_this_round: &mut syntax_errors_this_round,
            abort_err: &mut abort_err,
        };

        while let Some(ev) = ev_rx.recv().await {
            if *cancel_rx.borrow() {
                *exec_state.abort_err = Some("规划已被用户取消".to_owned());
                break;
            }
            if let LlmStreamEvent::ContentDelta(delta) = ev {
                saw_stream_deltas = true;
                for line in line_buf.push_chunk(&delta) {
                    if !execute_and_record_planned_line(
                        &mut exec_state,
                        device_id,
                        is_phone,
                        display_id,
                        line,
                        allow_confirm,
                        progress_tx.as_ref(),
                        &mut invoke_raw,
                    )
                    .await
                    {
                        break;
                    }
                }
                if exec_state.abort_err.is_some() {
                    break;
                }
            }
        }

        let llm_res = llm_handle
            .await
            .map_err(|e| format!("流式规划任务异常退出: {e}"))?;

        if exec_state.abort_err.is_none() {
            if let Err(err) = llm_res {
                *exec_state.abort_err = Some(format!("模型推理失败: {err}"));
            } else if let Ok(resp) = llm_res {
                let mut trailing_lines = Vec::new();
                if !saw_stream_deltas && !resp.content.trim().is_empty() {
                    trailing_lines.extend(line_buf.push_chunk(&resp.content));
                }
                if let Some(last) = line_buf.finish() {
                    trailing_lines.push(last);
                }
                for line in trailing_lines {
                    if *cancel_rx.borrow() {
                        *exec_state.abort_err = Some("规划已被用户取消".to_owned());
                        break;
                    }
                    if !execute_and_record_planned_line(
                        &mut exec_state,
                        device_id,
                        is_phone,
                        display_id,
                        line,
                        allow_confirm,
                        progress_tx.as_ref(),
                        &mut invoke_raw,
                    )
                    .await
                    {
                        break;
                    }
                }
            }
        }

        last_round_executed = executed_this_round;
        if !syntax_errors_this_round.is_empty() {
            last_syntax_note = format!(
                "\n⚠️ 上一轮出现不完整/非法 DSL 行已被跳过（{}），请严格输出每行一条完整合法 DSL（如 `key tab`、`type \"文本\"`）继续未完成的步骤！\n",
                syntax_errors_this_round.join("; ")
            );
        }
        if saw_done
            && round == 0
            && executed_lines == 0
            && !zero_action_verified
            && mode != ControlMode::Guide
            && looks_like_explicit_click_or_enter_request(instruction)
        {
            zero_action_verified = true;
            saw_done = false;
            last_syntax_note = "\n⚠️ 复核拦截：你尚未执行任何点击/按键操作（0 步执行）就直接宣称完成！请仔细检查当前截图：如果画面中仍然存在「进入微信」「登录」「确认」或目标按钮（切勿仅凭窗口标题叫「微信」就误判为主界面），**禁止输出 done**，必须立刻用 `motor \"...\"` 或 `click X Y` 真实点击该按钮！只有在截图中确认已真正进入目标内部页面（如左侧已出现联系人/聊天列表）且无待点按钮时，才能再次输出 `done`。\n".to_owned();
            continue;
        }
        if abort_err.is_some() || saw_done || round + 1 >= MAX_PLANNER_ROUNDS {
            break;
        }
        if executed_this_round == 0 {
            if !syntax_errors_this_round.is_empty() && syntax_retry_rounds < 2 {
                syntax_retry_rounds += 1;
                continue;
            }
            if !syntax_errors_this_round.is_empty() {
                abort_err = Some(syntax_errors_this_round.join("; "));
            }
            break;
        } else {
            syntax_retry_rounds = 0;
        }

        let settle_ms = if saw_open_this_round { 900 } else { 400 };
        let mut waited = 0u64;
        while waited < settle_ms {
            if *cancel_rx.borrow() {
                abort_err = Some("规划已被用户取消".to_owned());
                break;
            }
            let step = (settle_ms - waited).min(100);
            tokio::time::sleep(Duration::from_millis(step)).await;
            waited += step;
        }
        if abort_err.is_some() {
            break;
        }
    }

    let observe_ms = total_observe_ms;
    let infer_ms = first_line_infer_ms.unwrap_or_else(|| {
        first_infer_start
            .map(|t| t.elapsed().as_millis() as u64)
            .unwrap_or_default()
    });
    let total_ms = total_start.elapsed().as_millis() as u64;
    let clocks = json!({
        "observe_ms": observe_ms,
        "first_line_infer_ms": infer_ms,
        "total_ms": total_ms,
    });

    LiveMetricsStore::global().record(SixClocksRecord {
        id: format!("clk-{}", Uuid::new_v4().simple()),
        timestamp: Utc::now().to_rfc3339(),
        device_id: device_id.to_owned(),
        source: "planner".to_owned(),
        mode: mode.as_str().to_owned(),
        command: instruction.chars().take(64).collect(),
        observe_ms,
        transport_ms: 0,
        infer_ms,
        gate_ms: 0,
        dispatch_ms: total_ms.saturating_sub(observe_ms + infer_ms),
        feedback_ms: 0,
        total_ms,
        ok: abort_err.is_none(),
        detail: abort_err
            .clone()
            .unwrap_or_else(|| format!("executed={executed_lines},rounds={rounds_run}")),
    });

    if let Some(err) = abort_err {
        return Err(err);
    }

    emit_planner_event(
        progress_tx.as_ref(),
        LivePlannerEvent::Done {
            total_lines,
            executed_lines,
            clocks: clocks.clone(),
        },
    );

    Ok(json!({
        "ok": true,
        "source": "planner",
        "mode": mode.as_str(),
        "rounds": rounds_run,
        "done": saw_done,
        "total_lines": total_lines,
        "executed_lines": executed_lines,
        "steps": step_results,
        "clocks": clocks,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use image::{DynamicImage, Rgb, RgbImage};
    use std::sync::{atomic::{AtomicUsize, Ordering}, Mutex};
    use tokio::sync::Notify;

    use crate::llm::{CompletionResponse, EventSink, LlmError};

    fn fake_capture_json() -> Value {
        let img = RgbImage::from_pixel(320, 180, Rgb([25, 35, 45]));
        let mut buf = Vec::new();
        DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        json!({
            "ok": true,
            "width": 320,
            "height": 180,
            "screen_width": 320,
            "screen_height": 180,
            "image_b64": base64::engine::general_purpose::STANDARD.encode(&buf),
        })
    }

    struct BarrierStreamingLlm {
        line1_ran: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for BarrierStreamingLlm {
        async fn complete(
            &self,
            _req: CompletionRequest,
            events: Option<EventSink>,
            cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sink = events.expect("event sink");
            // Line 1 streamed immediately
            sink.send(LlmStreamEvent::ContentDelta(
                "click 120 80 left\n".to_owned(),
            ))
            .unwrap();

            // Must NOT proceed until line 1 is ALREADY executed while stream is still open!
            tokio::time::timeout(Duration::from_secs(2), self.line1_ran.notified())
                .await
                .expect("line 1 must execute before stream finishes");

            if cancel.as_deref().is_some_and(|c| *c.borrow()) {
                return Err(LlmError::Cancelled);
            }

            sink.send(LlmStreamEvent::ContentDelta("done \"全部完成\"\n".to_owned()))
                .unwrap();
            Ok(CompletionResponse {
                content: "click 120 80 left\ndone \"全部完成\"\n".to_owned(),
                ..Default::default()
            })
        }
    }

    #[tokio::test]
    async fn streaming_planner_executes_first_line_before_stream_finishes() {
        let dev = "planner-stream-overlap-dev";
        DeviceTakeoverArbiter::global().set_control_mode(dev, ControlMode::Drive);
        DeviceTakeoverArbiter::global().resume_agent(dev);

        let notify = Arc::new(Notify::new());
        let llm: Arc<dyn LlmClient> = Arc::new(BarrierStreamingLlm {
            line1_ran: Arc::clone(&notify),
        });
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let clicks = Arc::new(AtomicUsize::new(0));
        let clicks_c = Arc::clone(&clicks);
        let notify_c = Arc::clone(&notify);

        let out = run_streaming_live_plan(
            llm,
            None,
            dev,
            false,
            0,
            "点击按钮",
            false,
            cancel_rx,
            None,
            move |act, _params| {
                let clicks_inner = Arc::clone(&clicks_c);
                let notify_inner = Arc::clone(&notify_c);
                async move {
                    if act == "screen.capture" {
                        return Ok(fake_capture_json());
                    }
                    if act == "desktop.ui" {
                        return Ok(json!({ "controls": [] }));
                    }
                    if act == "input.action" {
                        clicks_inner.fetch_add(1, Ordering::SeqCst);
                        notify_inner.notify_one();
                        return Ok(json!({ "ok": true }));
                    }
                    Ok(json!({ "ok": true }))
                }
            },
        )
        .await
        .expect("streaming plan succeeds");

        assert_eq!(out["ok"], true);
        assert_eq!(clicks.load(Ordering::SeqCst), 1);
        assert_eq!(out["executed_lines"], 2);
    }

    struct StaticScriptLlm(String);

    #[async_trait]
    impl LlmClient for StaticScriptLlm {
        async fn complete(
            &self,
            _req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            if let Some(sink) = events {
                let _ = sink.send(LlmStreamEvent::ContentDelta(self.0.clone()));
            }
            Ok(CompletionResponse {
                content: self.0.clone(),
                ..Default::default()
            })
        }
    }

    #[tokio::test]
    async fn streaming_planner_guide_mode_draws_annotations_and_blocks_clicks() {
        let dev = "planner-guide-dev";
        DeviceTakeoverArbiter::global().set_control_mode(dev, ControlMode::Guide);

        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let llm_ok: Arc<dyn LlmClient> = Arc::new(StaticScriptLlm(
            "```dsl\npoint 160 90 \"点击这里\"\ndone \"已标注\"\n```\n".to_owned(),
        ));
        let ok_res = run_streaming_live_plan(
            llm_ok,
            None,
            dev,
            false,
            0,
            "教我点哪里",
            false,
            cancel_rx.clone(),
            None,
            |act, _| async move {
                if act == "screen.capture" {
                    Ok(fake_capture_json())
                } else {
                    Ok(json!({ "controls": [] }))
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(ok_res["executed_lines"], 2);

        let llm_bad: Arc<dyn LlmClient> =
            Arc::new(StaticScriptLlm("click 100 50 left\n".to_owned()));
        let err = run_streaming_live_plan(
            llm_bad,
            None,
            dev,
            false,
            0,
            "违规点击",
            false,
            cancel_rx,
            None,
            |act, _| async move {
                if act == "screen.capture" {
                    Ok(fake_capture_json())
                } else {
                    Ok(json!({ "controls": [] }))
                }
            },
        )
        .await
        .unwrap_err();
        assert!(err.contains("引导模式"));

        DeviceTakeoverArbiter::global().set_control_mode(dev, ControlMode::Drive);
    }

    struct SlowCancelLlm {
        started: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for SlowCancelLlm {
        async fn complete(
            &self,
            _req: CompletionRequest,
            events: Option<EventSink>,
            cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sink = events.unwrap();
            sink.send(LlmStreamEvent::ContentDelta("say \"step 1\"\n".to_owned()))
                .unwrap();
            self.started.notify_one();
            if let Some(c) = cancel {
                let _ = c.changed().await;
                return Err(LlmError::Cancelled);
            }
            Ok(CompletionResponse::default())
        }
    }

    #[tokio::test]
    async fn streaming_planner_respects_cancel_signal_mid_stream() {
        let dev = "planner-cancel-dev";
        DeviceTakeoverArbiter::global().set_control_mode(dev, ControlMode::Drive);
        DeviceTakeoverArbiter::global().resume_agent(dev);

        let started = Arc::new(Notify::new());
        let llm: Arc<dyn LlmClient> = Arc::new(SlowCancelLlm {
            started: Arc::clone(&started),
        });
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let cancel_trigger = tokio::spawn(async move {
            started.notified().await;
            tokio::time::sleep(Duration::from_millis(20)).await;
            let _ = cancel_tx.send(true);
        });

        let collected = Arc::new(Mutex::new(Vec::<String>::new()));
        let res = run_streaming_live_plan(
            llm,
            None,
            dev,
            false,
            0,
            "慢速流式测试",
            false,
            cancel_rx,
            None,
            move |act, _| {
                let c = Arc::clone(&collected);
                async move {
                    if act == "screen.capture" {
                        return Ok(fake_capture_json());
                    }
                    c.lock().unwrap().push(act);
                    Ok(json!({ "ok": true }))
                }
            },
        )
        .await;
        cancel_trigger.await.unwrap();
        assert!(res.is_err());
    }

    struct MultiRoundLlm {
        round: AtomicUsize,
        saw_history_on_round_2: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl LlmClient for MultiRoundLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let call_idx = self.round.fetch_add(1, Ordering::SeqCst);
            let out = if call_idx == 0 {
                "open \"https://www.baidu.com\"\n".to_owned()
            } else {
                if req
                    .messages
                    .iter()
                    .any(|m| m.content.contains("open \"https://www.baidu.com\""))
                {
                    self.saw_history_on_round_2.fetch_add(1, Ordering::SeqCst);
                }
                "click 120 80 left\ndone \"多轮完成\"\n".to_owned()
            };
            if let Some(sink) = events {
                let _ = sink.send(LlmStreamEvent::ContentDelta(out.clone()));
            }
            Ok(CompletionResponse {
                content: out,
                ..Default::default()
            })
        }
    }

    #[tokio::test]
    async fn streaming_planner_runs_multi_round_closed_loop_until_done() {
        let dev = "planner-multi-round-dev";
        DeviceTakeoverArbiter::global().set_control_mode(dev, ControlMode::Drive);
        DeviceTakeoverArbiter::global().resume_agent(dev);

        let saw_history = Arc::new(AtomicUsize::new(0));
        let llm: Arc<dyn LlmClient> = Arc::new(MultiRoundLlm {
            round: AtomicUsize::new(0),
            saw_history_on_round_2: Arc::clone(&saw_history),
        });
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let captures = Arc::new(AtomicUsize::new(0));
        let clicks = Arc::new(AtomicUsize::new(0));
        let captures_c = Arc::clone(&captures);
        let clicks_c = Arc::clone(&clicks);

        let out = run_streaming_live_plan(
            llm,
            None,
            dev,
            false,
            0,
            "打开百度并点击",
            false,
            cancel_rx,
            None,
            move |act, _| {
                let caps = Arc::clone(&captures_c);
                let clks = Arc::clone(&clicks_c);
                async move {
                    if act == "screen.capture" {
                        caps.fetch_add(1, Ordering::SeqCst);
                        return Ok(fake_capture_json());
                    }
                    if act == "desktop.ui" {
                        return Ok(json!({ "controls": [] }));
                    }
                    if act == "input.action" {
                        clks.fetch_add(1, Ordering::SeqCst);
                    }
                    Ok(json!({ "ok": true }))
                }
            },
        )
        .await
        .expect("multi-round planner succeeds");

        assert_eq!(out["ok"], true);
        assert_eq!(out["rounds"], 2);
        assert_eq!(out["done"], true);
        assert_eq!(out["executed_lines"], 3);
        assert_eq!(saw_history.load(Ordering::SeqCst), 1);
        assert!(captures.load(Ordering::SeqCst) >= 2);
        assert_eq!(clicks.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn builtin_playbooks_match_wechat_office_and_browser_and_expose_motor() {
        let wx = builtin_app_playbook("打开微信给张三发消息", None, false).unwrap();
        assert!(wx.contains("ctrl+f"));
        assert!(wx.contains("motor"));

        let off = builtin_app_playbook("在WPS表格里修改B5单元格并保存", None, false).unwrap();
        assert!(off.contains("ctrl+s"));

        let br = builtin_app_playbook("在浏览器打开新标签页", None, false).unwrap();
        assert!(br.contains("ctrl+l"));

        assert!(builtin_app_playbook("打开微信", None, true).is_none());

        let prompt = build_planner_system_prompt(ControlMode::Drive, false, true, true, Some(wx), None);
        assert!(prompt.contains("point_click \""));
        assert!(prompt.contains("motor \""));
        assert!(prompt.contains("ctrl+f"));
    }
}
