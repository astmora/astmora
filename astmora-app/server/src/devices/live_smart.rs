//! Server-side unified Astmora Live smart intent brain & cross-device Mesh router (`live_smart`).
//!
//! Unifies desktop pet (`astmora-desktop-tauri`), web Live HUD, and Android mobile voice control
//! behind a single smart entry point (`run_smart_live_command`):
//! 1. Pure Live DSL -> 0ms `control.live_dsl`
//! 2. Cross-device vocal addressing ("在 workstation 上...", "在小米手机上...", "104...", "WORK-M...")
//! 3. Noise / mic-check filler suppression ("有有有，没事", "嗯嗯", "算了")
//! 4. Safe 0ms deterministic fast-paths (mode switches, scroll, pure homepage/URL, single app launch)
//! 5. LLM intent brain (`SmartRouterOutput` with optional `target_device`) ->
//!    - `chat`: direct reply without touching any screen
//!    - `browser_open`: visible Chrome CDP `open` on desktop (or `desktop.open_url`/`url.open`)
//!    - `browser_task`: 8-round closed-loop `run_mesh_browser_agent` over `browser.cdp` RPC
//!      (automatically degrades to `desktop.open_url` + 6-round `run_streaming_live_plan` for legacy/phone targets)
//!    - `device_action`: 6-round `run_streaming_live_plan` over desktop/Android accessibility + vision

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use chrono::Utc;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use astmora_core::{
    domain::{NewHistoryEntry, SessionEntry, HUB_AGENT_ID, MAIN_SESSION_ID},
    llm::MessageRole,
    runtime::{Runtime, RuntimeEvent, TurnRequest},
};

use crate::{
    devices::{
        control_tool::{DeviceControlToolProvider, OnlineControlDevice},
        live_browser::{
            call_server_llm_json_with_retry, parse_smart_intent_decision, run_mesh_browser_agent,
            SmartIntentDecision, SmartRouterOutput,
        },
        live_control::parse_dsl_line,
        live_motor::{run_motor_episode, LocalMotorClient, MotorRunOptions},
        live_planner::{run_streaming_live_plan, LivePlannerEvent},
        live_text_screen::LiveTextScreenEngine,
        takeover::{ControlMode, DeviceTakeoverArbiter},
    },
    llm::LlmClient,
};

const SMART_INTENT_SYSTEM_PROMPT: &str = r#"你是 Astmora 智能中枢「傻妞」(intelligence-hub) 的桌宠意图理解与跨设备操控路由层。用户会通过桌面小牛、手机或网页打字、语音发送任何自然语言请求。
我会给你：
1. 用户原话
2. 当前默认控制的目标设备（名称、类型、平台）
3. 当前组网内所有在线可控设备清单（桌面电脑与 Android 手机）
4. 目标桌面可见 Chrome 浏览器的状态（是否开启、当前激活标签页标题与 URL）
5. 【实时文字扫描件】（若已开启并存在近期画面扫描）：实时屏幕转写出的结构化中文语义文字截图（包含画面概括、布局与视觉、关键文字与数据、可交互锚点、相对上一帧的变化）

请你先理解用户真正想做什么（自动识别并剥离口语词，比如「查下7900xtx 淘宝价格」的搜索核心是「7900xtx」与「淘宝 价格」，绝不是「下7900xtx」），再判断是否明确点名了其他在线设备，最后严格只输出一个 JSON 对象，不要 Markdown 代码块、不要额外解释！

可选字段说明：
- `"target_device"`（可选字符串）：仅当用户在原话中明确要求操作**另一台**在线组网设备时，填入上方设备清单里的设备 `name` 或 `id`（例如 `"workstation"`、`"WORK-M"`、`"Xiaomi-2206122SC"`、`"OPPO PKU110"`、`"home-server"`）；未明确点名其他设备时留空字符串 `""`。

可选择的 5 种路由格式：
1. 明确需要操作浏览器搜索商品/比价/打开并操作网页/阅读或总结当前打开的网页/点击页面元素/播放网页音乐或视频/放歌/暂停/切歌/搜索歌曲：
   {"route":"browser_task","target_device":"","start_url":"https://...","goal":"清晰完整的任务目标"}
   说明：
   - 若需要新搜某个网页主题（例如「查下7900xtx 淘宝价格」「淘宝 7900xtx 价格」「打开百度搜...」），直接给出干净的 `start_url`（如 `https://s.taobao.com/search?q=7900xtx` 或 `https://www.baidu.com/s?wd=7900xtx+淘宝价格`）和清晰的 `goal`；搜索关键词中绝对不能保留「查下」「搜一下」里的「下」字！
   - 若用户要求在网页上播歌、选歌、切歌、暂停、点击当前页元素或操作当前已打开的网站（当前标签页已经是目标网站时 `start_url` 设为空字符串 `""`，否则填目标网站 URL 如 `https://music.163.com`），一律路由到 `browser_task`，绝不路由到 `chat`。
   - 若用户要求总结/点击/播放当前已打开的页面（如「点第一条」「播放第一首歌」「看看这个网页写了什么」），`start_url` 设为空字符串 `""`。
2. 仅仅打开某个主页/链接、不需要读内容也不需后续操作：
   {"route":"browser_open","target_device":"","url":"https://...","speak_hint":"已为你打开..."}
3. 操作非浏览器桌面软件、系统设置或 Android 手机应用（如「打开微信给张三发消息」「在VSCode里新建文件」「在微信里点设置」「打开淘宝看购物车」）：
   {"route":"device_action","target_device":"","instruction":"清晰完整的屏幕操控指令（必须保留用户原话中所有步骤、单元格/文本内容与禁止/安全约束，严禁截断或省略后续步骤）"}
4. 连续视觉拖拽/滑块调节/时间轴拖动/画布框选裁剪/无无障碍控件的纯视觉精细操控（桌面端，如「把进度条拖到45秒」「把曝光滑块拉到80%」「框选中间区域裁剪」「把音量条往右拖」）：
   {"route":"motor_action","target_device":"","objective":"清晰明确的视觉操控目标（简洁直观，勿写多余客套话）"}
5. 对话、问答、闲聊、问候、身份询问（「你是谁」）、查天气、记备忘、查询项目/任务/智能体/记忆、给专家派活、概念解释、或其他不需要操控屏幕/浏览器的请求（后续会自动交给智能中枢 Astmora 本体处理并回复）：
   {"route":"chat","target_device":"","reply":""}

严格规则：
- 【孤立短词防误触】如果用户原话只是没有动词、没有疑问词、没有明确搜索或操作意图的孤立名词/短语片段（例如语音误拾音产生的「中国共产党」「手机」「这个」等 2~8 字名词），**严禁**路由为 `browser_task` 或 `device_action`！必须路由为 `chat`，在 `reply` 填入简短反问确认（例如「刚只识别到「中国共产党」，你想查资料还是误触发了？」），绝不擅自打开浏览器。
- JSON 字符串值内部严禁出现英文双引号 `"`，如需引用关键词请用中文「」，字符串内禁止换行。"#;

const SMART_TURN_MEMORY_TTL: Duration = Duration::from_secs(300);
const SMART_TURN_MEMORY_MAX_PER_DEVICE: usize = 6;
const GLOBAL_SMART_TURN_MEMORY_MAX: usize = 8;

#[derive(Clone, Debug)]
struct SmartTurnMemo {
    user_text: String,
    route: String,
    reply: String,
    at: Instant,
}

#[derive(Clone, Debug)]
struct GlobalSmartTurnMemo {
    device_id: String,
    user_text: String,
    route: String,
    reply: String,
    at: Instant,
}

fn smart_turn_memory() -> &'static Mutex<HashMap<String, VecDeque<SmartTurnMemo>>> {
    static MEM: OnceLock<Mutex<HashMap<String, VecDeque<SmartTurnMemo>>>> = OnceLock::new();
    MEM.get_or_init(|| Mutex::new(HashMap::new()))
}

fn global_smart_turn_memory() -> &'static Mutex<VecDeque<GlobalSmartTurnMemo>> {
    static MEM: OnceLock<Mutex<VecDeque<GlobalSmartTurnMemo>>> = OnceLock::new();
    MEM.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn push_memo_for_key(
    map: &mut HashMap<String, VecDeque<SmartTurnMemo>>,
    key: &str,
    memo: SmartTurnMemo,
) {
    let q = map.entry(key.to_owned()).or_default();
    let now = memo.at;
    while q
        .front()
        .is_some_and(|m| now.duration_since(m.at) > SMART_TURN_MEMORY_TTL)
    {
        q.pop_front();
    }
    q.push_back(memo);
    while q.len() > SMART_TURN_MEMORY_MAX_PER_DEVICE {
        q.pop_front();
    }
}

fn record_smart_turn(device_id: &str, user_text: &str, route: &str, reply: &str) {
    let u = user_text.trim();
    if u.is_empty() || device_id.trim().is_empty() {
        return;
    }
    let now = Instant::now();
    let user_short: String = u.chars().take(120).collect();
    let reply_short: String = reply.trim().chars().take(120).collect();
    let memo = SmartTurnMemo {
        user_text: user_short.clone(),
        route: route.to_owned(),
        reply: reply_short.clone(),
        at: now,
    };
    if let Ok(mut map) = smart_turn_memory().lock() {
        push_memo_for_key(&mut map, device_id, memo);
    }
    if let Ok(mut global) = global_smart_turn_memory().lock() {
        while global
            .front()
            .is_some_and(|m| now.duration_since(m.at) > SMART_TURN_MEMORY_TTL)
        {
            global.pop_front();
        }
        global.push_back(GlobalSmartTurnMemo {
            device_id: device_id.trim().to_owned(),
            user_text: user_short,
            route: route.to_owned(),
            reply: reply_short,
            at: now,
        });
        while global.len() > GLOBAL_SMART_TURN_MEMORY_MAX {
            global.pop_front();
        }
    }
}

/// Formats recent voice/live actions across ALL devices for cross-device coreference
/// ("把刚才那个发到手机上", "那边好了吗").
pub fn format_recent_cross_device_turns(limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }
    let Ok(mut global) = global_smart_turn_memory().lock() else {
        return String::new();
    };
    let now = Instant::now();
    while global
        .front()
        .is_some_and(|m| now.duration_since(m.at) > SMART_TURN_MEMORY_TTL)
    {
        global.pop_front();
    }
    if global.is_empty() {
        return String::new();
    }
    let start = global.len().saturating_sub(limit);
    let lines = global
        .iter()
        .skip(start)
        .map(|t| {
            format!(
                "- [设备 {}] 用户：{} -> [{}] {}",
                t.device_id, t.user_text, t.route, t.reply
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("近期跨设备语音操作记录：\n{lines}")
}

fn get_recent_smart_turns(device_id: &str) -> Vec<SmartTurnMemo> {
    let Ok(mut map) = smart_turn_memory().lock() else {
        return Vec::new();
    };
    let now = Instant::now();
    let Some(q) = map.get_mut(device_id) else {
        return Vec::new();
    };
    while q
        .front()
        .is_some_and(|m| now.duration_since(m.at) > SMART_TURN_MEMORY_TTL)
    {
        q.pop_front();
    }
    q.iter().cloned().collect()
}

fn format_recent_smart_turns(device_id: &str) -> String {
    let turns = get_recent_smart_turns(device_id);
    if turns.is_empty() {
        return String::new();
    }
    let lines = turns
        .iter()
        .map(|t| format!("- 用户：{} -> [{}] {}", t.user_text, t.route, t.reply))
        .collect::<Vec<_>>()
        .join("\n");
    format!("\n【近期语音上下文（最近 {} 轮）】：\n{lines}\n", turns.len())
}

/// Collapses duplicated short ASR utterances like "继续，继续。" or "停，停！" into "继续" / "停".
pub fn collapse_repeated_short_phrase(raw: &str) -> String {
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = clean
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    ',' | '，' | '.' | '。' | '!' | '！' | '?' | '？' | '、' | ';' | '；'
                )
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() >= 2 && parts.len() <= 4 {
        let first = parts[0];
        if first.chars().count() <= 6 && parts.iter().all(|p| p.eq_ignore_ascii_case(first)) {
            return first.to_owned();
        }
    }
    clean.to_owned()
}

/// Voice resume verbs split into two safety-distinct semantics (fb_84e28511ac4f).
///
/// * [`ResumeIntent::ContinueTask`] — "继续 / 恢复 / resume / continue": the user wants the
///   task flow to go on. This MUST NOT touch the human-takeover gate: previously all
///   phrases were routed into one 0ms fast path that unconditionally called `resume_agent`,
///   silently handing control back while the user only meant "keep going".
/// * [`ResumeIntent::HandBackControl`] — "交还AI / 交还控制 / 解除急停 / 取消急停 / 恢复控制":
///   explicit consent to lift the emergency stop / human takeover gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeIntent {
    /// Only continues the task flow; the human-takeover gate stays untouched.
    ContinueTask,
    /// Explicit consent to hand control back to the AI (lifts `human_takeover`).
    HandBackControl,
}

fn classify_resume_intent(norm: &str) -> Option<ResumeIntent> {
    match norm {
        // 恢复任务类：只恢复任务流，不触碰 human_takeover 闸门。
        "继续" | "继续吧" | "继续执行" | "继续操作" | "恢复" | "恢复执行" | "resume" | "continue" => {
            Some(ResumeIntent::ContinueTask)
        }
        // 交还控制类：明确解除急停/人工接管，才允许 resume_agent 清闸门。
        "恢复控制" | "解除急停" | "取消急停" | "交还" | "交还ai" | "交还控制" | "交给你"
        | "交给你了" | "还给你" => Some(ResumeIntent::HandBackControl),
        _ => None,
    }
}

/// Detects voice requests to resume / hand back control after emergency stop or human takeover.
pub fn is_resume_agent_command(raw: &str) -> bool {
    classify_resume_command(raw).is_some()
}

/// Classifies a voice phrase into its resume semantics; `None` for non-resume input.
pub fn classify_resume_command(raw: &str) -> Option<ResumeIntent> {
    let norm = collapse_repeated_short_phrase(raw).to_ascii_lowercase();
    classify_resume_intent(norm.as_str())
}

/// Instant 0ms reply for quick mic/presence checks ("在吗", "你还在吗", "听得到吗").
pub fn match_presence_ping_reply(raw: &str) -> Option<&'static str> {
    let norm = collapse_repeated_short_phrase(raw).to_ascii_lowercase();
    match norm.as_str() {
        "在吗" | "你在吗" | "你还在吗" | "还在吗" | "小牛在吗" | "傻妞在吗" | "在不在" => {
            Some("在的，直接说要做什么。")
        }
        "听得到吗" | "能听到吗" | "听得见吗" | "能听见吗" | "听得到我说话吗" => {
            Some("能听到，直接说要做什么。")
        }
        "你好" | "你好呀" | "哈喽" | "hello" | "hi" => Some("你好，直接说要我做什么。"),
        _ => None,
    }
}

/// Detects questions asking about what is currently visible or happening on screen
/// (e.g. "登录了吗？", "微信，你都登录了没有？", "打开了吗？", "屏幕上是什么？").
pub fn is_screen_status_question(raw: &str) -> bool {
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() || is_pure_dsl_input(clean) {
        return false;
    }
    for imperative in ["打开", "启动", "搜索", "搜一下", "查一下", "点击", "关闭", "播放", "发消息"] {
        if clean.starts_with(imperative)
            && !clean.contains("了吗")
            && !clean.contains("了没有")
            && !clean.contains("了没")
        {
            return false;
        }
    }
    const DIRECT_STATUS_PHRASES: &[&str] = &[
        "登录了吗",
        "登陆了吗",
        "登录了没有",
        "登陆了没有",
        "登录了没",
        "登陆了没",
        "登录没",
        "登陆没",
        "登上了吗",
        "登上了没有",
        "登上了没",
        "打开了吗",
        "打开了没有",
        "打开了没",
        "开了吗",
        "开了没有",
        "加载完了吗",
        "加载好了吗",
        "跑完了吗",
        "执行完了吗",
        "好了吗",
        "好没好",
        "弹出来了吗",
        "二维码出来了吗",
        "有二维码吗",
        "卡住了吗",
        "报错了吗",
        "屏幕上是什么",
        "屏幕上有什么",
        "屏幕上显示",
        "画面里是什么",
        "画面里有什么",
        "界面上是什么",
        "现在是什么界面",
        "看一眼屏幕",
        "看一下屏幕",
        "看看屏幕",
        "看看画面",
        "看看现在",
        "看下屏幕",
        "看下画面",
    ];
    if DIRECT_STATUS_PHRASES.iter().any(|p| clean.contains(p)) {
        return true;
    }
    let asks_about_visual = clean.contains("屏幕")
        || clean.contains("画面")
        || clean.contains("界面")
        || clean.contains("窗口")
        || clean.contains("二维码")
        || clean.contains("弹窗");
    let has_q = clean.contains('吗')
        || clean.contains('？')
        || clean.contains('?')
        || clean.contains("什么")
        || clean.contains("哪")
        || clean.contains("看");
    asks_about_visual && has_q
}

/// Shared classifier used by both `voice.rs` (`defer_actions=true`) and `native_pet` to decide
/// whether a spoken utterance should go straight to `live_smart` instead of general chat.
pub fn looks_like_live_action_or_lookup(raw: &str) -> bool {
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() {
        return false;
    }
    if is_smart_home_device_utterance(clean) {
        return false;
    }
    if looks_like_multi_device_transfer(clean) {
        return false;
    }
    if is_pure_dsl_input(clean)
        || is_resume_agent_command(clean)
        || is_screen_status_question(clean)
        || match_deterministic_instant(clean, false).is_some()
        || try_pure_site_or_url_open(clean, false).is_some()
        || try_pure_single_app_open(clean, false).is_some()
        || try_visual_motor_fast_path(clean, false).is_some()
        || has_screen_action_verb(clean)
        || looks_like_url_or_domain(clean)
    {
        return true;
    }
    let lower = clean.to_ascii_lowercase();
    const SITE_OR_LOOKUP_HINTS: &[&str] = &[
        "百度", "baidu", "谷歌", "google", "必应", "bing", "b站", "哔哩哔哩", "bilibili",
        "github", "知乎", "淘宝", "京东", "小红书", "抖音", "微博", "youtube", "网易云",
        "微信", "wechat", "workstation", "home-server", "work-m", "小米手机", "oppo手机",
        "网页", "网站", "浏览器", "热搜",
        "播放", "放歌", "放一首", "暂停", "切歌", "下一首", "上一首", "听歌", "急停",
        "听音乐", "放音乐", "播音乐", "音乐", "来首歌", "放首歌", "点歌",
        "二维码", "弹窗", "屏幕", "画面",
        "隔离屏", "主屏", "主屏幕", "切回", "切换到",
    ];
    SITE_OR_LOOKUP_HINTS.iter().any(|kw| lower.contains(kw))
}

fn is_smart_home_device_utterance(raw: &str) -> bool {
    const SMART_HOME_TARGETS: &[&str] = &[
        "风扇", "电扇", "循环扇", "空调", "开灯", "关灯", "台灯", "吸顶灯", "客厅灯", "卧室灯",
        "窗帘", "插座", "加湿器", "空气净化器", "净化器", "扫地机", "扫地机器人", "喂猫", "喂狗",
        "喂食器", "出粮", "米家", "智能家居",
    ];
    SMART_HOME_TARGETS.iter().any(|kw| raw.contains(kw))
}

fn has_question_or_command_signal(raw: &str) -> bool {
    if raw.contains('?') || raw.contains('？') {
        return true;
    }
    const SIGNALS: &[&str] = &[
        "吗", "呢", "什么", "怎么", "怎样", "如何", "为啥", "为什么", "多少", "几个", "哪里",
        "在哪", "是谁", "谁是", "介绍一下", "帮我", "请", "搜", "查", "看", "找", "写", "做",
        "发", "买", "比价", "价格", "天气", "打开", "关闭", "启动", "点", "按", "拖", "滚",
        "放", "听", "停", "切", "新建", "删除", "保存", "导出", "登录", "翻译", "总结",
    ];
    SIGNALS.iter().any(|kw| raw.contains(kw))
}

/// Detects bare name/wake calls ("小牛", "傻妞", "嘿小牛", "小牛在吗") that should receive
/// an immediate warm ack instead of being misclassified as unanchored noise or triggering a slow turn.
pub fn is_bare_wake_call(raw: &str) -> bool {
    let mut s = trim_edge_punct(raw);
    loop {
        let mut changed = false;
        for filler in [
            "喂", "哎", "诶", "唉", "啊", "嗯", "嘿", "嗨", "你好", "哈喽", "哈啰", "hey", "hi",
            "hello",
        ] {
            let lower = s.to_ascii_lowercase();
            if lower.starts_with(filler) && s.is_char_boundary(filler.len()) {
                let rest = trim_edge_punct(&s[filler.len()..]);
                if !rest.is_empty() {
                    s = rest;
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let norm = collapse_repeated_short_phrase(s).to_ascii_lowercase();
    matches!(
        norm.as_str(),
        "小牛"
            | "傻妞"
            | "沙妞"
            | "莎妞"
            | "傻牛"
            | "小牛小牛"
            | "傻妞傻妞"
            | "小牛同学"
            | "小牛牛"
            | "阿斯莫拉"
            | "astmora"
            | "在吗"
            | "你在吗"
            | "你还在吗"
            | "还在吗"
            | "小牛在吗"
            | "傻妞在吗"
            | "在不在"
            | "听得到吗"
            | "能听到吗"
            | "听得见吗"
    )
}

/// Detects isolated short ASR noun fragments ("中国共产党。") that carry no verb, question, URL,
/// known app/site, or action signal and must never hijack the browser or desktop.
pub fn is_bare_unanchored_fragment(raw: &str) -> bool {
    if is_bare_wake_call(raw) {
        return false;
    }
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() {
        return true;
    }
    let compact: String = clean
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '.' | '。' | '!' | '！' | ',' | '，' | '、' | ';' | '；' | ':' | '：'
                )
        })
        .collect();
    let char_count = compact.chars().count();
    if char_count == 0 || char_count > 8 {
        return false;
    }
    if has_screen_action_verb(clean)
        || has_question_or_command_signal(clean)
        || looks_like_url_or_domain(clean)
        || match_site_prefix(clean).is_some()
        || is_resume_agent_command(clean)
        || match_presence_ping_reply(clean).is_some()
    {
        return false;
    }
    let lower = compact.to_ascii_lowercase();
    if KNOWN_DESKTOP_APPS.iter().any(|a| *a == lower)
        || KNOWN_PHONE_APPS.iter().any(|a| *a == lower)
    {
        return false;
    }
    true
}

struct SiteEntry {
    aliases: &'static [&'static str],
    home_url: &'static str,
    display_name: &'static str,
}

const KNOWN_SITES: &[SiteEntry] = &[
    SiteEntry {
        aliases: &["百度", "baidu"],
        home_url: "https://www.baidu.com",
        display_name: "百度",
    },
    SiteEntry {
        aliases: &["谷歌", "google"],
        home_url: "https://www.google.com",
        display_name: "谷歌",
    },
    SiteEntry {
        aliases: &["必应", "bing"],
        home_url: "https://www.bing.com",
        display_name: "必应",
    },
    SiteEntry {
        aliases: &["b站", "哔哩哔哩", "bilibili"],
        home_url: "https://www.bilibili.com",
        display_name: "B站",
    },
    SiteEntry {
        aliases: &["github"],
        home_url: "https://github.com",
        display_name: "GitHub",
    },
    SiteEntry {
        aliases: &["知乎", "zhihu"],
        home_url: "https://www.zhihu.com/explore",
        display_name: "知乎",
    },
    SiteEntry {
        aliases: &["淘宝", "taobao"],
        home_url: "https://www.taobao.com",
        display_name: "淘宝",
    },
    SiteEntry {
        aliases: &["京东", "jd"],
        home_url: "https://www.jd.com",
        display_name: "京东",
    },
    SiteEntry {
        aliases: &["小红书", "xiaohongshu"],
        home_url: "https://www.xiaohongshu.com",
        display_name: "小红书",
    },
    SiteEntry {
        aliases: &["抖音", "douyin"],
        home_url: "https://www.douyin.com",
        display_name: "抖音",
    },
    SiteEntry {
        aliases: &["微博", "weibo"],
        home_url: "https://weibo.com",
        display_name: "微博",
    },
    SiteEntry {
        aliases: &["youtube", "油管"],
        home_url: "https://www.youtube.com",
        display_name: "YouTube",
    },
    SiteEntry {
        aliases: &["chatgpt"],
        home_url: "https://chatgpt.com",
        display_name: "ChatGPT",
    },
    SiteEntry {
        aliases: &["deepseek"],
        home_url: "https://chat.deepseek.com",
        display_name: "DeepSeek",
    },
    SiteEntry {
        aliases: &["网易云音乐", "网易云"],
        home_url: "https://music.163.com",
        display_name: "网易云音乐",
    },
    SiteEntry {
        aliases: &["qq音乐"],
        home_url: "https://y.qq.com",
        display_name: "QQ音乐",
    },
    SiteEntry {
        aliases: &["携程", "ctrip"],
        home_url: "https://www.ctrip.com",
        display_name: "携程",
    },
    SiteEntry {
        aliases: &["豆瓣", "douban"],
        home_url: "https://www.douban.com",
        display_name: "豆瓣",
    },
    SiteEntry {
        aliases: &["爱奇艺", "iqiyi"],
        home_url: "https://www.iqiyi.com",
        display_name: "爱奇艺",
    },
    SiteEntry {
        aliases: &["腾讯视频"],
        home_url: "https://v.qq.com",
        display_name: "腾讯视频",
    },
];

const KNOWN_DESKTOP_APPS: &[&str] = &[
    "微信",
    "wechat",
    "终端",
    "terminal",
    "kitty",
    "alacritty",
    "ghostty",
    "foot",
    "vscode",
    "code",
    "cursor",
    "paseo",
    "浏览器",
    "chrome",
    "chromium",
    "firefox",
    "文件管理",
    "文件管理器",
    "nautilus",
    "dolphin",
    "设置",
    "系统设置",
    "计算器",
    "calculator",
    "飞书",
    "feishu",
    "钉钉",
    "dingtalk",
    "qq",
    "telegram",
    "discord",
    "slack",
    "obsidian",
    "notion",
    "wps",
    "libreoffice",
    "spotify",
    "steam",
    "astmora",
    "工作台",
];

const KNOWN_PHONE_APPS: &[&str] = &[
    "微信",
    "wechat",
    "淘宝",
    "抖音",
    "小红书",
    "知乎",
    "b站",
    "哔哩哔哩",
    "bilibili",
    "微博",
    "支付宝",
    "美团",
    "高德地图",
    "高德",
    "百度地图",
    "网易云音乐",
    "qq音乐",
    "qq",
    "飞书",
    "钉钉",
    "设置",
    "相机",
    "相册",
    "浏览器",
    "chrome",
    "astmora",
];

fn trim_edge_punct(raw: &str) -> &str {
    raw.trim().trim_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '.' | '。' | '!' | '！' | '?' | '？' | ',' | '，' | '、' | ';' | '；' | ':' | '：'
            )
    })
}

fn strip_polite_prefixes(mut s: &str) -> &str {
    loop {
        s = trim_edge_punct(s);
        let mut changed = false;
        for prefix in [
            "小牛",
            "傻妞",
            "请帮我",
            "麻烦帮我",
            "帮我",
            "请你",
            "麻烦",
            "请",
        ] {
            if let Some(rest) = s.strip_prefix(prefix) {
                let rest_trimmed = trim_edge_punct(rest);
                if !rest_trimmed.is_empty() {
                    s = rest_trimmed;
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            return s;
        }
    }
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let mut s_chars = s.char_indices();
    for pc in prefix.chars() {
        let (_, sc) = s_chars.next()?;
        if sc.to_ascii_lowercase() != pc.to_ascii_lowercase() {
            return None;
        }
    }
    match s_chars.next() {
        Some((idx, _)) => Some(&s[idx..]),
        None => Some(""),
    }
}

fn strip_matching_quotes(raw: &str) -> &str {
    let t = raw.trim();
    if t.chars().count() >= 2
        && ((t.starts_with('"') && t.ends_with('"'))
            || (t.starts_with('\'') && t.ends_with('\''))
            || (t.starts_with('“') && t.ends_with('”'))
            || (t.starts_with('`') && t.ends_with('`')))
    {
        let first_len = t.chars().next().map_or(0, char::len_utf8);
        let last_len = t.chars().last().map_or(0, char::len_utf8);
        return &t[first_len..t.len() - last_len];
    }
    t
}

fn escape_dsl_quotes(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Checks if every non-empty line in `text` parses cleanly as Astmora Live DSL (`click`, `circle`, `open "..."`, etc.).
pub fn is_pure_dsl_input(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut saw_cmd = false;
    for raw_line in trimmed.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        match parse_dsl_line(line) {
            Ok(Some(_)) => saw_cmd = true,
            _ => return false,
        }
    }
    saw_cmd
}

fn build_device_aliases(
    dev: &OnlineControlDevice,
    all: &[OnlineControlDevice],
) -> Vec<String> {
    let mut out: Vec<String> = vec![dev.id.clone(), dev.node_id.clone(), dev.name.clone()];
    let lower_name = dev.name.to_ascii_lowercase();

    if lower_name.contains("workstation") {
        out.extend(["workstation".into(), "104".into(), "工作站".into()]);
    }
    if lower_name.contains("home-server") || lower_name == "home" {
        out.extend([
            "home-server".into(),
            "homeserver".into(),
            "110".into(),
            "家里服务器".into(),
            "家庭服务器".into(),
            "主服务器".into(),
        ]);
    }
    if lower_name.contains("xiaomi") || lower_name.contains("2206122sc") {
        out.extend([
            "小米手机".into(),
            "小米".into(),
            "xiaomi".into(),
            "2206122sc".into(),
        ]);
    }
    if lower_name.contains("oppo") || lower_name.contains("pku110") {
        out.extend(["oppo手机".into(), "oppo".into(), "pku110".into()]);
    }

    let win_count = all
        .iter()
        .filter(|d| d.online && d.host_platform.eq_ignore_ascii_case("windows"))
        .count();
    if dev.host_platform.eq_ignore_ascii_case("windows") && win_count == 1 {
        out.extend(["windows电脑".into(), "windows".into(), "win电脑".into()]);
    }

    let phone_count = all.iter().filter(|d| d.online && d.is_phone()).count();
    if dev.is_phone() && phone_count == 1 {
        out.extend(["手机".into(), "安卓手机".into()]);
    }

    for token in dev.name.split(|c: char| c.is_whitespace()) {
        let t = token.trim();
        if t.chars().count() >= 3 {
            let t_lower = t.to_ascii_lowercase();
            let dup = all
                .iter()
                .filter(|other| other.id != dev.id)
                .any(|other| other.name.to_ascii_lowercase().contains(&t_lower));
            if !dup {
                out.push(t.to_owned());
            }
        }
    }

    out.retain(|s| !s.trim().is_empty());
    out
}

fn is_valid_device_boundary(rest: &str) -> bool {
    let trimmed = rest.trim_start();
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        return true;
    }
    let Some(first) = trimmed.chars().next() else {
        return true;
    };
    !first.is_ascii_alphanumeric()
}

fn strip_device_suffix_particle(rest: &str) -> String {
    let mut cur = trim_edge_punct(rest);
    for suffix in [
        "这台电脑上",
        "那台电脑上",
        "这台手机上",
        "那台手机上",
        "这台设备上",
        "那台设备上",
        "电脑上",
        "手机上",
        "设备上",
        "上面",
        "里面",
        "这里",
        "那里",
        "上的",
        "上",
        "里",
        "中",
        "的",
    ] {
        if let Some(after) = cur.strip_prefix(suffix) {
            cur = trim_edge_punct(after);
            break;
        }
    }
    cur.to_owned()
}

/// Resolves an online device mentioned explicitly via prefix ("在 workstation 上...", "切到小米手机...").
/// Returns `(matched_device, remaining_command_text)` when matched.
pub fn extract_cross_device_target(
    raw: &str,
    online_devices: &[OnlineControlDevice],
) -> Option<(OnlineControlDevice, String)> {
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() || online_devices.is_empty() {
        return None;
    }

    let mut candidates: Vec<(usize, OnlineControlDevice, String)> = Vec::new();
    for lead in [
        "帮我在",
        "请帮我在",
        "帮我用",
        "帮我让",
        "请切换到",
        "请切到",
        "切换到",
        "切到",
        "控制",
        "操控",
        "操作",
        "在",
        "用",
        "让",
        "把",
        "",
    ] {
        let after_lead = if lead.is_empty() {
            clean
        } else if let Some(r) = clean.strip_prefix(lead) {
            trim_edge_punct(r)
        } else {
            continue;
        };
        if after_lead.is_empty() {
            continue;
        }

        for dev in online_devices {
            for alias in build_device_aliases(dev, online_devices) {
                if let Some(rest) = strip_prefix_ci(after_lead, &alias) {
                    if !is_valid_device_boundary(rest) {
                        continue;
                    }
                    let stripped = strip_device_suffix_particle(rest);
                    let rest_trimmed = rest.trim_start();
                    let has_loc_particle = lead.is_empty()
                        && (rest_trimmed.starts_with('上')
                            || rest_trimmed.starts_with("电脑上")
                            || rest_trimmed.starts_with("手机上")
                            || rest_trimmed.starts_with("设备上"));
                    if lead.is_empty() && !has_loc_particle && !stripped.is_empty() {
                        continue;
                    }
                    // Skip bare "在" unless followed by location particle or clear command
                    if lead == "在" && stripped.is_empty() && !rest_trimmed.starts_with('上') {
                        continue;
                    }
                    candidates.push((alias.chars().count(), dev.clone(), stripped));
                }
            }
        }
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.into_iter().next().map(|(_, d, cmd)| (d, cmd))
}

fn is_ascii_word_boundary(s: &str, byte_start: usize, byte_end: usize) -> bool {
    let left_ok = s[..byte_start]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_ascii_alphanumeric());
    let right_ok = s[byte_end..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_ascii_alphanumeric());
    left_ok && right_ok
}

fn contains_alias_for_multi_device(text_lower: &str, alias_lower: &str) -> bool {
    if alias_lower.is_empty() {
        return false;
    }
    // Purely numeric shorthand ("104", "110") is too ambiguous inside arbitrary utterances
    // (prices, counts, ports) unless anchored like "在104上" / "到104上".
    if alias_lower.chars().all(|c| c.is_ascii_digit()) {
        for lead in ["在", "到", "给", "从", "把", "和", "跟", "与"] {
            for tail in ["上", "里", "电脑", "主机", "服务器"] {
                let pat = format!("{lead}{alias_lower}{tail}");
                if text_lower.contains(&pat) {
                    return true;
                }
                let pat_sp = format!("{lead} {alias_lower} {tail}");
                if text_lower.contains(&pat_sp) {
                    return true;
                }
            }
        }
        return false;
    }
    // Avoid generic single-type words when counting distinct named devices.
    if matches!(alias_lower, "手机" | "安卓手机" | "电脑" | "主机") {
        return false;
    }

    let is_ascii = alias_lower.is_ascii();
    let mut offset = 0usize;
    while let Some(pos) = text_lower[offset..].find(alias_lower) {
        let start = offset + pos;
        let end = start + alias_lower.len();
        let boundary_ok = !is_ascii || is_ascii_word_boundary(text_lower, start, end);
        if boundary_ok {
            // Do not treat "小米空调 / 小米风扇 / 小米电视" as the Xiaomi phone.
            if alias_lower == "小米" {
                let tail = &text_lower[end..];
                const MI_APPLIANCES: &[&str] = &[
                    "风扇", "电扇", "空调", "电视", "音箱", "扫地", "净水", "净化", "台灯",
                    "插座", "加湿", "窗帘", "手环", "手表", "路由器", "体重秤", "汽车", "su7",
                ];
                if MI_APPLIANCES.iter().any(|ap| tail.starts_with(ap)) {
                    offset = end;
                    continue;
                }
            }
            return true;
        }
        offset = end;
    }
    false
}

/// Static heuristic for utterances expressing cross-device data transfer, handoff, or
/// multi-device coordination ("把手机上的照片发到电脑上", "把这个网页传到手机",
/// "两台电脑同时跑测试"). Never triggers on single-device WeChat messaging or virtual screens.
pub fn looks_like_multi_device_transfer(raw: &str) -> bool {
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() || is_pure_dsl_input(clean) {
        return false;
    }
    let lower = clean.to_ascii_lowercase();

    const EXPLICIT_MULTI_DEVICE_PHRASES: &[&str] = &[
        "跨设备",
        "多设备",
        "多台设备",
        "两台设备",
        "两台电脑",
        "所有设备",
        "全部设备",
        "每台设备",
        "传到手机",
        "传给手机",
        "发到手机",
        "发给手机",
        "发送到手机",
        "发到我手机",
        "同步到手机",
        "投到手机",
        "投屏到手机",
        "传到电脑",
        "传给电脑",
        "发到电脑",
        "发给电脑",
        "发送到电脑",
        "发到我电脑",
        "同步到电脑",
        "投到电脑",
        "传到另一台",
        "发到另一台",
        "同步到另一台",
        "切到另一台",
        "发到那边",
        "传到那边",
        "同步到那边",
        "传回电脑",
        "传回手机",
        "发回电脑",
        "发回手机",
        "同步剪贴板",
        "剪贴板同步",
    ];
    if EXPLICIT_MULTI_DEVICE_PHRASES
        .iter()
        .any(|kw| lower.contains(kw))
    {
        return true;
    }

    // Cross-type pair: mentions BOTH a phone and a computer/server in the same sentence
    // alongside a transfer/sync/coordination verb.
    let mentions_phone = ["手机", "小米手机", "oppo手机", "安卓手机", "iphone"]
        .iter()
        .any(|kw| lower.contains(kw));
    let mentions_computer = [
        "电脑",
        "台式机",
        "笔记本",
        "工作站",
        "主机",
        "服务器",
        "workstation",
        "work-m",
        "home-server",
    ]
    .iter()
    .any(|kw| lower.contains(kw));
    if mentions_phone && mentions_computer {
        const COORD_VERBS: &[&str] = &[
            "传", "发到", "发给", "发送", "同步", "接力", "复制", "粘贴", "填到", "填进",
            "导出", "拉到", "拉取", "一起", "同时", "配合", "协同", "接着看", "继续看",
            "拿", "取", "导入",
        ];
        if COORD_VERBS.iter().any(|v| lower.contains(v)) {
            return true;
        }
    }

    false
}

/// Dynamic multi-device collaboration classifier combining static cross-device transfer cues
/// with live `online_devices` alias matching.
///
/// Returns `true` when the utterance should bypass single-device `live_smart` and instead be
/// orchestrated by `intelligence-hub` (which can chain `device_control`, `mesh_agent`, and
/// cross-device transfer across multiple nodes).
pub fn is_multi_device_collab_utterance(
    raw: &str,
    online_devices: &[OnlineControlDevice],
) -> bool {
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() || is_pure_dsl_input(clean) {
        return false;
    }
    if looks_like_multi_device_transfer(clean) {
        return true;
    }
    if online_devices.is_empty() {
        return false;
    }

    let lower = clean.to_ascii_lowercase();
    let mut matched_ids: Vec<&str> = Vec::new();
    let mut matched_aliases: Vec<String> = Vec::new();
    for dev in online_devices {
        let mut dev_hit = false;
        for alias in build_device_aliases(dev, online_devices) {
            let alias_lower = alias.trim().to_ascii_lowercase();
            if contains_alias_for_multi_device(&lower, &alias_lower) {
                dev_hit = true;
                matched_aliases.push(alias_lower);
            }
        }
        if dev_hit && !matched_ids.contains(&dev.id.as_str()) {
            matched_ids.push(dev.id.as_str());
        }
    }

    // Mentioning >= 2 distinct online devices in one sentence always needs multi-device orchestration.
    if matched_ids.len() >= 2 {
        return true;
    }

    // Even when only 1 target device is explicitly named, a transfer verb directly targeting
    // that device ("把当前这个网页发到 workstation", "把截图传给 WORK-M") implies origin -> target.
    if matched_ids.len() == 1 {
        const TRANSFER_PREFIXES: &[&str] = &[
            "传到", "传给", "发到", "发给", "发送到", "同步到", "复制到", "投到", "投送到",
        ];
        for alias in &matched_aliases {
            for pref in TRANSFER_PREFIXES {
                if lower.contains(&format!("{pref}{alias}"))
                    || lower.contains(&format!("{pref} {alias}"))
                {
                    return true;
                }
            }
        }
    }

    false
}

fn match_device_from_llm_hint(
    hint: &str,
    online_devices: &[OnlineControlDevice],
) -> Option<OnlineControlDevice> {
    let trimmed = hint.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(exact) = online_devices
        .iter()
        .find(|d| d.id == trimmed || d.node_id == trimmed || d.name.eq_ignore_ascii_case(trimmed))
    {
        return Some(exact.clone());
    }
    for dev in online_devices {
        if build_device_aliases(dev, online_devices)
            .into_iter()
            .any(|a| a.eq_ignore_ascii_case(&lower))
        {
            return Some(dev.clone());
        }
    }
    let partial: Vec<&OnlineControlDevice> = online_devices
        .iter()
        .filter(|d| d.name.to_ascii_lowercase().contains(&lower))
        .collect();
    (partial.len() == 1).then(|| partial[0].clone())
}

fn has_screen_action_verb(s: &str) -> bool {
    if is_smart_home_device_utterance(s) {
        return false;
    }
    if s.starts_with('点') || s.starts_with('按') || s.starts_with('填') {
        return true;
    }
    const ACTION_KEYWORDS: &[&str] = &[
        "点击", "点一下", "点开", "点选", "点进", "双击", "右键", "拖动", "拖拽", "输入",
        "打字", "按下", "快捷键", "关闭窗口", "关掉窗口", "最小化", "最大化", "切到", "切换窗口",
        "切换标签", "截图", "画个圈", "画圈", "圈出", "标注", "帮我点", "帮我按", "帮我填",
        "右上角", "左上角", "右下角", "左下角", "按钮", "滚动", "翻页", "向下滚", "向上滚",
        "向下滑", "向上滑", "往下滑", "往左滑", "往右滑", "多任务", "打开", "启动",
        "急停", "播放", "放歌", "暂停", "切歌", "下一首", "上一首",
    ];
    ACTION_KEYWORDS.iter().any(|kw| s.contains(kw))
}

/// Filters pure mic-check noise or dismissed filler phrases ("有有有，没事", "嗯嗯", "算了", "喂呀，喂呀。自己").
pub fn is_noise_or_dismissive_filler(raw: &str) -> bool {
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() {
        return true;
    }
    if has_screen_action_verb(clean)
        || is_resume_agent_command(clean)
        || match_presence_ping_reply(clean).is_some()
    {
        return false;
    }
    let compact: String = clean
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '.' | '。' | '!' | '！' | '?' | '？' | ',' | '，' | '、' | ';' | '；' | ':' | '：'
                )
        })
        .collect();
    if compact.is_empty() {
        return true;
    }
    if compact.chars().count() <= 1 && compact != "停" {
        return true;
    }
    if compact.contains("没事") || compact.contains("算了") || compact.contains("不用了") {
        return true;
    }
    let mut rem = compact.clone();
    for token in [
        "没什么", "好的", "好吧", "行吧", "测试", "试试", "喂喂", "喂呀", "喂啊", "哈哈", "行了",
    ] {
        rem = rem.replace(token, "");
    }
    if rem.chars().all(|c| {
        matches!(
            c,
            '有' | '啊' | '嗯' | '哦' | '呃' | '额' | '喂' | '哈' | '吧' | '呢' | '呀' | '嘛' | '了' | '啦' | '好' | '行' | '咦'
        )
    }) {
        return true;
    }
    // Mic-check prefix ("喂呀，喂呀" / "喂喂") followed by <=2 stray ASR tail chars with no question/action
    let starts_mic_check = compact.starts_with("喂喂")
        || compact.starts_with("喂呀")
        || compact.starts_with("喂啊")
        || compact.starts_with("测试测试");
    if starts_mic_check && !has_question_or_command_signal(clean) && rem.chars().count() <= 2 {
        return true;
    }
    false
}

fn strip_browser_wrapper(s: &str) -> (&str, bool) {
    let cur = trim_edge_punct(s);
    for prefix in [
        "用浏览器打开并",
        "在浏览器里",
        "在浏览器中",
        "在浏览器上",
        "在浏览器",
        "用浏览器",
        "打开浏览器",
        "浏览器",
    ] {
        if let Some(rest) = cur.strip_prefix(prefix) {
            let rest_trimmed = trim_edge_punct(rest);
            if !rest_trimmed.is_empty() {
                return (rest_trimmed, true);
            }
        }
    }
    (cur, false)
}

fn looks_like_url_or_domain(raw: &str) -> bool {
    let t = raw.trim();
    let lower = t.to_ascii_lowercase();
    if (lower.starts_with("http://") || lower.starts_with("https://"))
        && !t.contains(char::is_whitespace)
    {
        return true;
    }
    if t.contains(char::is_whitespace) || !t.contains('.') {
        return false;
    }
    let host = t.split('/').next().unwrap_or("");
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    let tld = parts.last().copied().unwrap_or("");
    (2..=12).contains(&tld.len()) && tld.chars().all(|c| c.is_ascii_alphabetic())
}

fn match_site_prefix(s: &str) -> Option<(&'static SiteEntry, &str)> {
    for site in KNOWN_SITES {
        for alias in site.aliases {
            if let Some(rest) = strip_prefix_ci(s, alias) {
                let alias_ascii = alias.chars().all(|c| c.is_ascii_alphanumeric());
                if alias_ascii {
                    if let Some(next_ch) = rest.chars().next() {
                        if next_ch.is_ascii_alphanumeric() {
                            continue;
                        }
                    }
                }
                return Some((site, rest));
            }
        }
    }
    None
}

fn try_visual_motor_fast_path(raw: &str, is_phone: bool) -> Option<String> {
    if is_phone {
        return None;
    }
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() {
        return None;
    }
    for prefix in ["用视觉小脑", "视觉小脑", "用视觉", "用小脑", "visual:", "motor:"] {
        if let Some(rest) = strip_prefix_ci(clean, prefix) {
            let trimmed = trim_edge_punct(rest);
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    let lower = clean.to_ascii_lowercase();
    let has_drag_verb = ["拖动", "拖拽", "拉动", "滑到", "拖到", "拉到", "框选", "画框", "裁剪", "scrub", "drag"]
        .iter()
        .any(|k| lower.contains(k));
    let has_visual_target = [
        "滑块", "进度条", "时间轴", "音量条", "亮度条", "曝光", "旋钮", "画布", "裁剪", "框选",
        "slider", "timeline", "canvas", "crop", "scrubber", "knob",
    ]
    .iter()
    .any(|k| lower.contains(k));
    if has_drag_verb && has_visual_target {
        Some(clean.to_owned())
    } else {
        None
    }
}

/// Known app → official web-version fallback for desktop targets without a local client
/// (voice "打开飞书" on a machine without the Feishu desktop app opens feishu.cn instead of
/// failing `open "飞书"` DSL with 「未找到本机应用」).
const APP_TO_WEB_FALLBACK: &[(&[&str], &str, &str)] = &[
    (&["网易云", "网易云音乐"], "https://music.163.com", "网易云"),
    (&["qq音乐", "网易云qq"], "https://y.qq.com", "QQ音乐"),
    (&["飞书"], "https://www.feishu.cn", "飞书"),
    (&["知乎"], "https://www.zhihu.com/explore", "知乎"),
    (&["淘宝"], "https://www.taobao.com", "淘宝"),
    (&["京东"], "https://www.jd.com", "京东"),
    (&["抖音"], "https://www.douyin.com", "抖音"),
    (&["小红书"], "https://www.xiaohongshu.com", "小红书"),
    (&["b站", "bilibili", "哔哩哔哩"], "https://www.bilibili.com", "B站"),
    (&["微博"], "https://weibo.com", "微博"),
    (&["携程"], "https://www.ctrip.com", "携程"),
    (&["豆瓣"], "https://www.douban.com", "豆瓣"),
    (&["爱奇艺"], "https://www.iqiyi.com", "爱奇艺"),
    (&["腾讯视频"], "https://v.qq.com", "腾讯视频"),
];

/// Exact-match (normalized) lookup of an official web fallback for an app name.
fn find_app_web_fallback(name: &str) -> Option<(&'static str, &'static str)> {
    let lowered = name.trim().to_ascii_lowercase();
    let normalized = trim_edge_punct(lowered.as_str());
    if normalized.is_empty() {
        return None;
    }
    APP_TO_WEB_FALLBACK
        .iter()
        .find(|(aliases, _, _)| {
            aliases
                .iter()
                .any(|a| trim_edge_punct(a.trim().to_ascii_lowercase().as_str()) == normalized)
        })
        .map(|(_, url, display)| (*url, *display))
}

fn strip_trailing_modal_particles(raw: &str) -> &str {
    let mut cur = trim_edge_punct(raw);
    loop {
        let before = cur;
        for suffix in [
            "可以吗", "好不好", "行不行", "行吗", "好吗", "一下", "谢谢", "下",
            "吧", "呀", "啊", "呢", "哦", "哈", "呐", "嘛", "呗", "啦",
        ] {
            if let Some(stem) = cur.strip_suffix(suffix) {
                let stem_clean = trim_edge_punct(stem);
                // Protect real app/site names like "贴吧" / "百度贴吧" from having "吧" stripped.
                if suffix == "吧" && stem_clean.ends_with('贴') {
                    continue;
                }
                if !stem_clean.is_empty() && stem_clean.chars().count() >= 2 {
                    cur = stem_clean;
                    break;
                }
            }
        }
        if cur == before {
            break;
        }
    }
    cur
}

fn live_dsl_open_error_hint(res: &Value, app_name: &str) -> Option<String> {
    if res.get("ok").and_then(Value::as_bool) == Some(false) {
        let err = res
            .get("error")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("未找到该应用或启动失败");
        return Some(format!("打开 {app_name} 失败：{err}"));
    }
    if let Some(steps) = res.get("steps").and_then(Value::as_array) {
        for step in steps {
            if step.get("ok").and_then(Value::as_bool) == Some(false) {
                let err = step
                    .get("error")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("未找到该应用或启动失败");
                return Some(format!("打开 {app_name} 失败：{err}"));
            }
        }
    }
    None
}

fn try_pure_site_or_url_open(raw: &str, is_phone: bool) -> Option<(String, String)> {
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() || clean.contains('\n') {
        return None;
    }
    let (after_browser, had_browser_wrapper) = strip_browser_wrapper(clean);
    let mut after_open_verb = after_browser;
    let mut had_open_verb = false;
    for verb in ["打开", "启动", "访问", "进入", "去", "上"] {
        if let Some(rest) = after_browser.strip_prefix(verb) {
            let trimmed = strip_trailing_modal_particles(rest);
            if !trimmed.is_empty() {
                after_open_verb = trimmed;
                had_open_verb = true;
                break;
            }
        }
    }

    if is_phone && !had_browser_wrapper {
        let lower_target = strip_matching_quotes(after_open_verb).to_ascii_lowercase();
        if KNOWN_PHONE_APPS.iter().any(|app| *app == lower_target) {
            return None;
        }
    }

    if let Some((site, rest_after_site)) = match_site_prefix(after_open_verb) {
        let rest_clean = trim_edge_punct(rest_after_site);
        if rest_clean.is_empty() && (had_open_verb || had_browser_wrapper) {
            return Some((
                site.home_url.to_owned(),
                format!("已为你打开{}", site.display_name),
            ));
        }
    }

    let url_candidate = strip_matching_quotes(after_open_verb);
    if looks_like_url_or_domain(url_candidate) {
        let url = if url_candidate.to_ascii_lowercase().starts_with("http://")
            || url_candidate.to_ascii_lowercase().starts_with("https://")
        {
            url_candidate.to_owned()
        } else {
            format!("https://{url_candidate}")
        };
        return Some((url, "已为你打开网页".to_owned()));
    }
    None
}

fn try_pure_single_app_open(raw: &str, is_phone: bool) -> Option<String> {
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() || clean.contains('\n') {
        return None;
    }
    let list = if is_phone {
        KNOWN_PHONE_APPS
    } else {
        KNOWN_DESKTOP_APPS
    };
    for verb in ["切回到", "切换到", "切回", "回到", "打开", "启动"] {
        if let Some(rest) = clean.strip_prefix(verb) {
            let raw_target = strip_matching_quotes(trim_edge_punct(rest));
            if raw_target.is_empty() {
                return None;
            }
            let raw_lower = raw_target.to_ascii_lowercase();
            if list.iter().any(|app| *app == raw_lower) {
                return Some(raw_target.to_owned());
            }
            let target = strip_matching_quotes(strip_trailing_modal_particles(raw_target));
            if target.is_empty() {
                return None;
            }
            let lower_target = target.to_ascii_lowercase();
            if list.iter().any(|app| *app == lower_target) {
                return Some(target.to_owned());
            }
            // Allow single short app name with no punctuation or extra action clauses
            // (so "打开微信，登录" is NOT greedily collapsed into open "微信，登录"!)
            let has_punct_clause = target.chars().any(|c| {
                matches!(
                    c,
                    ',' | '，' | '。' | '、' | ';' | '；' | ':' | '：' | '!' | '！' | '?' | '？'
                )
            });
            let has_clause = has_punct_clause
                || [
                    "给", "搜", "查", "发", "点", "并", "然后", "再", "看看", "看下", "帮", "的",
                    "登录", "登陆", "扫码", "退出", "关闭", "顺便", "去", "消息", "聊天",
                ]
                .iter()
                .any(|kw| target.contains(kw))
                || target.split_whitespace().count() > 2
                || target.chars().count() > 12;
            if !has_clause && !looks_like_url_or_domain(target) {
                return Some(target.to_owned());
            }
        }
    }
    None
}

/// Extracts a known application name from a compound command like "打开微信，登录" or
/// "打开飞书发消息" so `DeviceAction` can pre-launch the app inside the isolated desktop before
/// the visual planner runs Round 1 (eliminating empty-screen hallucination).
fn extract_leading_app_to_launch(raw: &str, is_phone: bool) -> Option<String> {
    let clean = strip_polite_prefixes(raw);
    if clean.is_empty() || clean.contains('\n') {
        return None;
    }
    let list = if is_phone {
        KNOWN_PHONE_APPS
    } else {
        KNOWN_DESKTOP_APPS
    };
    let mut sorted: Vec<&str> = list.to_vec();
    sorted.sort_by(|a, b| b.len().cmp(&a.len()));

    for verb in ["切回到", "切换到", "切回", "切到", "回到", "打开", "启动", "去", "在"] {
        if let Some(rest) = clean.strip_prefix(verb) {
            let trimmed = strip_matching_quotes(trim_edge_punct(rest));
            let lower = trimmed.to_ascii_lowercase();
            for app in &sorted {
                if lower.starts_with(app) {
                    return Some((*app).to_owned());
                }
            }
        }
    }
    None
}

enum FastInstantKind {
    LiveDsl(String, Option<String>),
    BrowserNav(String),
    BrowserScroll(&'static str),
    BrowserNewTab,
    BrowserCloseTab,
}

fn match_deterministic_instant(raw: &str, is_phone: bool) -> Option<FastInstantKind> {
    let collapsed = collapse_repeated_short_phrase(raw);
    let clean = collapsed.as_str();
    if clean.is_empty() || clean.contains('\n') {
        return None;
    }
    let lower = clean.to_ascii_lowercase();

    if clean == "画引导圈" {
        return Some(FastInstantKind::LiveDsl(
            "circle 640 360 48 \"看这里\"".to_owned(),
            Some("已在屏幕画引导圈".to_owned()),
        ));
    }

    if is_phone {
        if matches!(lower.as_str(), "返回" | "后退" | "返回上一页" | "go back") {
            return Some(FastInstantKind::LiveDsl(
                "key back".to_owned(),
                Some("已返回上一页".to_owned()),
            ));
        }
        if matches!(lower.as_str(), "主页" | "回主页" | "返回桌面" | "回桌面" | "home") {
            return Some(FastInstantKind::LiveDsl(
                "key home".to_owned(),
                Some("已回到手机桌面".to_owned()),
            ));
        }
        if matches!(lower.as_str(), "多任务" | "最近任务" | "recents") {
            return Some(FastInstantKind::LiveDsl(
                "key recents".to_owned(),
                Some("已打开多任务视图".to_owned()),
            ));
        }
    }

    if matches!(
        lower.as_str(),
        "复制" | "copy"
    ) && !is_phone
    {
        return Some(FastInstantKind::LiveDsl("key ctrl+c".to_owned(), Some("已复制".to_owned())));
    }
    if matches!(lower.as_str(), "粘贴" | "paste") && !is_phone {
        return Some(FastInstantKind::LiveDsl("key ctrl+v".to_owned(), Some("已粘贴".to_owned())));
    }
    if matches!(lower.as_str(), "全选" | "select all") && !is_phone {
        return Some(FastInstantKind::LiveDsl("key ctrl+a".to_owned(), Some("已全选".to_owned())));
    }
    if matches!(lower.as_str(), "撤销" | "撤回" | "undo") && !is_phone {
        return Some(FastInstantKind::LiveDsl("key ctrl+z".to_owned(), Some("已撤销".to_owned())));
    }
    if matches!(lower.as_str(), "保存" | "save") && !is_phone {
        return Some(FastInstantKind::LiveDsl("key ctrl+s".to_owned(), Some("已保存".to_owned())));
    }

    if matches!(
        lower.as_str(),
        "关闭标签页" | "关掉标签页" | "关闭当前标签" | "关闭当前标签页" | "关闭这个网页" | "关掉网页"
    ) && !is_phone
    {
        return Some(FastInstantKind::BrowserCloseTab);
    }
    if matches!(
        lower.as_str(),
        "新开标签页" | "新建标签页" | "新建标签" | "new tab"
    ) && !is_phone
    {
        return Some(FastInstantKind::BrowserNewTab);
    }
    if matches!(lower.as_str(), "前进" | "下一页" | "forward") && !is_phone {
        return Some(FastInstantKind::BrowserNav("forward".to_owned()));
    }
    if matches!(lower.as_str(), "后退" | "返回上一页" | "返回" | "go back") {
        if !is_phone {
            return Some(FastInstantKind::BrowserNav("back".to_owned()));
        }
    }
    if matches!(
        lower.as_str(),
        "刷新" | "刷新页面" | "刷新网页" | "reload" | "refresh"
    ) {
        if !is_phone {
            return Some(FastInstantKind::BrowserNav("reload".to_owned()));
        }
        return Some(FastInstantKind::LiveDsl("刷新".to_owned(), None));
    }

    if matches!(
        lower.as_str(),
        "向下滚" | "往下滚" | "往下翻" | "向下翻" | "往下滑" | "向下滑" | "scroll down"
    ) {
        return Some(FastInstantKind::BrowserScroll("down"));
    }
    if matches!(
        lower.as_str(),
        "向上滚" | "往上滚" | "往上翻" | "向上翻" | "往上滑" | "向上滑" | "scroll up"
    ) {
        return Some(FastInstantKind::BrowserScroll("up"));
    }

    if matches!(
        lower.as_str(),
        "切到隔离屏"
            | "切换隔离屏"
            | "用隔离屏"
            | "隔离屏"
            | "隔离屏模式"
            | "后台模式"
            | "background"
            | "background mode"
    ) {
        return Some(FastInstantKind::LiveDsl(
            "background".to_owned(),
            Some("已切到隔离屏（多智能体常驻复用，不抢主屏鼠标）".to_owned()),
        ));
    }
    if matches!(
        lower.as_str(),
        "切到主屏"
            | "切到主屏幕"
            | "切换主屏"
            | "用主屏"
            | "用主屏幕"
            | "主屏模式"
            | "主屏幕模式"
            | "接管模式"
            | "drive"
            | "drive mode"
    ) {
        return Some(FastInstantKind::LiveDsl(
            "drive".to_owned(),
            Some("已切到主屏幕模式".to_owned()),
        ));
    }

    if matches!(
        lower.as_str(),
        "stop"
            | "emergency stop"
            | "halt"
            | "停止"
            | "急停"
            | "停下"
            | "clear"
            | "clear overlay"
            | "clear drawings"
            | "清除标注"
            | "清空标注"
            | "guide"
            | "guide mode"
            | "引导模式"
            | "教学模式"
            | "dry run"
            | "dry-run"
            | "dryrun"
            | "dry run mode"
            | "演练模式"
            | "again"
            | "再来一次"
            | "再一次"
            | "a little more"
            | "more"
            | "再多一点"
            | "再滚一点"
            | "再来一点"
            | "next tab"
            | "下一个标签"
            | "下一标签页"
            | "previous tab"
            | "prev tab"
            | "上一个标签"
            | "上一标签页"
            | "zoom in"
            | "放大"
            | "zoom out"
            | "缩小"
            | "enter"
            | "return"
            | "回车"
            | "escape"
            | "esc"
            | "click"
            | "点击"
            | "double click"
            | "双击"
            | "right click"
            | "右键"
    ) || clean.starts_with("向下滚")
        || clean.starts_with("往下滚")
        || clean.starts_with("往下翻")
        || clean.starts_with("向下翻")
        || clean.starts_with("向上滚")
        || clean.starts_with("往上滚")
        || clean.starts_with("往上翻")
        || clean.starts_with("向上翻")
        || clean.starts_with("向左滑")
        || clean.starts_with("往左滑")
        || clean.starts_with("向右滑")
        || clean.starts_with("往右滑")
        || lower.starts_with("scroll ")
    {
        return Some(FastInstantKind::LiveDsl(clean.to_owned(), None));
    }

    None
}

fn extract_reply_from_value(val: &Value, fallback: &str) -> String {
    for key in ["reply", "summary", "message", "say", "done"] {
        if let Some(s) = val.get(key).and_then(Value::as_str) {
            let t = s.trim();
            if !t.is_empty() {
                return t.to_owned();
            }
        }
    }
    if let Some(steps) = val.get("steps").and_then(Value::as_array) {
        for step in steps.iter().rev() {
            let detail = step.get("detail").unwrap_or(step);
            for key in ["done", "say"] {
                if let Some(s) = detail.get(key).and_then(Value::as_str) {
                    let t = s.trim();
                    if !t.is_empty() {
                        return t.to_owned();
                    }
                }
            }
            if let Some(lbl) = detail
                .get("overlay")
                .and_then(|o| o.get("label"))
                .and_then(Value::as_str)
            {
                let t = lbl.trim();
                if !t.is_empty() {
                    return t.to_owned();
                }
            }
        }
        if !steps.is_empty() {
            if let Some(app) = steps[0]
                .get("result")
                .and_then(|r| r.get("app").or_else(|| r.get("resolved")))
                .and_then(Value::as_str)
            {
                return format!("已打开 {app}");
            }
        }
    }
    fallback.to_owned()
}

fn attach_target_meta(
    mut val: Value,
    target: &OnlineControlDevice,
    target_switched: bool,
    reply_override: Option<&str>,
) -> Value {
    let fallback = reply_override.unwrap_or("已执行");
    let reply = extract_reply_from_value(&val, fallback);
    if !val.is_object() {
        val = json!({ "ok": true, "raw": val });
    }
    if let Some(obj) = val.as_object_mut() {
        obj.entry("ok".to_owned()).or_insert_with(|| json!(true));
        obj.insert("target_device_id".to_owned(), json!(target.id));
        obj.insert("target_device_name".to_owned(), json!(target.name));
        obj.insert("target_is_phone".to_owned(), json!(target.is_phone()));
        obj.insert("target_switched".to_owned(), json!(target_switched));
        obj.insert("reply".to_owned(), json!(reply));
    }
    val
}

fn inject_display_param(mut params: Value, display: Option<&str>) -> Value {
    if let Some(disp) = display.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(obj) = params.as_object_mut() {
            if !obj.contains_key("display") {
                obj.insert("display".to_owned(), Value::String(disp.to_owned()));
            }
        }
    }
    params
}

fn inject_display_param_for_action(act: &str, params: Value, display: Option<&str>) -> Value {
    if act.starts_with("desktop.")
        || act == "control.live_dsl"
        || act == "browser.cdp"
        || act == "screen.capture"
        || act == "input.action"
        || act.starts_with("clipboard.")
    {
        inject_display_param(params, display)
    } else {
        params
    }
}

async fn resolve_virtual_screen_context(
    provider: &DeviceControlToolProvider,
    target: &OnlineControlDevice,
    mode: ControlMode,
    requested_display: Option<&str>,
    display_id: i32,
) -> (Option<String>, i32, bool) {
    let req_disp = requested_display
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let want_virtual = mode == ControlMode::Background
        || req_disp
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case("@virtual"));
    if !want_virtual {
        return (req_disp, display_id, false);
    }

    match provider
        .invoke_rpc_for_device_id(
            &target.id,
            "virtual.ensure",
            json!({ "width": 1920, "height": 1080 }),
            Some(8_000),
        )
        .await
    {
        Ok(v) => {
            let active = v.get("active").and_then(Value::as_bool).unwrap_or(false);
            DeviceTakeoverArbiter::global().set_virtual_screen_active(&target.id, active);
            if target.is_phone() {
                let did = v
                    .get("displayId")
                    .or_else(|| v.get("display_id"))
                    .and_then(Value::as_i64)
                    .map(|n| n as i32)
                    .filter(|&n| n > 0)
                    .unwrap_or(display_id);
                (req_disp, did, true)
            } else if active {
                let eff_disp = v
                    .get("display")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or(req_disp)
                    .or_else(|| Some("@virtual".to_owned()));
                (eff_disp, display_id, true)
            } else {
                (req_disp, display_id, true)
            }
        }
        Err(_) => (req_disp, display_id, true),
    }
}

async fn invoke_live_dsl(
    provider: &DeviceControlToolProvider,
    target_id: &str,
    dsl_text: &str,
    display_id: i32,
    display: Option<&str>,
    pointer: Option<(f64, f64)>,
    allow_confirm: bool,
) -> Result<Value, String> {
    let payload = inject_display_param(
        json!({
            "text": dsl_text,
            "display_id": display_id,
            "x": pointer.map(|p| p.0),
            "y": pointer.map(|p| p.1),
            "allow_confirm": allow_confirm,
        }),
        display,
    );
    provider
        .invoke_rpc_for_device_id(target_id, "control.live_dsl", payload, None)
        .await
}

#[allow(clippy::too_many_arguments)]
async fn open_url_desktop_with_fallback(
    provider: &DeviceControlToolProvider,
    target: &OnlineControlDevice,
    url: &str,
    display_id: i32,
    virtual_mode: bool,
    display: Option<&str>,
    allow_confirm: bool,
) -> Result<Value, String> {
    let mode = DeviceTakeoverArbiter::global()
        .snapshot(&target.id)
        .control_mode;
    if !target.is_phone() && matches!(mode, ControlMode::Background | ControlMode::Drive) {
        let mut cdp_params = json!({ "op": "open", "url": url });
        if virtual_mode {
            if let Some(obj) = cdp_params.as_object_mut() {
                obj.insert("background".to_owned(), Value::Bool(true));
            }
        }
        cdp_params = inject_display_param(cdp_params, display);
        match provider
            .invoke_rpc_for_device_id(&target.id, "browser.cdp", cdp_params, Some(10_000))
            .await
        {
            Ok(res) => return Ok(res),
            Err(err)
                if err.contains("unsupported control action")
                    || err.contains("暂不支持")
                    || err.contains("无法启动可见浏览器")
                    || err.contains("CDP 端口未就绪") => {}
            Err(err) => return Err(err),
        }
    }
    let dsl = format!("open \"{}\"", escape_dsl_quotes(url));
    invoke_live_dsl(
        provider,
        &target.id,
        &dsl,
        display_id,
        display,
        None,
        allow_confirm,
    )
    .await
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WindowShuttleIntent {
    app: String,
    target: &'static str, // "virtual" or "main"
    remainder: Option<String>,
}

/// Parses natural Chinese/English desktop window shuttling requests such as:
/// - "把微信甩进虚拟屏" -> app="微信", target="virtual", remainder=None
/// - "把微信甩进虚拟屏，帮我看下某某发了什么消息" -> app="微信", target="virtual", remainder=Some("帮我看下某某发了什么消息")
/// - "把微信拉回主屏" -> app="微信", target="main", remainder=None
fn parse_window_shuttle_intent(raw: &str) -> Option<WindowShuttleIntent> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    const VIRTUAL_VERBS: &[&str] = &[
        "甩进虚拟屏",
        "甩到虚拟屏",
        "丢进虚拟屏",
        "丢到虚拟屏",
        "移进虚拟屏",
        "移到虚拟屏",
        "移动到虚拟屏",
        "挪进虚拟屏",
        "挪到虚拟屏",
        "放进虚拟屏",
        "放到虚拟屏",
        "送进虚拟屏",
        "送到虚拟屏",
        "切进虚拟屏",
        "切到虚拟屏",
        "转到虚拟屏",
        "甩进虚拟显示器",
        "移到虚拟显示器",
        "甩进副屏",
    ];
    const MAIN_VERBS: &[&str] = &[
        "拉回主屏",
        "移回主屏",
        "挪回主屏",
        "切回主屏",
        "放回主屏",
        "拿回主屏",
        "回到主屏",
        "拉到主屏",
        "移回物理屏",
        "拉回物理屏",
    ];

    let mut matched: Option<(usize, usize, &'static str)> = None;
    for pat in VIRTUAL_VERBS {
        if let Some(pos) = text.find(pat) {
            if matched.is_none_or(|(best, _, _)| pos < best) {
                matched = Some((pos, pat.len(), "virtual"));
            }
        }
    }
    for pat in MAIN_VERBS {
        if let Some(pos) = text.find(pat) {
            if matched.is_none_or(|(best, _, _)| pos < best) {
                matched = Some((pos, pat.len(), "main"));
            }
        }
    }
    let (verb_pos, verb_len, target) = matched?;

    // Extract app name from the prefix before the shuttle verb.
    let prefix = text[..verb_pos].trim();
    let app_raw = prefix
        .rsplit(['，', ',', '。', '；', ';', '、', ' '])
        .next()
        .unwrap_or(prefix)
        .trim();
    let mut app = app_raw;
    for lead in [
        "然后把", "并且把", "请帮我把", "帮我把", "麻烦把", "请把", "先把", "给我把", "然后",
        "并且", "把", "将",
    ] {
        if let Some(rest) = app.strip_prefix(lead) {
            app = rest.trim();
            break;
        }
    }
    for tail in ["窗口", "应用", "客户端", "软件", "给"] {
        if let Some(rest) = app.strip_suffix(tail) {
            app = rest.trim();
        }
    }
    if app.is_empty() || app.chars().count() > 24 {
        return None;
    }

    // Extract any follow-up task after the shuttle verb.
    let suffix = text[verb_pos + verb_len..].trim();
    let mut rem = suffix.trim_start_matches(['，', ',', '。', '；', ';', '、', '!', '！', ' ']);
    for lead in ["然后", "再", "并", "并且", "顺便"] {
        if let Some(rest) = rem.strip_prefix(lead) {
            rem = rest.trim_start_matches(['，', ',', ' ']);
        }
    }
    let remainder = if rem.is_empty() || matches!(rem, "吧" | "一下" | "看看") {
        None
    } else {
        Some(rem.to_owned())
    };

    Some(WindowShuttleIntent {
        app: app.to_owned(),
        target,
        remainder,
    })
}

fn emit_status(
    progress_tx: Option<&mpsc::UnboundedSender<LivePlannerEvent>>,
    phase: &str,
    message: &str,
) {
    if let Some(tx) = progress_tx {
        let _ = tx.send(LivePlannerEvent::Status {
            phase: phase.to_owned(),
            message: message.to_owned(),
        });
    }
}

fn fallback_online_device(device_id: &str) -> OnlineControlDevice {
    OnlineControlDevice {
        id: device_id.to_owned(),
        node_id: device_id.to_owned(),
        name: device_id.to_owned(),
        kind: "desktop".to_owned(),
        host_platform: astmora_control::host_platform().to_owned(),
        is_local: device_id == "local",
        online: true,
    }
}

/// Syncs a completed pet screen/browser/app action into `intelligence-hub/main` out-of-band so
/// Shaniu immediately has continuity for follow-up voice or chat turns.
async fn sync_live_action_to_hub_session(
    runtime: &Runtime,
    target_name: &str,
    user_text: &str,
    route: &str,
    summary: &str,
) {
    let u = user_text.trim();
    let s = summary.trim();
    if u.is_empty() || s.is_empty() {
        return;
    }
    let Ok(session) = runtime.sessions().load_or_create_main(HUB_AGENT_ID).await else {
        return;
    };
    let now = Utc::now();
    let user_content = format!("[桌宠·{target_name}] {u}");
    let assistant_content = format!("[桌宠已执行/{route}] {s}");
    let mut entries = Vec::with_capacity(2);
    if let Ok(seq) = runtime.archive().append(&NewHistoryEntry {
        agent_id: HUB_AGENT_ID,
        session_id: &session.id,
        session_kind: session.kind,
        role: MessageRole::User,
        content: &user_content,
        thinking: None,
        tool_calls: &[],
        tool_call_id: None,
        tool_name: None,
        tool_path: None,
        created_at: now,
    }) {
        entries.push(SessionEntry {
            seq,
            role: MessageRole::User,
            content: user_content,
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        });
    }
    if let Ok(seq) = runtime.archive().append(&NewHistoryEntry {
        agent_id: HUB_AGENT_ID,
        session_id: &session.id,
        session_kind: session.kind,
        role: MessageRole::Assistant,
        content: &assistant_content,
        thinking: None,
        tool_calls: &[],
        tool_call_id: None,
        tool_name: None,
        tool_path: None,
        created_at: now,
    }) {
        entries.push(SessionEntry {
            seq,
            role: MessageRole::Assistant,
            content: assistant_content,
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        });
    }
    if !entries.is_empty() {
        let _ = runtime
            .sessions()
            .append_out_of_band_entries(HUB_AGENT_ID, &session.id, entries)
            .await;
    }
}

/// Runs a conversational turn directly through Shaniu (`intelligence-hub/main`) via `Runtime`,
/// streaming tool progress events and supporting immediate cancellation.
async fn run_hub_chat_turn(
    runtime: &Runtime,
    user_text: &str,
    mut cancel_rx: watch::Receiver<bool>,
    progress_tx: Option<&mpsc::UnboundedSender<LivePlannerEvent>>,
) -> Result<String, String> {
    if *cancel_rx.borrow() {
        return Err("已取消".to_owned());
    }
    let hub_name = runtime
        .agents()
        .get(HUB_AGENT_ID)
        .map(|a| a.display_name().to_owned())
        .unwrap_or_else(|_| "傻妞".to_owned());
    emit_status(progress_tx, "hub_thinking", &format!("💭 {hub_name}思考中…"));

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RuntimeEvent>();
    let message = if user_text.trim_start().starts_with("[语音]") {
        user_text.to_owned()
    } else {
        format!("[语音] {user_text}")
    };
    let req = TurnRequest {
        agent_id: HUB_AGENT_ID.to_owned(),
        session_id: MAIN_SESSION_ID.to_owned(),
        message,
        images: Vec::new(),
        model_override: None,
    };
    let rt = runtime.clone();
    let turn_handle = tokio::spawn(async move { rt.run_turn(req, Some(ev_tx)).await });

    let mut streamed = String::new();
    let mut cancelled = false;

    loop {
        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_ok() && *cancel_rx.borrow() {
                    cancelled = true;
                    runtime.stop(HUB_AGENT_ID, MAIN_SESSION_ID);
                    turn_handle.abort();
                    break;
                }
            }
            ev_opt = ev_rx.recv() => {
                match ev_opt {
                    Some(RuntimeEvent::ContentDelta { delta, .. }) => {
                        streamed.push_str(&delta);
                    }
                    Some(RuntimeEvent::ToolStart { name, .. }) => {
                        emit_status(
                            progress_tx,
                            "hub_tool",
                            &format!("🔧 {hub_name}正在调用 {name}…"),
                        );
                    }
                    Some(RuntimeEvent::Done { .. }) | None => break,
                    _ => {}
                }
            }
        }
    }

    if cancelled {
        return Err("已取消".to_owned());
    }

    match turn_handle.await {
        Ok(Ok(outcome)) => {
            let reply = outcome.content.trim();
            if !reply.is_empty() {
                Ok(reply.to_owned())
            } else if !streamed.trim().is_empty() {
                Ok(streamed.trim().to_owned())
            } else {
                Ok("我在呢，有什么可以帮你？".to_owned())
            }
        }
        Ok(Err(err)) => Err(format!("{hub_name}回复失败: {err}")),
        Err(err) => Err(format!("{hub_name}任务中断: {err}")),
    }
}

/// Runs unified cross-device Astmora Live intelligence (DSL, cross-device routing, noise filter,
/// 0ms fast-paths, LLM intent router -> Chrome CDP / desktop-phone planner / local motor, and
/// Shaniu `intelligence-hub/main` for all conversational turns).
#[allow(clippy::too_many_arguments)]
pub async fn run_smart_live_command<N>(
    llm: Arc<dyn LlmClient>,
    runtime: Runtime,
    provider: Arc<DeviceControlToolProvider>,
    requested_device_id: &str,
    raw_text: &str,
    display_id: i32,
    requested_display: Option<String>,
    pointer: Option<(f64, f64)>,
    allow_confirm: bool,
    cancel_rx: watch::Receiver<bool>,
    progress_tx: Option<mpsc::UnboundedSender<LivePlannerEvent>>,
    mut notify_target: N,
) -> Result<Value, String>
where
    N: FnMut(&OnlineControlDevice),
{
    let started = Instant::now();
    let trimmed = raw_text.trim();
    if trimmed.is_empty() {
        return Err("指令内容不能为空".to_owned());
    }

    let online_devices = provider.list_online_control_devices().await;
    let default_target = provider
        .resolve_device_identity(Some(requested_device_id))
        .await
        .unwrap_or_else(|| fallback_online_device(requested_device_id));

    // 1. Pure Live DSL -> 0ms direct execution on requested device
    if is_pure_dsl_input(trimmed) {
        notify_target(&default_target);
        let default_mode = DeviceTakeoverArbiter::global()
            .snapshot(&default_target.id)
            .control_mode;
        let (eff_disp, eff_did, _) = resolve_virtual_screen_context(
            &provider,
            &default_target,
            default_mode,
            requested_display.as_deref(),
            display_id,
        )
        .await;
        let res = invoke_live_dsl(
            &provider,
            &default_target.id,
            trimmed,
            eff_did,
            eff_disp.as_deref(),
            pointer,
            allow_confirm,
        )
        .await?;
        return Ok(attach_target_meta(res, &default_target, false, None));
    }

    // 2. Cross-device prefix addressing ("在 workstation 上...", "在小米手机上...", "切到 WORK-M")
    let (mut target, mut cmd_text, mut target_switched) =
        if let Some((mentioned, remainder)) = extract_cross_device_target(trimmed, &online_devices)
        {
            let switched = mentioned.id != default_target.id;
            (mentioned, remainder, switched)
        } else {
            (default_target.clone(), trimmed.to_owned(), false)
        };
    let mut requested_display = requested_display;
    let mut shuttle_context_note: Option<String> = None;

    notify_target(&target);

    if cmd_text.trim().is_empty() && target_switched {
        let reply = format!("已为你切换到设备「{}」", target.name);
        return Ok(attach_target_meta(
            json!({
                "ok": true,
                "source": "switch_device",
                "clocks": { "total_ms": started.elapsed().as_millis() as u64 },
            }),
            &target,
            true,
            Some(&reply),
        ));
    }

    // 3. Noise / mic-test filler suppression
    if is_noise_or_dismissive_filler(&cmd_text) {
        return Ok(attach_target_meta(
            json!({
                "ok": true,
                "source": "ignored",
                "clocks": { "total_ms": started.elapsed().as_millis() as u64 },
            }),
            &target,
            target_switched,
            Some("好，有事直接叫我。"),
        ));
    }

    // 3.6. Zero-restart desktop window shuttle ("把微信甩进虚拟屏" / "把微信拉回主屏" /
    // "把微信甩进虚拟屏，帮我看下某某发了什么消息"). Executes `desktop.window.shuttle` directly
    // (0ms LLM bypass for pure shuttle; for compound instructions, teleports the app to the
    // virtual output first and pins subsequent observation/input strictly to that virtual output!).
    if !target.is_phone() {
        if let Some(shuttle) = parse_window_shuttle_intent(&cmd_text) {
            let no_focus = shuttle.target == "virtual";
            emit_status(
                progress_tx.as_ref(),
                "shuttle",
                &format!(
                    "🪟 正在将「{}」{}…",
                    shuttle.app,
                    if no_focus { "零重启甩进虚拟屏" } else { "拉回主屏" }
                ),
            );
            let mut shuttle_res = provider
                .invoke_rpc_for_device_id(
                    &target.id,
                    "desktop.window.shuttle",
                    json!({
                        "app": shuttle.app,
                        "target": shuttle.target,
                        "noFocus": no_focus,
                    }),
                    Some(15_000),
                )
                .await;

            // If target app wasn't open yet when asked to shuttle to virtual, launch it once and retry!
            if shuttle_res.is_err() && shuttle.target == "virtual" {
                let ensured_disp = provider
                    .invoke_rpc_for_device_id(
                        &target.id,
                        "virtual.ensure",
                        json!({ "width": 1920, "height": 1080, "backend": "drm" }),
                        Some(10_000),
                    )
                    .await
                    .ok()
                    .and_then(|v| {
                        v.get("display")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    });
                let mut open_params = json!({ "app": shuttle.app });
                if let Some(ref d) = ensured_disp {
                    open_params["display"] = json!(d);
                }
                let _ = provider
                    .invoke_rpc_for_device_id(
                        &target.id,
                        "desktop.open_app",
                        open_params,
                        Some(8_000),
                    )
                    .await;
                for _ in 0..16 {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                    let retry = provider
                        .invoke_rpc_for_device_id(
                            &target.id,
                            "desktop.window.shuttle",
                            json!({
                                "app": shuttle.app,
                                "target": "virtual",
                                "noFocus": true,
                            }),
                            Some(12_000),
                        )
                        .await;
                    if retry.is_ok() {
                        shuttle_res = retry;
                        break;
                    }
                }
            }

            match shuttle_res {
                Ok(v) => {
                    let out_disp = v
                        .get("targetOutput")
                        .and_then(Value::as_str)
                        .unwrap_or(if no_focus { "DP-2" } else { "DP-3" })
                        .to_owned();
                    let title = v
                        .get("title")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&shuttle.app)
                        .to_owned();
                    let multi_seat = v
                        .get("multiSeatAi")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if no_focus {
                        DeviceTakeoverArbiter::global().set_virtual_screen_active(&target.id, true);
                        requested_display = Some(out_disp.clone());
                    }

                    if let Some(rem) = shuttle.remainder {
                        emit_status(
                            progress_tx.as_ref(),
                            "shuttle",
                            &format!(
                                "✅ 已将「{title}」零重启甩进虚拟屏 ({out_disp})，正在虚拟屏继续执行…"
                            ),
                        );
                        tokio::time::sleep(Duration::from_millis(450)).await;
                        shuttle_context_note = Some(format!(
                            "（已完成前置步骤：「{title}」窗口已零重启移动到虚拟屏 {out_disp}，当前截图与操控画面即为 {out_disp}，请直接在画面里的「{title}」中操作，不要再尝试切虚拟桌面或寻找窗口）"
                        ));
                        cmd_text = if rem.contains(&shuttle.app) {
                            rem
                        } else {
                            format!("在「{}」中{rem}", shuttle.app)
                        };
                    } else {
                        let reply = if no_focus {
                            if multi_seat {
                                format!("已将「{title}」零重启甩进虚拟屏 ({out_disp})，多 Seat 零抢占已生效。")
                            } else {
                                format!("已将「{title}」零重启甩进虚拟屏 ({out_disp})。")
                            }
                        } else {
                            format!("已将「{title}」拉回主屏 ({out_disp})。")
                        };
                        record_smart_turn(&target.id, &cmd_text, "window_shuttle", &reply);
                        sync_live_action_to_hub_session(
                            &runtime,
                            &target.name,
                            &cmd_text,
                            "window_shuttle",
                            &reply,
                        )
                        .await;
                        return Ok(attach_target_meta(
                            json!({
                                "ok": true,
                                "source": "window_shuttle",
                                "shuttle": v,
                                "display": out_disp,
                                "clocks": { "total_ms": started.elapsed().as_millis() as u64 },
                            }),
                            &target,
                            target_switched,
                            Some(&reply),
                        ));
                    }
                }
                Err(err) => {
                    if shuttle.remainder.is_none() {
                        let reply = format!("窗口穿梭失败：{err}");
                        return Ok(attach_target_meta(
                            json!({
                                "ok": false,
                                "source": "window_shuttle",
                                "error": err,
                                "clocks": { "total_ms": started.elapsed().as_millis() as u64 },
                            }),
                            &target,
                            target_switched,
                            Some(&reply),
                        ));
                    }
                    // For compound requests, fall through with a status notice if shuttle failed.
                    emit_status(progress_tx.as_ref(), "shuttle", &format!("⚠️ 窗口穿梭未完成：{err}"));
                }
            }
        }
    }

    // 3.5. 0ms voice resume fast-path (fb_84e28511ac4f). Two safety-distinct semantics:
    // "继续/恢复" only continues the task flow and MUST NOT touch the human-takeover gate;
    // "交还AI/解除急停/恢复控制" explicitly hands control back (clears human_takeover).
    if let Some(intent) = classify_resume_command(&cmd_text) {
        let arbiter = DeviceTakeoverArbiter::global();
        let was_paused_target = arbiter.snapshot(&target.id).human_takeover;
        let was_paused_local = target.is_local && arbiter.snapshot("local").human_takeover;
        let was_paused = was_paused_target || was_paused_local;
        let recent = get_recent_smart_turns(&target.id);

        let (reply, source) = match intent {
            ResumeIntent::ContinueTask => {
                if was_paused {
                    // 恢复任务类：任务流继续，但控制权闸门保持不动（human_takeover 期间
                    // AI 变更类操作仍会被 check_ai_action_allowed 拦截）。
                    (
                        "好的，继续。控制权仍在您手中（急停/人工接管未解除），如需交还给 AI 请说「交还AI」。"
                            .to_owned(),
                        "resume_task",
                    )
                } else if let Some(last) = recent.last() {
                    (
                        format!(
                            "好的，继续。上一条是「{}」，直接说要继续做什么。",
                            last.user_text
                        ),
                        "resume_task",
                    )
                } else {
                    ("好的，继续。直接说要做什么。".to_owned(), "resume_task")
                }
            }
            ResumeIntent::HandBackControl => {
                let _ = arbiter.resume_agent(&target.id);
                if target.is_local {
                    let _ = arbiter.resume_agent("local");
                }
                if was_paused {
                    if let Some(last) = recent.last() {
                        (
                            format!(
                                "已解除急停并恢复对「{}」的控制。上一条是「{}」，直接说要继续做什么。",
                                target.name, last.user_text
                            ),
                            "resume_agent",
                        )
                    } else {
                        (
                            format!(
                                "已解除急停，恢复对「{}」的控制。直接说要做什么。",
                                target.name
                            ),
                            "resume_agent",
                        )
                    }
                } else if let Some(last) = recent.last() {
                    (
                        format!(
                            "当前没有暂停的任务（上一条是「{}」），已确认 AI 控制可用，请直接说下一步做什么。",
                            last.user_text
                        ),
                        "resume_agent",
                    )
                } else {
                    (
                        "当前没有暂停的任务，已确认 AI 控制可用，直接说要做什么。".to_owned(),
                        "resume_agent",
                    )
                }
            }
        };
        let intent_label = if intent == ResumeIntent::HandBackControl {
            "hand_back_control"
        } else {
            "continue_task"
        };
        record_smart_turn(&target.id, &cmd_text, source, &reply);
        return Ok(attach_target_meta(
            json!({
                "ok": true,
                "source": source,
                "intent": intent_label,
                "was_paused": was_paused,
                "human_takeover_cleared": intent == ResumeIntent::HandBackControl,
                "clocks": { "total_ms": started.elapsed().as_millis() as u64 },
            }),
            &target,
            target_switched,
            Some(&reply),
        ));
    }

    // 4. Safe 0ms deterministic fast-paths
    let mode = DeviceTakeoverArbiter::global()
        .snapshot(&target.id)
        .control_mode;

    if let Some(fast) = match_deterministic_instant(&cmd_text, target.is_phone()) {
        let (eff_disp, eff_did, virtual_mode) = resolve_virtual_screen_context(
            &provider,
            &target,
            mode,
            requested_display.as_deref(),
            display_id,
        )
        .await;
        match fast {
            FastInstantKind::LiveDsl(dsl, hint) => {
                let res = invoke_live_dsl(
                    &provider,
                    &target.id,
                    &dsl,
                    eff_did,
                    eff_disp.as_deref(),
                    pointer,
                    allow_confirm,
                )
                .await?;
                return Ok(attach_target_meta(
                    res,
                    &target,
                    target_switched,
                    hint.as_deref(),
                ));
            }
            FastInstantKind::BrowserCloseTab => {
                if !target.is_phone() && matches!(mode, ControlMode::Background | ControlMode::Drive) {
                    let cdp_params = inject_display_param(
                        json!({ "op": "close_tab", "background": virtual_mode }),
                        eff_disp.as_deref(),
                    );
                    if let Ok(res) = provider
                        .invoke_rpc_for_device_id(&target.id, "browser.cdp", cdp_params, Some(8_000))
                        .await
                    {
                        return Ok(attach_target_meta(
                            res,
                            &target,
                            target_switched,
                            Some("已关闭当前标签页"),
                        ));
                    }
                }
                let res = invoke_live_dsl(
                    &provider,
                    &target.id,
                    "key ctrl+w",
                    eff_did,
                    eff_disp.as_deref(),
                    pointer,
                    allow_confirm,
                )
                .await?;
                return Ok(attach_target_meta(
                    res,
                    &target,
                    target_switched,
                    Some("已关闭标签页"),
                ));
            }
            FastInstantKind::BrowserNewTab => {
                if !target.is_phone() && matches!(mode, ControlMode::Background | ControlMode::Drive) {
                    let cdp_params = inject_display_param(
                        json!({
                            "op": "new_tab",
                            "url": "https://www.baidu.com",
                            "background": virtual_mode,
                        }),
                        eff_disp.as_deref(),
                    );
                    if let Ok(res) = provider
                        .invoke_rpc_for_device_id(&target.id, "browser.cdp", cdp_params, Some(15_000))
                        .await
                    {
                        return Ok(attach_target_meta(
                            res,
                            &target,
                            target_switched,
                            Some("已新开浏览器标签页"),
                        ));
                    }
                }
                let res = invoke_live_dsl(
                    &provider,
                    &target.id,
                    "key ctrl+t",
                    eff_did,
                    eff_disp.as_deref(),
                    pointer,
                    allow_confirm,
                )
                .await?;
                return Ok(attach_target_meta(
                    res,
                    &target,
                    target_switched,
                    Some("已新开标签页"),
                ));
            }
            FastInstantKind::BrowserNav(dir) => {
                if !target.is_phone() && matches!(mode, ControlMode::Background | ControlMode::Drive) {
                    if let Ok(status) = provider
                        .invoke_rpc_for_device_id(
                            &target.id,
                            "browser.cdp",
                            json!({ "op": "status" }),
                            Some(1_500),
                        )
                        .await
                    {
                        if status.get("alive").and_then(Value::as_bool) == Some(true) {
                            let cdp_params = inject_display_param(
                                json!({ "op": "nav", "dir": dir, "background": virtual_mode }),
                                eff_disp.as_deref(),
                            );
                            if let Ok(res) = provider
                                .invoke_rpc_for_device_id(&target.id, "browser.cdp", cdp_params, Some(8_000))
                                .await
                            {
                                let hint = match dir.as_str() {
                                    "back" => "已返回上一页",
                                    "forward" => "已前进到下一页",
                                    _ => "已刷新网页",
                                };
                                return Ok(attach_target_meta(
                                    res,
                                    &target,
                                    target_switched,
                                    Some(hint),
                                ));
                            }
                        }
                    }
                }
                let fallback_cmd = match dir.as_str() {
                    "back" => "后退",
                    "forward" => "key alt+Right",
                    _ => "刷新",
                };
                let res = invoke_live_dsl(
                    &provider,
                    &target.id,
                    fallback_cmd,
                    eff_did,
                    eff_disp.as_deref(),
                    pointer,
                    allow_confirm,
                )
                .await?;
                return Ok(attach_target_meta(res, &target, target_switched, None));
            }
            FastInstantKind::BrowserScroll(dir) => {
                if !target.is_phone() && matches!(mode, ControlMode::Background | ControlMode::Drive) {
                    if let Ok(status) = provider
                        .invoke_rpc_for_device_id(
                            &target.id,
                            "browser.cdp",
                            json!({ "op": "status" }),
                            Some(1_500),
                        )
                        .await
                    {
                        if status.get("alive").and_then(Value::as_bool) == Some(true) {
                            let cdp_params = inject_display_param(
                                json!({
                                    "op": "scroll",
                                    "direction": dir,
                                    "px": 640,
                                    "background": virtual_mode,
                                }),
                                eff_disp.as_deref(),
                            );
                            if let Ok(res) = provider
                                .invoke_rpc_for_device_id(&target.id, "browser.cdp", cdp_params, Some(6_000))
                                .await
                            {
                                let hint = if dir == "up" {
                                    "已向上滚动网页"
                                } else {
                                    "已向下滚动网页"
                                };
                                return Ok(attach_target_meta(
                                    res,
                                    &target,
                                    target_switched,
                                    Some(hint),
                                ));
                            }
                        }
                    }
                }
                let dsl_scroll = if dir == "up" { "向上滚" } else { "向下滚" };
                let res = invoke_live_dsl(
                    &provider,
                    &target.id,
                    dsl_scroll,
                    eff_did,
                    eff_disp.as_deref(),
                    pointer,
                    allow_confirm,
                )
                .await?;
                return Ok(attach_target_meta(res, &target, target_switched, None));
            }
        }
    }

    if let Some((url, speak_hint)) = try_pure_site_or_url_open(&cmd_text, target.is_phone()) {
        let (eff_disp, eff_did, virtual_mode) = resolve_virtual_screen_context(
            &provider,
            &target,
            mode,
            requested_display.as_deref(),
            display_id,
        )
        .await;
        let res = open_url_desktop_with_fallback(
            &provider,
            &target,
            &url,
            eff_did,
            virtual_mode,
            eff_disp.as_deref(),
            allow_confirm,
        )
        .await?;
        record_smart_turn(&target.id, &cmd_text, "browser_open", &speak_hint);
        sync_live_action_to_hub_session(&runtime, &target.name, &cmd_text, "browser_open", &speak_hint)
            .await;
        return Ok(attach_target_meta(
            res,
            &target,
            target_switched,
            Some(&speak_hint),
        ));
    }

    if let Some(app_name) = try_pure_single_app_open(&cmd_text, target.is_phone()) {
        let (eff_disp, eff_did, virtual_mode) = resolve_virtual_screen_context(
            &provider,
            &target,
            mode,
            requested_display.as_deref(),
            display_id,
        )
        .await;
        if target.is_local
            && eff_disp
                .as_deref()
                .is_some_and(|d| astmora_control::isolated_x11::is_isolated_display_alias(Some(d)))
            && {
                #[cfg(windows)]
                {
                    astmora_control::isolated_win::focus_window_by_app(&app_name).await
                }
                #[cfg(not(windows))]
                {
                    astmora_control::isolated_x11::focus_window_by_app(&app_name).await
                }
            }
        {
            let iso_disp = astmora_control::isolated_x11::platform_isolated_display_name();
            let hint = format!("已为你切回 {app_name}");
            record_smart_turn(&target.id, &cmd_text, "open_app", &hint);
            sync_live_action_to_hub_session(&runtime, &target.name, &cmd_text, "open_app", &hint)
                .await;
            return Ok(attach_target_meta(
                json!({
                    "ok": true,
                    "source": "instant",
                    "display": iso_disp,
                    "focused_existing": true,
                    "clocks": { "total_ms": started.elapsed().as_millis() as u64 },
                }),
                &target,
                target_switched,
                Some(&hint),
            ));
        }
        // Web-version fallback: desktop target + known app + no local client → open official
        // web version instead of failing `open "X"` DSL with 「未找到本机应用」.
        if !target.is_phone() {
            if let Some((web_url, display)) = find_app_web_fallback(&app_name) {
                if !crate::apps::local::has_local_desktop_client(&app_name) {
                    let hint = format!("本机没有{display}客户端，已为你打开网页版");
                    if open_url_desktop_with_fallback(
                        &provider,
                        &target,
                        web_url,
                        eff_did,
                        virtual_mode,
                        eff_disp.as_deref(),
                        allow_confirm,
                    )
                    .await
                    .is_ok()
                    {
                        record_smart_turn(&target.id, &cmd_text, "open_app", &hint);
                        sync_live_action_to_hub_session(
                            &runtime,
                            &target.name,
                            &cmd_text,
                            "open_app",
                            &hint,
                        )
                        .await;
                        return Ok(attach_target_meta(
                            json!({
                                "ok": true,
                                "source": "instant",
                                "web_fallback": true,
                                "url": web_url,
                                "clocks": { "total_ms": started.elapsed().as_millis() as u64 },
                            }),
                            &target,
                            target_switched,
                            Some(&hint),
                        ));
                    }
                }
            }
        }
        let dsl = format!("open \"{}\"", escape_dsl_quotes(&app_name));
        let res = invoke_live_dsl(
            &provider,
            &target.id,
            &dsl,
            eff_did,
            eff_disp.as_deref(),
            pointer,
            allow_confirm,
        )
        .await?;
        let hint = live_dsl_open_error_hint(&res, &app_name)
            .unwrap_or_else(|| format!("已为你打开 {app_name}"));
        record_smart_turn(&target.id, &cmd_text, "open_app", &hint);
        sync_live_action_to_hub_session(&runtime, &target.name, &cmd_text, "open_app", &hint).await;
        return Ok(attach_target_meta(res, &target, target_switched, Some(&hint)));
    }

    // 4.5 Live Visual Screen Inspection Q&A:
    // When the user asks about current screen/app state ("登录了吗？", "微信，你都登录了没有？",
    // "屏幕上现在是什么？"), capture the active screen (including `ISO-X11` when active) and
    // answer directly with local VLM (`Qwen3VL-4B-Instruct`) instead of guessing blindly.
    if is_screen_status_question(&cmd_text) {
        emit_status(progress_tx.as_ref(), "observe", "👀 正在看一眼屏幕…");
        let (eff_disp, eff_did, _) = resolve_virtual_screen_context(
            &provider,
            &target,
            mode,
            requested_display.as_deref(),
            display_id,
        )
        .await;
        let recent_ctx = format_recent_smart_turns(&target.id);
        match LiveTextScreenEngine::global()
            .ask_screen_question(
                provider.clone(),
                llm.clone(),
                &target.id,
                target.is_phone(),
                eff_disp.clone(),
                eff_did,
                &cmd_text,
                &recent_ctx,
            )
            .await
        {
            Ok((answer, engine)) => {
                record_smart_turn(&target.id, &cmd_text, "screen_inspect", &answer);
                sync_live_action_to_hub_session(
                    &runtime,
                    &target.name,
                    &cmd_text,
                    "screen_inspect",
                    &answer,
                )
                .await;
                return Ok(attach_target_meta(
                    json!({
                        "ok": true,
                        "source": "screen_inspect",
                        "engine": engine,
                        "display": eff_disp,
                        "clocks": { "total_ms": started.elapsed().as_millis() as u64 },
                    }),
                    &target,
                    target_switched,
                    Some(&answer),
                ));
            }
            Err(err) => {
                emit_status(
                    progress_tx.as_ref(),
                    "observe",
                    &format!("看屏失败，转智能路由 ({err})"),
                );
            }
        }
    }

    if let Some(motor_obj) = try_visual_motor_fast_path(&cmd_text, target.is_phone()) {
        let client = LocalMotorClient::from_env();
        if client.health().await.healthy {
            let (eff_disp, eff_did, _) = resolve_virtual_screen_context(
                &provider,
                &target,
                mode,
                requested_display.as_deref(),
                display_id,
            )
            .await;
            emit_status(
                progress_tx.as_ref(),
                "motor",
                &format!("🎮 [本地视觉小脑] {motor_obj}"),
            );
            let opts = MotorRunOptions {
                objective: motor_obj.clone(),
                hint: None,
                display: eff_disp.clone(),
                display_id: eff_did,
                max_steps: 10,
                max_seconds: 25,
                action_only: false,
                slice_ms: 33,
                draw_cursor: true,
                fovea_zoom: true,
                pointer_x: pointer.map(|p| p.0),
                pointer_y: pointer.map(|p| p.1),
            };
            let prov_c = provider.clone();
            let dev_id_c = target.id.clone();
            let disp_c = eff_disp.clone();
            let report = run_motor_episode(&client, &target.id, opts, None, move |act, params| {
                let p = prov_c.clone();
                let d = dev_id_c.clone();
                let disp = disp_c.clone();
                async move {
                    let final_params = inject_display_param_for_action(&act, params, disp.as_deref());
                    p.invoke_rpc_for_device_id(&d, &act, final_params, None).await
                }
            })
            .await?;
            let hint = format!("已通过本地视觉小脑完成「{motor_obj}」（{} 步）", report.steps);
            record_smart_turn(&target.id, &cmd_text, "live_motor", &hint);
            sync_live_action_to_hub_session(
                &runtime,
                &target.name,
                &cmd_text,
                "live_motor",
                &hint,
            )
            .await;
            let mut val = serde_json::to_value(report).unwrap_or_else(|_| json!({ "ok": true }));
            if let Some(obj) = val.as_object_mut() {
                obj.insert("source".to_owned(), json!("live_motor_fast_path"));
            }
            return Ok(attach_target_meta(val, &target, target_switched, Some(&hint)));
        }
    }

    // 5. All remaining natural-language requests go through the LLM Intent Brain!
    emit_status(progress_tx.as_ref(), "intent", "🧠 大模型正在理解意图…");

    let cdp_ctx = if !target.is_phone() {
        match provider
            .invoke_rpc_for_device_id(
                &target.id,
                "browser.cdp",
                json!({ "op": "status" }),
                Some(1_200),
            )
            .await
        {
            Ok(v) if v.get("alive").and_then(Value::as_bool) == Some(true) => {
                let title = v
                    .get("active_tab")
                    .and_then(|t| t.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let url = v
                    .get("active_tab")
                    .and_then(|t| t.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                format!("已开启，当前激活标签页：标题「{title}」，URL：{url}")
            }
            _ => "尚未开启可见桌面浏览器".to_owned(),
        }
    } else {
        "目标为 Android 手机（使用手机应用或手机浏览器）".to_owned()
    };

    let dev_list_str = if online_devices.is_empty() {
        format!(
            "- {} (id={}, kind={}, platform={})",
            target.name, target.id, target.kind, target.host_platform
        )
    } else {
        online_devices
            .iter()
            .map(|d| {
                let kind_lbl = if d.is_phone() { "Android手机" } else { "桌面电脑" };
                format!(
                    "- {} (id={}, 类型={}, 平台={})",
                    d.name, d.id, kind_lbl, d.host_platform
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let default_kind_lbl = if target.is_phone() {
        "Android 手机"
    } else {
        "桌面电脑"
    };
    let text_screen_ctx = LiveTextScreenEngine::global()
        .format_prompt_context(&target.id, 45)
        .or_else(|| {
            if target.is_local {
                LiveTextScreenEngine::global().format_prompt_context("local", 45)
            } else {
                None
            }
        });
    let text_screen_section = match text_screen_ctx {
        Some(ctx) => format!("\n【实时文字扫描件】：\n{ctx}\n"),
        None => String::new(),
    };
    let recent_ctx_section = format_recent_smart_turns(&target.id);
    let takeover_snap = DeviceTakeoverArbiter::global().snapshot(&target.id);
    let takeover_section = if takeover_snap.human_takeover {
        format!(
            "\n当前设备处于人工接管/急停暂停状态（原因：{}）。注意：只有用户明确说「交还AI/解除急停」类指令才会解除该状态；用户说「继续」不代表交还控制权。",
            takeover_snap
                .pause_reason
                .as_deref()
                .unwrap_or("人工接管")
        )
    } else {
        String::new()
    };
    let router_prompt = format!(
        "用户原话：{cmd_text}\n当前默认目标设备：{}（id={}, 类型={}, 平台={}）\n组网内所有在线设备：\n{dev_list_str}\n目标设备浏览器状态：{cdp_ctx}{takeover_section}{recent_ctx_section}{text_screen_section}\n请输出唯一合法路由 JSON 对象:",
        target.name, target.id, default_kind_lbl, target.host_platform
    );

    let SmartRouterOutput {
        target_device: llm_target_hint,
        mut decision,
    } = call_server_llm_json_with_retry(
        &llm,
        SMART_INTENT_SYSTEM_PROMPT,
        &router_prompt,
        2400,
        cancel_rx.clone(),
        parse_smart_intent_decision,
    )
    .await?;

    // Post-router safety guard: never let an unanchored bare noun fragment ("中国共产党。")
    // hijack the browser, desktop, or Shaniu's `intelligence-hub/main` history.
    let unanchored_bare_fragment =
        is_bare_unanchored_fragment(&cmd_text) && get_recent_smart_turns(&target.id).is_empty();
    let mut is_guard_reply = false;
    if matches!(
        decision,
        SmartIntentDecision::BrowserTask { .. } | SmartIntentDecision::DeviceAction { .. }
    ) && unanchored_bare_fragment
    {
        let label = trim_edge_punct(&cmd_text);
        decision = SmartIntentDecision::ChatReply {
            reply: format!("刚只识别到「{label}」，你想让我搜索资料，还是刚才误触发了？"),
        };
        is_guard_reply = true;
    }

    if let Some(ref hint) = llm_target_hint {
        if let Some(resolved) = match_device_from_llm_hint(hint, &online_devices) {
            if resolved.id != target.id {
                target = resolved;
                target_switched = true;
                notify_target(&target);
            }
        }
    }

    let final_mode = DeviceTakeoverArbiter::global()
        .snapshot(&target.id)
        .control_mode;

    match decision {
        SmartIntentDecision::ChatReply { reply } => {
            if is_guard_reply || unanchored_bare_fragment {
                return Ok(attach_target_meta(
                    json!({
                        "ok": true,
                        "source": "guard",
                        "clocks": { "total_ms": started.elapsed().as_millis() as u64 },
                    }),
                    &target,
                    target_switched,
                    Some(&reply),
                ));
            }
            let hub_reply = run_hub_chat_turn(
                &runtime,
                &cmd_text,
                cancel_rx,
                progress_tx.as_ref(),
            )
            .await?;
            record_smart_turn(&target.id, &cmd_text, "hub_chat", &hub_reply);
            Ok(attach_target_meta(
                json!({
                    "ok": true,
                    "source": "hub_chat",
                    "agent_id": HUB_AGENT_ID,
                    "session_id": MAIN_SESSION_ID,
                    "clocks": { "total_ms": started.elapsed().as_millis() as u64 },
                }),
                &target,
                target_switched,
                Some(&hub_reply),
            ))
        }
        SmartIntentDecision::BrowserOpen { url, speak_hint } => {
            let (eff_disp, eff_did, virtual_mode) = resolve_virtual_screen_context(
                &provider,
                &target,
                final_mode,
                requested_display.as_deref(),
                display_id,
            )
            .await;
            let res = open_url_desktop_with_fallback(
                &provider,
                &target,
                &url,
                eff_did,
                virtual_mode,
                eff_disp.as_deref(),
                allow_confirm,
            )
            .await?;
            record_smart_turn(&target.id, &cmd_text, "browser_open", &speak_hint);
            sync_live_action_to_hub_session(
                &runtime,
                &target.name,
                &cmd_text,
                "browser_open",
                &speak_hint,
            )
            .await;
            Ok(attach_target_meta(
                res,
                &target,
                target_switched,
                Some(&speak_hint),
            ))
        }
        SmartIntentDecision::BrowserTask { start_url, goal } => {
            emit_status(progress_tx.as_ref(), "routing", &format!("🎯 {goal}"));
            let (eff_disp, eff_did, virtual_mode) = resolve_virtual_screen_context(
                &provider,
                &target,
                final_mode,
                requested_display.as_deref(),
                display_id,
            )
            .await;
            if !target.is_phone()
                && matches!(final_mode, ControlMode::Background | ControlMode::Drive)
            {
                let prov_c = provider.clone();
                let dev_id_c = target.id.clone();
                let agent_res = run_mesh_browser_agent(
                    llm.clone(),
                    &target.id,
                    &target.name,
                    &goal,
                    start_url.as_deref(),
                    allow_confirm,
                    virtual_mode,
                    eff_disp.as_deref(),
                    cancel_rx.clone(),
                    progress_tx.clone(),
                    move |act, params| {
                        let p = prov_c.clone();
                        let d = dev_id_c.clone();
                        let op = params
                            .get("op")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let timeout_ms = if act == "browser.cdp" {
                            if matches!(op.as_str(), "open" | "new_tab") {
                                Some(14_000)
                            } else {
                                Some(10_000)
                            }
                        } else {
                            Some(12_000)
                        };
                        async move { p.invoke_rpc_for_device_id(&d, &act, params, timeout_ms).await }
                    },
                )
                .await;

                match agent_res {
                    Ok(res) => {
                        let out = attach_target_meta(res, &target, target_switched, None);
                        let rep = out.get("reply").and_then(Value::as_str).unwrap_or(&goal);
                        record_smart_turn(&target.id, &cmd_text, "browser_task", rep);
                        sync_live_action_to_hub_session(
                            &runtime,
                            &target.name,
                            &cmd_text,
                            "browser_task",
                            rep,
                        )
                        .await;
                        return Ok(out);
                    }
                    Err(err) if err.starts_with("BROWSER_CDP_UNSUPPORTED:") => {
                        if let Some(ref url) = start_url {
                            let dsl = format!("open \"{}\"", escape_dsl_quotes(url));
                            let _ = invoke_live_dsl(
                                &provider,
                                &target.id,
                                &dsl,
                                eff_did,
                                eff_disp.as_deref(),
                                pointer,
                                allow_confirm,
                            )
                            .await;
                        }
                    }
                    Err(err) => return Err(err),
                }
            } else if target.is_phone()
                && matches!(final_mode, ControlMode::Background | ControlMode::Drive)
            {
                if let Some(ref url) = start_url {
                    let dsl = format!("open \"{}\"", escape_dsl_quotes(url));
                    let _ = invoke_live_dsl(
                        &provider,
                        &target.id,
                        &dsl,
                        eff_did,
                        eff_disp.as_deref(),
                        pointer,
                        allow_confirm,
                    )
                    .await;
                }
            }

            let plan_instruction =
                if !matches!(final_mode, ControlMode::Background | ControlMode::Drive) {
                    if let Some(ref url) = start_url {
                        format!("{goal}（目标网址：{url}）")
                    } else {
                        goal
                    }
                } else {
                    goal
                };

            let prov_c = provider.clone();
            let dev_id_c = target.id.clone();
            let disp_c = eff_disp.clone();
            let is_phone_c = target.is_phone();
            let res = run_streaming_live_plan(
                llm,
                None,
                &target.id,
                target.is_phone(),
                eff_did,
                &plan_instruction,
                allow_confirm,
                cancel_rx,
                progress_tx,
                move |act, params| {
                    let p = prov_c.clone();
                    let d = dev_id_c.clone();
                    let disp = disp_c.clone();
                    async move {
                        let final_params = if is_phone_c {
                            params
                        } else {
                            inject_display_param_for_action(&act, params, disp.as_deref())
                        };
                        p.invoke_rpc_for_device_id(&d, &act, final_params, None).await
                    }
                },
            )
            .await?;
            let out = attach_target_meta(res, &target, target_switched, None);
            let rep = out.get("reply").and_then(Value::as_str).unwrap_or("已执行");
            record_smart_turn(&target.id, &cmd_text, "browser_task", rep);
            sync_live_action_to_hub_session(
                &runtime,
                &target.name,
                &cmd_text,
                "browser_task",
                rep,
            )
            .await;
            Ok(out)
        }
        SmartIntentDecision::MotorAction { objective } => {
            let (eff_disp, eff_did, _) = resolve_virtual_screen_context(
                &provider,
                &target,
                final_mode,
                requested_display.as_deref(),
                display_id,
            )
            .await;
            let client = LocalMotorClient::from_env();
            if !target.is_phone() && client.health().await.healthy {
                emit_status(
                    progress_tx.as_ref(),
                    "motor",
                    &format!("🎮 [本地视觉小脑] {objective}"),
                );
                let opts = MotorRunOptions {
                    objective: objective.clone(),
                    hint: None,
                    display: eff_disp.clone(),
                    display_id: eff_did,
                    max_steps: 10,
                    max_seconds: 25,
                    action_only: false,
                    slice_ms: 33,
                    draw_cursor: true,
                    fovea_zoom: true,
                    pointer_x: pointer.map(|p| p.0),
                    pointer_y: pointer.map(|p| p.1),
                };
                let prov_c = provider.clone();
                let dev_id_c = target.id.clone();
                let disp_c = eff_disp.clone();
                let report = run_motor_episode(&client, &target.id, opts, None, move |act, params| {
                    let p = prov_c.clone();
                    let d = dev_id_c.clone();
                    let disp = disp_c.clone();
                    async move {
                        let final_params =
                            inject_display_param_for_action(&act, params, disp.as_deref());
                        p.invoke_rpc_for_device_id(&d, &act, final_params, None).await
                    }
                })
                .await?;
                let hint = format!("已通过本地视觉小脑执行「{objective}」（{} 步）", report.steps);
                record_smart_turn(&target.id, &cmd_text, "live_motor", &hint);
                sync_live_action_to_hub_session(
                    &runtime,
                    &target.name,
                    &cmd_text,
                    "live_motor",
                    &hint,
                )
                .await;
                let mut val = serde_json::to_value(report).unwrap_or_else(|_| json!({ "ok": true }));
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("source".to_owned(), json!("live_motor"));
                }
                return Ok(attach_target_meta(val, &target, target_switched, Some(&hint)));
            }

            // Fallback to streaming visual planner when local motor is unavailable or target is phone.
            emit_status(
                progress_tx.as_ref(),
                "routing",
                &format!("🖥️ [{}] {objective}", target.name),
            );
            let prov_c = provider.clone();
            let dev_id_c = target.id.clone();
            let disp_c = eff_disp.clone();
            let is_phone_c = target.is_phone();
            let effective_objective = match shuttle_context_note.as_deref() {
                Some(note) => format!("{objective}\n{note}"),
                None => objective.clone(),
            };
            let res = run_streaming_live_plan(
                llm,
                None,
                &target.id,
                target.is_phone(),
                eff_did,
                &effective_objective,
                allow_confirm,
                cancel_rx,
                progress_tx,
                move |act, params| {
                    let p = prov_c.clone();
                    let d = dev_id_c.clone();
                    let disp = disp_c.clone();
                    async move {
                        let final_params = if is_phone_c {
                            params
                        } else {
                            inject_display_param_for_action(&act, params, disp.as_deref())
                        };
                        p.invoke_rpc_for_device_id(&d, &act, final_params, None).await
                    }
                },
            )
            .await?;
            let out = attach_target_meta(res, &target, target_switched, None);
            let rep = out.get("reply").and_then(Value::as_str).unwrap_or("已执行");
            record_smart_turn(&target.id, &cmd_text, "motor_action", rep);
            sync_live_action_to_hub_session(
                &runtime,
                &target.name,
                &cmd_text,
                "motor_action",
                rep,
            )
            .await;
            Ok(out)
        }
        SmartIntentDecision::DeviceAction { instruction } => {
            let (eff_disp, eff_did, virtual_mode) = resolve_virtual_screen_context(
                &provider,
                &target,
                final_mode,
                requested_display.as_deref(),
                display_id,
            )
            .await;
            if let Some(app_name) = try_pure_single_app_open(&instruction, target.is_phone()) {
                // Web-version fallback: desktop target + known app + no local client → open
                // official web version instead of failing `open "X"` DSL (behavior-identical
                // to the main handler arm above).
                if !target.is_phone() {
                    if let Some((web_url, display)) = find_app_web_fallback(&app_name) {
                        if !crate::apps::local::has_local_desktop_client(&app_name) {
                            let hint = format!("本机没有{display}客户端，已为你打开网页版");
                            if open_url_desktop_with_fallback(
                                &provider,
                                &target,
                                web_url,
                                eff_did,
                                virtual_mode,
                                eff_disp.as_deref(),
                                allow_confirm,
                            )
                            .await
                            .is_ok()
                            {
                                record_smart_turn(&target.id, &cmd_text, "open_app", &hint);
                                sync_live_action_to_hub_session(
                                    &runtime,
                                    &target.name,
                                    &cmd_text,
                                    "open_app",
                                    &hint,
                                )
                                .await;
                                return Ok(attach_target_meta(
                                    json!({
                                        "ok": true,
                                        "source": "instant",
                                        "web_fallback": true,
                                        "url": web_url,
                                        "clocks": {
                                            "total_ms": started.elapsed().as_millis() as u64
                                        },
                                    }),
                                    &target,
                                    target_switched,
                                    Some(&hint),
                                ));
                            }
                        }
                    }
                }
                let dsl = format!("open \"{}\"", escape_dsl_quotes(&app_name));
                let res = invoke_live_dsl(
                    &provider,
                    &target.id,
                    &dsl,
                    eff_did,
                    eff_disp.as_deref(),
                    pointer,
                    allow_confirm,
                )
                .await?;
                let hint = live_dsl_open_error_hint(&res, &app_name)
                    .unwrap_or_else(|| format!("已为你打开 {app_name}"));
                record_smart_turn(&target.id, &cmd_text, "open_app", &hint);
                sync_live_action_to_hub_session(
                    &runtime,
                    &target.name,
                    &cmd_text,
                    "open_app",
                    &hint,
                )
                .await;
                return Ok(attach_target_meta(res, &target, target_switched, Some(&hint)));
            }

            if let Some(lead_app) = extract_leading_app_to_launch(&cmd_text, target.is_phone()) {
                let is_local_iso = target.is_local
                    && eff_disp.as_deref().is_some_and(|d| {
                        astmora_control::isolated_x11::is_isolated_display_alias(Some(d))
                    });
                let focused_existing = if is_local_iso {
                    #[cfg(windows)]
                    {
                        astmora_control::isolated_win::focus_window_by_app(&lead_app).await
                    }
                    #[cfg(not(windows))]
                    {
                        astmora_control::isolated_x11::focus_window_by_app(&lead_app).await
                    }
                } else {
                    false
                };
                if focused_existing {
                    emit_status(
                        progress_tx.as_ref(),
                        "launch",
                        &format!("🪟 已将「{lead_app}」切到最前…"),
                    );
                    tokio::time::sleep(Duration::from_millis(120)).await;
                } else {
                    emit_status(
                        progress_tx.as_ref(),
                        "launch",
                        &format!("🚀 先启动「{lead_app}」…"),
                    );
                    let dsl = format!("open \"{}\"", escape_dsl_quotes(&lead_app));
                    let _ = invoke_live_dsl(
                        &provider,
                        &target.id,
                        &dsl,
                        eff_did,
                        eff_disp.as_deref(),
                        pointer,
                        allow_confirm,
                    )
                    .await;
                    if is_local_iso {
                        for _ in 0..10 {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            let focused = {
                                #[cfg(windows)]
                                {
                                    astmora_control::isolated_win::focus_window_by_app(&lead_app)
                                        .await
                                }
                                #[cfg(not(windows))]
                                {
                                    astmora_control::isolated_x11::focus_window_by_app(&lead_app)
                                        .await
                                }
                            };
                            if focused {
                                tokio::time::sleep(Duration::from_millis(250)).await;
                                break;
                            }
                        }
                    } else {
                        tokio::time::sleep(Duration::from_millis(1200)).await;
                    }
                }
            }

            emit_status(
                progress_tx.as_ref(),
                "routing",
                &format!("🖥️ [{}] {instruction}", target.name),
            );
            let prov_c = provider.clone();
            let dev_id_c = target.id.clone();
            let disp_c = eff_disp.clone();
            let is_phone_c = target.is_phone();
            let mut effective_instruction = if cmd_text.chars().count()
                > instruction.chars().count().saturating_add(12)
            {
                format!("{instruction}\n（用户完整原话，请务必完整执行所有步骤与约束：{cmd_text}）")
            } else {
                instruction.clone()
            };
            if let Some(ref note) = shuttle_context_note {
                effective_instruction.push('\n');
                effective_instruction.push_str(note);
            }
            let res = run_streaming_live_plan(
                llm,
                None,
                &target.id,
                target.is_phone(),
                eff_did,
                &effective_instruction,
                allow_confirm,
                cancel_rx,
                progress_tx,
                move |act, params| {
                    let p = prov_c.clone();
                    let d = dev_id_c.clone();
                    let disp = disp_c.clone();
                    async move {
                        let final_params = if is_phone_c {
                            params
                        } else {
                            inject_display_param_for_action(&act, params, disp.as_deref())
                        };
                        p.invoke_rpc_for_device_id(&d, &act, final_params, None).await
                    }
                },
            )
            .await?;
            let out = attach_target_meta(res, &target, target_switched, None);
            let rep = out.get("reply").and_then(Value::as_str).unwrap_or("已执行");
            record_smart_turn(&target.id, &cmd_text, "device_action", rep);
            sync_live_action_to_hub_session(
                &runtime,
                &target.name,
                &cmd_text,
                "device_action",
                rep,
            )
            .await;
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_window_shuttle_intents_cleanly() {
        assert_eq!(
            parse_window_shuttle_intent("把微信甩进虚拟屏"),
            Some(WindowShuttleIntent {
                app: "微信".into(),
                target: "virtual",
                remainder: None,
            })
        );
        assert_eq!(
            parse_window_shuttle_intent("把微信甩进虚拟屏，帮我看下某某发了什么消息"),
            Some(WindowShuttleIntent {
                app: "微信".into(),
                target: "virtual",
                remainder: Some("帮我看下某某发了什么消息".into()),
            })
        );
        assert_eq!(
            parse_window_shuttle_intent("请帮我把微信窗口拉回主屏"),
            Some(WindowShuttleIntent {
                app: "微信".into(),
                target: "main",
                remainder: None,
            })
        );
        assert_eq!(parse_window_shuttle_intent("帮我看下微信消息"), None);
    }

    #[test]
    fn find_app_web_fallback_matches_aliases() {
        assert_eq!(
            find_app_web_fallback("飞书").map(|(u, _)| u),
            Some("https://www.feishu.cn")
        );
        assert!(find_app_web_fallback("知乎").is_some_and(|(u, _)| u.ends_with("/explore")));
        assert!(find_app_web_fallback("网易云音乐").is_some_and(|(u, _)| u.contains("music.163")));
        assert!(find_app_web_fallback("bilibili").is_some_and(|(_, d)| d == "B站"));
        assert!(find_app_web_fallback("nonexistent-app-xyz").is_none());
        assert!(find_app_web_fallback("").is_none());
    }

    #[test]
    fn zhihu_site_entry_uses_explore_landing() {
        let (url, hint) = try_pure_site_or_url_open("打开知乎", false)
            .expect("zhihu should resolve as pure site open");
        assert!(url.ends_with("/explore"), "zhihu must bypass login wall: {url}");
        assert_eq!(hint, "已为你打开知乎");
    }

    fn sample_devices() -> Vec<OnlineControlDevice> {
        vec![
            OnlineControlDevice {
                id: "ab7ae1fb09bd7289".into(),
                node_id: "ab7ae1fb09bd7289".into(),
                name: "home-server".into(),
                kind: "desktop".into(),
                host_platform: "linux".into(),
                is_local: true,
                online: true,
            },
            OnlineControlDevice {
                id: "a52e12ffa597b280".into(),
                node_id: "a52e12ffa597b280".into(),
                name: "workstation".into(),
                kind: "desktop".into(),
                host_platform: "linux".into(),
                is_local: false,
                online: true,
            },
            OnlineControlDevice {
                id: "0c88b1732535b3db".into(),
                node_id: "0c88b1732535b3db".into(),
                name: "WORK-M".into(),
                kind: "desktop".into(),
                host_platform: "windows".into(),
                is_local: false,
                online: true,
            },
            OnlineControlDevice {
                id: "d2cbe0792b4099a7".into(),
                node_id: "d2cbe0792b4099a7".into(),
                name: "Xiaomi-2206122SC".into(),
                kind: "phone".into(),
                host_platform: "android".into(),
                is_local: false,
                online: true,
            },
            OnlineControlDevice {
                id: "android-native-c35e92342a498636".into(),
                node_id: "e26f77ec594eac7a".into(),
                name: "OPPO PKU110".into(),
                kind: "phone".into(),
                host_platform: "android".into(),
                is_local: false,
                online: true,
            },
        ]
    }

    #[test]
    fn extracts_cross_device_targets_across_aliases() {
        let devs = sample_devices();

        let (d1, cmd1) =
            extract_cross_device_target("在 workstation 上查一下今天北京天气", &devs)
                .expect("workstation");
        assert_eq!(d1.name, "workstation");
        assert_eq!(cmd1, "查一下今天北京天气");

        let (d2, cmd2) =
            extract_cross_device_target("帮我在 104 上打开百度", &devs).expect("104 alias");
        assert_eq!(d2.name, "workstation");
        assert_eq!(cmd2, "打开百度");

        let (d3, cmd3) =
            extract_cross_device_target("在 WORK-M 上向下滚", &devs).expect("WORK-M");
        assert_eq!(d3.name, "WORK-M");
        assert_eq!(cmd3, "向下滚");

        let (d4, cmd4) =
            extract_cross_device_target("帮我在小米手机上打开微信", &devs).expect("xiaomi");
        assert_eq!(d4.name, "Xiaomi-2206122SC");
        assert_eq!(cmd4, "打开微信");

        let (d5, cmd5) =
            extract_cross_device_target("在 OPPO 上打开微信", &devs).expect("oppo");
        assert_eq!(d5.name, "OPPO PKU110");
        assert_eq!(cmd5, "打开微信");

        let (d6, cmd6) =
            extract_cross_device_target("切到 workstation", &devs).expect("switch only");
        assert_eq!(d6.name, "workstation");
        assert_eq!(cmd6, "");

        assert!(extract_cross_device_target("打开微信给张三发消息", &devs).is_none());
        assert!(extract_cross_device_target("查下7900xtx 淘宝价格", &devs).is_none());
    }

    #[test]
    fn classifies_multi_device_collab_without_hijacking_single_device_commands() {
        let devs = sample_devices();

        // True multi-device collaboration -> must route to Hub orchestrator
        assert!(is_multi_device_collab_utterance(
            "把小米手机刚拍的发票照片传到 workstation 上",
            &devs
        ));
        assert!(is_multi_device_collab_utterance(
            "在 WORK-M 和 workstation 上同时跑一下测试",
            &devs
        ));
        assert!(is_multi_device_collab_utterance(
            "把电脑当前这个网页发到我手机上接着看",
            &devs
        ));
        assert!(is_multi_device_collab_utterance(
            "从手机上看下微信验证码填到电脑登录框里",
            &devs
        ));
        assert!(is_multi_device_collab_utterance(
            "把当前截图传到 workstation",
            &devs
        ));
        assert!(is_multi_device_collab_utterance(
            "把刚才那个文件发到另一台电脑",
            &devs
        ));
        assert!(!looks_like_live_action_or_lookup(
            "把电脑当前这个网页发到我手机上接着看"
        ));

        // Single-device commands -> must stay on fast single-device live_smart lane
        assert!(!is_multi_device_collab_utterance(
            "在 workstation 上查一下今天北京天气",
            &devs
        ));
        assert!(!is_multi_device_collab_utterance(
            "帮我在小米手机上打开微信给张三发消息",
            &devs
        ));
        assert!(!is_multi_device_collab_utterance("切到 workstation", &devs));
        assert!(!is_multi_device_collab_utterance("把微信甩进虚拟屏", &devs));
        assert!(!is_multi_device_collab_utterance(
            "切回微信，给文件传输助手发一句：速度测试",
            &devs
        ));
        assert!(!is_multi_device_collab_utterance(
            "在 workstation 上搜一下小米空调价格",
            &devs
        ));
        assert!(!is_multi_device_collab_utterance(
            "在小米手机上搜 104 块钱的耳机",
            &devs
        ));
    }

    #[test]
    fn filters_fillers_and_respects_pure_site_vs_search_queries() {
        assert!(is_noise_or_dismissive_filler("有有有。啊，没事。"));
        assert!(is_noise_or_dismissive_filler("嗯嗯嗯"));
        assert!(is_noise_or_dismissive_filler("算了不用了"));
        assert!(!is_noise_or_dismissive_filler("打开微信"));
        assert!(!is_noise_or_dismissive_filler("停"));

        assert_eq!(
            try_pure_site_or_url_open("打开百度", false),
            Some(("https://www.baidu.com".to_owned(), "已为你打开百度".to_owned()))
        );
        assert_eq!(
            try_pure_site_or_url_open("打开淘宝", false),
            Some(("https://www.taobao.com".to_owned(), "已为你打开淘宝".to_owned()))
        );
        // On phone, "打开淘宝" prefers native app unless browser explicitly requested
        assert_eq!(try_pure_site_or_url_open("打开淘宝", true), None);
        assert_eq!(
            try_pure_site_or_url_open("浏览器打开淘宝", true),
            Some(("https://www.taobao.com".to_owned(), "已为你打开淘宝".to_owned()))
        );
        // Multi-word search query must NOT be treated as pure homepage open
        assert_eq!(try_pure_site_or_url_open("打开百度搜索qq", false), None);

        // Single app vs complex multi-step natural language (including trailing modal particles)
        assert_eq!(try_pure_single_app_open("打开微信", false).as_deref(), Some("微信"));
        assert_eq!(try_pure_single_app_open("帮我打开微信吧。", false).as_deref(), Some("微信"));
        assert_eq!(try_pure_single_app_open("帮我打开微信一下", false).as_deref(), Some("微信"));
        assert_eq!(try_pure_single_app_open("打开贴吧", false).as_deref(), Some("贴吧"));
        assert_eq!(
            try_pure_site_or_url_open("帮我打开百度吧。", false),
            Some(("https://www.baidu.com".to_owned(), "已为你打开百度".to_owned()))
        );
        assert_eq!(try_pure_single_app_open("打开微信给张三发消息", false), None);
    }

    #[test]
    fn pure_dsl_check_distinguishes_dsl_from_natural_language() {
        assert!(is_pure_dsl_input("click 400 300"));
        assert!(is_pure_dsl_input("open \"微信\""));
        assert!(is_pure_dsl_input("circle 420 260 40 \"这里\""));
        assert!(!is_pure_dsl_input("scroll down"));
        assert!(!is_pure_dsl_input("打开微信给张三发消息"));
        assert!(!is_pure_dsl_input("在 workstation 上查天气"));
    }

    #[test]
    fn inject_display_param_adds_display_for_desktop_actions_only() {
        let desktop_call = inject_display_param_for_action(
            "desktop.open_url",
            json!({ "url": "https://www.baidu.com" }),
            Some("@virtual"),
        );
        assert_eq!(desktop_call["display"], "@virtual");

        let explicit_call = inject_display_param_for_action(
            "browser.cdp",
            json!({ "op": "open", "display": "HDMI-A-1" }),
            Some("@virtual"),
        );
        assert_eq!(explicit_call["display"], "HDMI-A-1");

        let input_call = inject_display_param_for_action(
            "input.action",
            json!({ "kind": "mouse", "action": "move", "x": 640, "y": 465 }),
            Some("ISO-X11"),
        );
        assert_eq!(input_call["display"], "ISO-X11");

        let clip_call = inject_display_param_for_action(
            "clipboard.set",
            json!({ "text": "hello" }),
            Some("ISO-X11"),
        );
        assert_eq!(clip_call["display"], "ISO-X11");

        let non_desktop = inject_display_param_for_action(
            "android.input",
            json!({ "operation": "home" }),
            Some("@virtual"),
        );
        assert!(non_desktop.get("display").is_none());

        assert!(matches!(
            ControlMode::Background,
            ControlMode::Background | ControlMode::Drive
        ));
    }

    #[test]
    fn visual_motor_fast_path_matches_desktop_drag_and_explicit_prefixes() {
        assert_eq!(
            try_visual_motor_fast_path("帮我把曝光滑块拖到80%", false).as_deref(),
            Some("把曝光滑块拖到80%")
        );
        assert_eq!(
            try_visual_motor_fast_path("拖动时间轴进度条到45秒", false).as_deref(),
            Some("拖动时间轴进度条到45秒")
        );
        assert_eq!(
            try_visual_motor_fast_path("用视觉小脑点击右上角导出按钮", false).as_deref(),
            Some("点击右上角导出按钮")
        );
        assert_eq!(try_visual_motor_fast_path("把音量滑块拖到80%", true), None);
        assert_eq!(try_visual_motor_fast_path("打开微信给张三发消息", false), None);
    }

    #[test]
    fn handles_resume_presence_noise_and_bare_noun_guards() {
        assert_eq!(collapse_repeated_short_phrase("继续，继续。"), "继续");
        assert_eq!(collapse_repeated_short_phrase("停，停！"), "停");
        assert!(is_resume_agent_command("继续，继续。"));
        assert!(is_resume_agent_command("交还AI"));
        assert!(is_resume_agent_command("恢复控制"));
        assert!(!is_resume_agent_command("继续往下滚"));
        // fb_84e28511ac4f: the two resume semantics must be distinguishable from the
        // spoken phrase alone, so the reply can tell the user which action happened.
        assert_eq!(
            classify_resume_command("继续，继续。"),
            Some(ResumeIntent::ContinueTask)
        );
        assert_eq!(
            classify_resume_command("继续吧"),
            Some(ResumeIntent::ContinueTask)
        );
        assert_eq!(
            classify_resume_command("resume"),
            Some(ResumeIntent::ContinueTask)
        );
        assert_eq!(
            classify_resume_command("恢复"),
            Some(ResumeIntent::ContinueTask)
        );
        assert_eq!(
            classify_resume_command("交还AI"),
            Some(ResumeIntent::HandBackControl)
        );
        assert_eq!(
            classify_resume_command("解除急停"),
            Some(ResumeIntent::HandBackControl)
        );
        assert_eq!(
            classify_resume_command("恢复控制"),
            Some(ResumeIntent::HandBackControl)
        );
        assert_eq!(classify_resume_command("继续往下滚"), None);

        assert!(match_presence_ping_reply("你还在吗？").is_some());
        assert!(match_presence_ping_reply("听得到吗").is_some());
        assert!(match_presence_ping_reply("打开微信").is_none());

        assert!(is_noise_or_dismissive_filler("喂呀，喂呀。自己"));
        assert!(!is_noise_or_dismissive_filler("你还在吗？"));
        assert!(!is_noise_or_dismissive_filler("继续，继续。"));

        assert!(is_bare_unanchored_fragment("中国共产党。"));
        assert!(is_bare_unanchored_fragment("太味精"));
        assert!(!is_bare_unanchored_fragment("小牛。"));
        assert!(!is_bare_unanchored_fragment("傻妞。"));
        assert!(is_bare_wake_call("小牛。"));
        assert!(is_bare_wake_call("嘿，傻妞"));
        assert!(!is_bare_wake_call("小牛，帮我打开微信"));
        assert!(!is_bare_unanchored_fragment("今天天气怎么样？"));
        assert!(!is_bare_unanchored_fragment("查一下中国共产党"));
        assert!(!is_bare_unanchored_fragment("打开微信"));
        assert!(!is_bare_unanchored_fragment("百度"));

        assert!(looks_like_live_action_or_lookup("继续，继续。"));
        assert!(looks_like_live_action_or_lookup("打开微信。"));
        assert!(looks_like_live_action_or_lookup("登录了吗？"));
        assert!(!looks_like_live_action_or_lookup("讲个笑话"));
        // Conversational queries, lookups, summaries, and smart-home commands must stay with the main hub brain
        assert!(!looks_like_live_action_or_lookup("帮我查一下今天深圳天气"));
        assert!(!looks_like_live_action_or_lookup("帮我总结一下刚才聊的内容"));
        assert!(!looks_like_live_action_or_lookup("告诉我现在项目进度怎么样"));
        assert!(!looks_like_live_action_or_lookup("看看我小米风扇开着吗"));
        assert!(!looks_like_live_action_or_lookup("帮我打开风扇"));
        assert!(!looks_like_live_action_or_lookup("把客厅空调关掉"));
        assert!(!looks_like_live_action_or_lookup("查找一下这段代码的报错原因"));

        // Compound "打开微信，登录" must NOT be greedily swallowed as single app name "微信，登录"
        assert_eq!(try_pure_single_app_open("打开微信", false), Some("微信".to_owned()));
        assert_eq!(try_pure_single_app_open("打开微信，登录", false), None);
        assert_eq!(try_pure_single_app_open("打开微信登录", false), None);
        assert_eq!(
            extract_leading_app_to_launch("打开微信，登录", false),
            Some("微信".to_owned())
        );
        assert_eq!(
            extract_leading_app_to_launch("切回微信，给文件传输助手发一句：速度测试", false),
            Some("微信".to_owned())
        );
        assert_eq!(try_pure_single_app_open("切回微信", false), Some("微信".to_owned()));
        assert!(looks_like_live_action_or_lookup("切到隔离屏"));
        assert!(looks_like_live_action_or_lookup("切回微信，给文件传输助手发一句：速度测试"));
        assert!(looks_like_live_action_or_lookup("我想听音乐"));

        // Screen-status inspection detector
        assert!(is_screen_status_question("登录了吗？"));
        assert!(is_screen_status_question("微信，你都登录了没有？"));
        assert!(is_screen_status_question("屏幕上现在是什么？"));
        assert!(is_screen_status_question("二维码出来了吗"));
        assert!(!is_screen_status_question("打开微信"));
        assert!(!is_screen_status_question("今天天气怎么样"));
    }

    #[tokio::test]
    async fn smart_chat_routes_through_shaniu_intelligence_hub_main() {
        use std::path::PathBuf;

        use async_trait::async_trait;

        use crate::{
            capability::CapabilityRegistry,
            devices::DeviceHub,
            domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
            llm::{AcpRuntime, CompletionRequest, CompletionResponse, EventSink, LlmError},
            memory::MemoryStore,
            runtime::CompactPolicy,
        };

        struct RouterChatLlm;
        #[async_trait]
        impl LlmClient for RouterChatLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                Ok(CompletionResponse {
                    id: "router-chat".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: r#"{"route":"chat","target_device":"","reply":""}"#.into(),
                    ..Default::default()
                })
            }
        }

        struct ShaniuHubLlm;
        #[async_trait]
        impl LlmClient for ShaniuHubLlm {
            async fn complete(
                &self,
                req: CompletionRequest,
                _events: Option<EventSink>,
                _cancel: Option<&mut watch::Receiver<bool>>,
            ) -> Result<CompletionResponse, LlmError> {
                Ok(CompletionResponse {
                    id: "shaniu-hub".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "我是傻妞，已经和桌宠打通了。".into(),
                    ..Default::default()
                })
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let mut hub = agents.get(HUB_AGENT_ID).unwrap();
        hub.name = "傻妞".to_owned();
        agents.save(&hub).unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let runtime = Runtime::with_custom_client(
            Arc::new(ShaniuHubLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions.clone(),
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        );
        let devices = DeviceHub::in_memory().expect("device hub");
        let provider = Arc::new(DeviceControlToolProvider::new(devices, None));
        let (_tx, cancel_rx) = watch::channel(false);

        let result = run_smart_live_command(
            Arc::new(RouterChatLlm),
            runtime,
            provider,
            "local",
            "你是谁？",
            0,
            None,
            None,
            true,
            cancel_rx,
            None,
            |_| {},
        )
        .await
        .expect("hub chat result");

        assert_eq!(result["ok"], true);
        assert_eq!(result["source"], "hub_chat");
        assert_eq!(result["agent_id"], HUB_AGENT_ID);
        assert_eq!(result["session_id"], MAIN_SESSION_ID);
        assert_eq!(result["reply"], "我是傻妞，已经和桌宠打通了。");

        let main = sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
        assert!(
            main.entries
                .iter()
                .any(|e| e.content.contains("你是谁？")),
            "expected user message persisted in intelligence-hub/main"
        );
        assert!(
            main.entries
                .iter()
                .any(|e| e.content.contains("我是傻妞，已经和桌宠打通了。")),
            "expected Shaniu reply persisted in intelligence-hub/main"
        );
    }
}
