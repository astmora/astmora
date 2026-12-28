//! Cross-platform visible Chrome DevTools Protocol (CDP) driver (`browser.cdp`) and
//! Mesh-unified 8-round closed-loop browser agent (`run_mesh_browser_agent`).
//!
//! - `execute_local_browser_cdp` runs locally on any desktop node (Linux / Windows / macOS),
//!   automatically launches or attaches to a real visible Chrome/Edge window (`127.0.0.1:9222`),
//!   and is registered into `astmora-control` so remote Mesh peers can drive it identically.
//! - `run_mesh_browser_agent` orchestrates DOM snapshots, `/api/llm` planning (with `repair_llm_json`
//!   and 1-shot retry), 30s `LiveConfirmBroker` Confirm Pills, and `target="_blank"` tab tracking
//!   over generic `invoke_rpc("browser.cdp", ...)` calls.

use std::{
    collections::HashSet,
    future::Future,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use chrono::Utc;
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::{
    net::TcpStream,
    sync::{mpsc, watch, Mutex as AsyncMutex},
    time::sleep,
};
use tokio_tungstenite::{
    connect_async, tungstenite::Message as WsMsg, MaybeTlsStream, WebSocketStream,
};
use uuid::Uuid;

use crate::{
    devices::{
        live_control::{
            ConfirmRequest, LiveConfirmBroker, LiveMetricsStore, SixClocksRecord,
        },
        live_planner::LivePlannerEvent,
        takeover::DeviceTakeoverArbiter,
    },
    llm::{CompletionRequest, LlmClient, LlmMessage},
};

pub const DEFAULT_CDP_PORT: u16 = 9222;
const MAX_SNAPSHOT_ELEMENTS: usize = 85;
const MAX_PAGE_TEXT_CHARS: usize = 1_800;
const MAX_AGENT_ROUNDS: usize = 8;

const FIND_ASTMORA_ELEMENT_JS: &str = r#"const findAstmoraElement = (targetId) => {
  const sel = '[data-astmora-id="' + targetId + '"]';
  const walk = (root, chain) => {
    try {
      const hit = root.querySelector(sel);
      if (hit) return { el: hit, frameChain: chain };
    } catch (_) {}
    try {
      const iframes = root.querySelectorAll('iframe');
      for (const ifr of iframes) {
        try {
          const fdoc = ifr.contentDocument;
          if (fdoc) {
            const frHit = walk(fdoc, chain.concat(ifr));
            if (frHit) return frHit;
          }
        } catch (_) {}
      }
    } catch (_) {}
    try {
      const all = root.querySelectorAll('*');
      for (const node of all) {
        if (node.shadowRoot) {
          const srHit = walk(node.shadowRoot, chain);
          if (srHit) return srHit;
        }
      }
    } catch (_) {}
    return null;
  };
  return walk(document, []);
};"#;

const BROWSER_AGENT_SYSTEM_PROMPT: &str = r#"你是 Astmora 自主闭环网页操作助手，控制桌面上的真实 Chrome 浏览器。
每轮我会给你当前标签页 URL、标题、带 [id] 编号的可交互元素列表、页面可见文字摘要，以及已完成的历史步骤。
你必须严格只输出一个 JSON 对象，不要 Markdown 代码块、不要额外解释！

允许的 JSON 动作格式（每次只输出一个）：
1. 打开网址: {"op":"open","url":"https://...","note":"打开目标网站"}
2. 点击元素: {"op":"click","id":12,"note":"点击哪个按钮或链接"}
3. 输入文本: {"op":"type","id":1,"text":"搜索词","submit":true,"note":"输入并提交"}
4. 滚动页面: {"op":"scroll","direction":"down","px":650,"note":"向下滚动查看更多"}
   (direction 可选: down / up / top / bottom)
5. 浏览器导航: {"op":"back","note":"后退"} / {"op":"forward","note":"前进"} / {"op":"reload","note":"刷新"}
6. 标签页管理: {"op":"new_tab","url":"https://...","note":"新开标签页"} / {"op":"switch_tab","index":0,"note":"切标签"} / {"op":"close_tab","note":"关闭当前标签"} / {"op":"close_tab","index":1,"note":"按序号关指定标签"} / {"op":"close_tab","title":"京东","note":"按标题关键词关指定标签"}
7. 按键/等待: {"op":"key","key":"Enter","note":"按回车"} / {"op":"wait","ms":800,"note":"等待加载"}
8. 完成汇报: {"op":"done","summary":"用1~2句自然简洁中文汇报最终结果或页面查到的关键信息"}

严格规则：
- 本系统是闭环循环：点击或输入提交后页面会跳转或打开新标签页，你必须在本轮只输出点击/输入动作，下一轮系统会自动把最新页面和新标签页交给你看！
- 对于播放/暂停/点赞/开关等状态切换按钮，如果上一轮已经点击成功且页面或播放器状态已开始响应，直接输出 {"op":"done","summary":"..."} 结束任务，切勿重复点击导致刚开启又被点关闭！
- 只有用户要求的所有操作都已完成、或当前页面已经可以直接回答用户要查的信息时，才输出 {"op":"done","summary":"..."}。
- 如果在百度/谷歌搜索结果页看不到想要的内容，可先 {"op":"scroll","direction":"down","px":650} 再看。
- 涉及支付、下单、转账、删除、密码、验证码时要谨慎核对目标元素。
- 若淘宝、京东、小红书等网站弹出登录框、滑块或验证码拦截而无法查看内容，严禁尝试绕过或死循环点登录，请直接用 {"op":"open","url":"https://www.baidu.com/s?wd=..."} 转去百度检索公开评测与参考报价，或当用户明确要本人账号数据时用 {"op":"done","summary":"目标页面需要登录验证，请先在浏览器中手动登录后再试"}。
- JSON 字符串值内部严禁出现英文双引号 `"`，如需引用关键词请一律用中文「」，且字符串内禁止换行。"#;

pub fn cdp_port() -> u16 {
    std::env::var("ASTMORA_PET_CDP_PORT")
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok())
        .filter(|p| *p >= 1024)
        .unwrap_or(DEFAULT_CDP_PORT)
}

pub fn cdp_http_base() -> String {
    format!("http://127.0.0.1:{}", cdp_port())
}

pub fn cdp_profile_dir() -> PathBuf {
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(local).join("astmora-pet").join("chrome-cdp");
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    home.join(".local")
        .join("share")
        .join("astmora-pet")
        .join("chrome-cdp")
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CdpTab {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(rename = "webSocketDebuggerUrl", default)]
    pub ws_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DomElement {
    pub id: u32,
    pub tag: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub placeholder: String,
    #[serde(default)]
    pub href: String,
    #[serde(default)]
    pub value: String,
    pub cx: f64,
    pub cy: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DomSnapshot {
    pub url: String,
    pub title: String,
    pub scroll_y: f64,
    pub scroll_h: f64,
    pub view_w: f64,
    pub view_h: f64,
    pub elements: Vec<DomElement>,
    pub page_text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SmartIntentDecision {
    BrowserTask {
        start_url: Option<String>,
        goal: String,
    },
    BrowserOpen {
        url: String,
        speak_hint: String,
    },
    DeviceAction {
        instruction: String,
    },
    MotorAction {
        objective: String,
    },
    ChatReply {
        reply: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmartRouterOutput {
    pub target_device: Option<String>,
    pub decision: SmartIntentDecision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserAction {
    Open { url: String, note: String },
    Click { id: u32, note: String },
    Type { id: u32, text: String, submit: bool, note: String },
    Scroll { direction: String, px: i64, note: String },
    Back { note: String },
    Forward { note: String },
    Reload { note: String },
    NewTab { url: String, note: String },
    SwitchTab { index: usize, note: String },
    CloseTab { note: String },
    Key { key: String, note: String },
    Wait { ms: u64, note: String },
    Done { summary: String },
}

impl BrowserAction {
    pub fn short_label(&self) -> String {
        match self {
            Self::Open { url, note } => non_empty_or(note, &format!("打开 {url}")),
            Self::Click { id, note } => non_empty_or(note, &format!("点击 #{id}")),
            Self::Type { id, text, note, .. } => {
                non_empty_or(note, &format!("在 #{id} 输入「{text}」"))
            }
            Self::Scroll { direction, note, .. } => {
                non_empty_or(note, &format!("滚动页面 ({direction})"))
            }
            Self::Back { note } => non_empty_or(note, "页面后退"),
            Self::Forward { note } => non_empty_or(note, "页面前进"),
            Self::Reload { note } => non_empty_or(note, "刷新页面"),
            Self::NewTab { url, note } => non_empty_or(note, &format!("新开标签页 {url}")),
            Self::SwitchTab { index, note } => {
                non_empty_or(note, &format!("切换到第 {} 个标签页", index + 1))
            }
            Self::CloseTab { note } => non_empty_or(note, "关闭当前标签页"),
            Self::Key { key, note } => non_empty_or(note, &format!("按键 {key}")),
            Self::Wait { ms, note } => non_empty_or(note, &format!("等待 {ms}ms")),
            Self::Done { summary } => summary.clone(),
        }
    }
}

fn non_empty_or(s: &str, fallback: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        fallback.to_owned()
    } else {
        t.to_owned()
    }
}

fn find_chrome_executable() -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        for candidate in [
            "/opt/google/chrome/chrome",
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/microsoft-edge",
        ] {
            if Path::new(candidate).exists() {
                return PathBuf::from(candidate);
            }
        }
        PathBuf::from("google-chrome")
    }
    #[cfg(target_os = "macos")]
    {
        for candidate in [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ] {
            if Path::new(candidate).exists() {
                return PathBuf::from(candidate);
            }
        }
        PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
    }
    #[cfg(windows)]
    {
        let mut candidates: Vec<PathBuf> = Vec::new();
        for env_key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Some(root) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
                let base = PathBuf::from(root);
                candidates.push(base.join(r"Google\Chrome\Application\chrome.exe"));
                candidates.push(base.join(r"Microsoft\Edge\Application\msedge.exe"));
            }
        }
        for p in candidates {
            if p.exists() {
                return p;
            }
        }
        PathBuf::from("chrome.exe")
    }
}

fn url_encode_simple(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

pub fn sanitize_http_url(raw: &str) -> Option<String> {
    let clean = raw
        .trim()
        .trim_matches(|c| c == '"' || c == '\'' || c == '`');
    let lower = clean.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    if clean.contains('\r') || clean.contains('\n') {
        return None;
    }
    Some(clean.replace(' ', "%20"))
}

fn shared_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn active_tab_slot() -> &'static AsyncMutex<Option<String>> {
    static SLOT: OnceLock<AsyncMutex<Option<String>>> = OnceLock::new();
    SLOT.get_or_init(|| AsyncMutex::new(None))
}

fn browser_launch_lock() -> &'static AsyncMutex<()> {
    static LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| AsyncMutex::new(()))
}

pub async fn is_cdp_alive(http: &reqwest::Client) -> bool {
    let url = format!("{}/json/version", cdp_http_base());
    matches!(
        http.get(url).timeout(Duration::from_millis(550)).send().await,
        Ok(resp) if resp.status().is_success()
    )
}

fn find_cdp_chrome_pids(port: u16) -> Vec<u32> {
    #[cfg(target_os = "linux")]
    {
        let needle = format!("--remote-debugging-port={port}");
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for ent in entries.flatten() {
                let Ok(pid) = ent.file_name().to_string_lossy().parse::<u32>() else {
                    continue;
                };
                let Ok(raw) = std::fs::read(ent.path().join("cmdline")) else {
                    continue;
                };
                let cmdline = String::from_utf8_lossy(&raw);
                if cmdline.contains(&needle) && !cmdline.contains("--type=") {
                    out.push(pid);
                }
            }
        }
        out
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = port;
        Vec::new()
    }
}

async fn ensure_cdp_windows_on_virtual_display(display_name: &str, retry_for_new: bool) {
    let disp = display_name.trim().to_owned();
    if disp.is_empty() {
        return;
    }
    let port = cdp_port();
    let max_attempts = if retry_for_new { 8 } else { 1 };
    for attempt in 0..max_attempts {
        if attempt > 0 {
            sleep(Duration::from_millis(200)).await;
        }
        let disp_c = disp.clone();
        let moved = tokio::task::spawn_blocking(move || {
            let mut total = 0usize;
            for pid in find_cdp_chrome_pids(port) {
                total += astmora_control::move_pid_windows_to_display(pid, &disp_c);
            }
            total
        })
        .await
        .unwrap_or(0);
        if moved > 0 || !retry_for_new {
            break;
        }
    }
}

pub async fn ensure_visible_cdp_browser(
    http: &reqwest::Client,
    initial_url: Option<&str>,
    virtual_info: Option<&(String, i32, i32, u32, u32)>,
) -> Result<(), String> {
    let _guard = browser_launch_lock().lock().await;
    if is_cdp_alive(http).await {
        if let Some((vname, ..)) = virtual_info {
            if !astmora_control::isolated_x11::is_isolated_display_alias(Some(vname)) {
                ensure_cdp_windows_on_virtual_display(vname, false).await;
            }
        }
        return Ok(());
    }

    let profile_dir = cdp_profile_dir();
    if let Err(e) = std::fs::create_dir_all(&profile_dir) {
        return Err(format!("创建浏览器配置目录失败: {e}"));
    }

    let chrome_bin = find_chrome_executable();
    let start_url = initial_url
        .and_then(sanitize_http_url)
        .unwrap_or_else(|| "https://www.baidu.com".to_owned());

    let port_arg = format!("--remote-debugging-port={}", cdp_port());
    let profile_arg = format!("--user-data-dir={}", profile_dir.display());

    let mut cmd = Command::new(&chrome_bin);
    let in_isolated_x11 = cfg!(target_os = "linux")
        && virtual_info.is_some_and(|(vname, ..)| {
            astmora_control::isolated_x11::is_isolated_display_alias(Some(vname))
        });
    let in_isolated_win = cfg!(windows)
        && virtual_info.is_some_and(|(vname, ..)| {
            astmora_control::isolated_win::is_isolated_win_alias(Some(vname))
                || astmora_control::isolated_x11::is_isolated_display_alias(Some(vname))
        });
    if in_isolated_x11 {
        astmora_control::isolated_x11::apply_isolated_std_env(&mut cmd);
    } else {
        astmora_control::apply_desktop_gui_env(&mut cmd);
    }

    let mut args = vec![
        port_arg,
        "--remote-allow-origins=*".to_owned(),
        profile_arg,
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--new-window".to_owned(),
    ];

    if in_isolated_win {
        args.push("--disable-gpu".to_owned());
        args.push("--disable-gpu-compositing".to_owned());
    }

    if let Some((_, vx, vy, vw, vh)) = virtual_info {
        args.push(format!("--window-position={vx},{vy}"));
        args.push(format!("--window-size={},{}", (*vw).max(800), (*vh).max(600)));
    }

    #[cfg(target_os = "linux")]
    {
        if in_isolated_x11 {
            args.push("--ozone-platform=x11".to_owned());
        } else {
            let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
                || cmd
                    .get_envs()
                    .any(|(k, v)| k == "WAYLAND_DISPLAY" && v.is_some_and(|x| !x.is_empty()));
            if has_wayland {
                args.push("--ozone-platform=wayland".to_owned());
            } else {
                args.push("--ozone-platform-hint=auto".to_owned());
            }
        }
    }

    args.push(start_url);

    // On Linux ISO-X11, launch Chrome inside its own systemd user unit so browser tabs and
    // logins survive `astmora-server` restarts and are continuously reused by all agents.
    #[cfg(target_os = "linux")]
    let spawned_via_systemd = if in_isolated_x11 {
        let disp = astmora_control::isolated_x11::display_str();
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let unit = format!("astmora-iso-chrome-{ts}");
        let chrome_str = chrome_bin.to_string_lossy().into_owned();
        Command::new("systemd-run")
            .args([
                "--user",
                "--collect",
                "--quiet",
                &format!("--unit={unit}"),
                "--",
                "/usr/bin/env",
                "-u",
                "WAYLAND_DISPLAY",
                "-u",
                "NIRI_SOCKET",
                "-u",
                "XDG_SESSION_TYPE",
                &format!("DISPLAY={disp}"),
                "GDK_BACKEND=x11",
                "QT_QPA_PLATFORM=xcb",
                &chrome_str,
            ])
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    } else {
        false
    };
    #[cfg(not(target_os = "linux"))]
    let spawned_via_systemd = false;

    let spawned_in_isolated_win = if in_isolated_win {
        astmora_control::isolated_win::spawn_process_in_isolated(&chrome_bin, &args).is_ok()
    } else {
        false
    };

    let mut spawned_win_pid: Option<u32> = None;
    if !spawned_via_systemd && !spawned_in_isolated_win {
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("无法启动可见浏览器 ({}): {e}", chrome_bin.display()))?;
        spawned_win_pid = Some(child.id());

        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }

    for _ in 0..40 {
        sleep(Duration::from_millis(150)).await;
        if is_cdp_alive(http).await {
            if let Some((vname, ..)) = virtual_info {
                if !in_isolated_x11 && !in_isolated_win {
                    ensure_cdp_windows_on_virtual_display(vname, true).await;
                    if let Some(pid) = spawned_win_pid {
                        let disp_c = vname.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            astmora_control::move_pid_windows_to_display(pid, &disp_c);
                        })
                        .await;
                    }
                }
            }
            return Ok(());
        }
    }

    Err("启动可见浏览器超时，CDP 端口未就绪".to_owned())
}

pub async fn list_page_tabs(http: &reqwest::Client) -> Result<Vec<CdpTab>, String> {
    let url = format!("{}/json/list", cdp_http_base());
    let resp = http
        .get(url)
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .map_err(|e| format!("查询浏览器标签页失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("浏览器标签接口返回 {}", resp.status()));
    }
    let all: Vec<CdpTab> = resp
        .json()
        .await
        .map_err(|e| format!("解析标签页列表失败: {e}"))?;
    Ok(all
        .into_iter()
        .filter(|t| {
            t.kind == "page"
                && t.ws_url.is_some()
                && !t.url.starts_with("devtools://")
                && !t.url.starts_with("chrome-extension://")
        })
        .collect())
}

pub async fn open_new_tab(http: &reqwest::Client, target_url: &str) -> Result<CdpTab, String> {
    let endpoint = format!("{}/json/new?{}", cdp_http_base(), url_encode_simple(target_url));
    let resp = match http.put(&endpoint).timeout(Duration::from_secs(4)).send().await {
        Ok(r) if r.status().is_success() => r,
        _ => http
            .get(&endpoint)
            .timeout(Duration::from_secs(4))
            .send()
            .await
            .map_err(|e| format!("新建标签页失败: {e}"))?,
    };
    if !resp.status().is_success() {
        return Err(format!("新建标签页失败: HTTP {}", resp.status()));
    }
    resp.json::<CdpTab>()
        .await
        .map_err(|e| format!("解析新标签页失败: {e}"))
}

pub async fn activate_tab(http: &reqwest::Client, tab_id: &str) -> Result<(), String> {
    let url = format!("{}/json/activate/{tab_id}", cdp_http_base());
    let _ = http.get(url).timeout(Duration::from_secs(2)).send().await;
    Ok(())
}

pub async fn close_tab(http: &reqwest::Client, tab_id: &str) -> Result<(), String> {
    let url = format!("{}/json/close/{tab_id}", cdp_http_base());
    let resp = http
        .get(url)
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .map_err(|e| format!("关闭标签页失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("关闭标签页失败: HTTP {}", resp.status()));
    }
    Ok(())
}

type CdpStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub struct CdpPageSession {
    ws_tx: futures::stream::SplitSink<CdpStream, WsMsg>,
    ws_rx: futures::stream::SplitStream<CdpStream>,
    next_id: u64,
}

impl CdpPageSession {
    pub async fn connect(ws_url: &str) -> Result<Self, String> {
        let (stream, _) = tokio::time::timeout(Duration::from_secs(4), connect_async(ws_url))
            .await
            .map_err(|_| "连接浏览器页面 CDP 超时".to_owned())?
            .map_err(|e| format!("连接浏览器页面 CDP 失败: {e}"))?;
        let (ws_tx, ws_rx) = stream.split();
        let mut sess = Self {
            ws_tx,
            ws_rx,
            next_id: 1,
        };
        let _ = sess.send_cmd("Page.enable", json!({})).await;
        Ok(sess)
    }

    pub async fn send_cmd(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let msg = json!({
            "id": id,
            "method": method,
            "params": params,
        })
        .to_string();
        self.ws_tx
            .send(WsMsg::Text(msg.into()))
            .await
            .map_err(|e| format!("发送 CDP 命令 {method} 失败: {e}"))?;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!("CDP 命令 {method} 超时"));
            }
            let next_msg = tokio::time::timeout(remaining, self.ws_rx.next())
                .await
                .map_err(|_| format!("CDP 命令 {method} 响应超时"))?;
            match next_msg {
                Some(Ok(WsMsg::Text(raw))) => {
                    let Ok(val) = serde_json::from_str::<Value>(raw.as_str()) else {
                        continue;
                    };
                    if val.get("id").and_then(Value::as_u64) == Some(id) {
                        if let Some(err) = val.get("error") {
                            let emsg = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("CDP error");
                            return Err(format!("{method}: {emsg}"));
                        }
                        return Ok(val.get("result").cloned().unwrap_or_else(|| json!({})));
                    }
                }
                Some(Ok(WsMsg::Ping(p))) => {
                    let _ = self.ws_tx.send(WsMsg::Pong(p)).await;
                }
                Some(Ok(WsMsg::Close(_))) | None => {
                    return Err("CDP 页面连接已关闭".to_owned());
                }
                Some(Err(e)) => {
                    return Err(format!("CDP 读取错误: {e}"));
                }
                _ => {}
            }
        }
    }

    pub async fn eval_json(&mut self, expression: &str) -> Result<Value, String> {
        let res = self
            .send_cmd(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                }),
            )
            .await?;
        if let Some(exc) = res.get("exceptionDetails") {
            let desc = exc
                .get("exception")
                .and_then(|e| e.get("description"))
                .or_else(|| exc.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("JS 执行异常");
            return Err(desc.to_owned());
        }
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    pub async fn bring_to_front(&mut self) -> Result<(), String> {
        let _ = self.send_cmd("Page.bringToFront", json!({})).await?;
        Ok(())
    }

    pub async fn wait_dom_settled(&mut self, max_wait_ms: u64) {
        let steps = (max_wait_ms / 160).max(1);
        let ready_js = r#"(() => {
  const topSt = document.readyState;
  if (topSt !== 'interactive' && topSt !== 'complete') return false;
  for (const ifr of document.querySelectorAll('iframe')) {
    const r = ifr.getBoundingClientRect();
    if (r.width < 12 || r.height < 12) continue;
    const src = (ifr.getAttribute('src') || '').trim();
    if (!src) continue;
    try {
      const fdoc = ifr.contentDocument;
      if (fdoc && fdoc.readyState !== 'interactive' && fdoc.readyState !== 'complete') {
        return false;
      }
    } catch (_) {}
  }
  return true;
})()"#;
        for _ in 0..steps {
            if let Ok(Value::Bool(true)) = self.eval_json(ready_js).await {
                return;
            }
            sleep(Duration::from_millis(160)).await;
        }
    }

    pub async fn navigate(&mut self, url: &str) -> Result<(), String> {
        let _ = self.send_cmd("Page.navigate", json!({ "url": url })).await?;
        sleep(Duration::from_millis(280)).await;
        self.wait_dom_settled(3_200).await;
        Ok(())
    }

    pub async fn snapshot_dom(&mut self) -> Result<DomSnapshot, String> {
        let js = r#"(() => {
  const viewW = window.innerWidth || document.documentElement.clientWidth || 1280;
  const viewH = window.innerHeight || document.documentElement.clientHeight || 800;
  const selectors = 'a[href],button,input:not([type="hidden"]),textarea,select,[role="button"],[role="link"],[role="tab"],[role="textbox"],[role="menuitem"],[contenteditable="true"],[onclick],[data-res-action],[data-action]';

  const clearIds = (root) => {
    try {
      root.querySelectorAll('[data-astmora-id]').forEach(el => el.removeAttribute('data-astmora-id'));
    } catch (_) {}
    try {
      root.querySelectorAll('iframe').forEach(ifr => {
        try { if (ifr.contentDocument) clearIds(ifr.contentDocument); } catch (_) {}
      });
    } catch (_) {}
    try {
      root.querySelectorAll('*').forEach(node => {
        if (node.shadowRoot) clearIds(node.shadowRoot);
      });
    } catch (_) {}
  };
  clearIds(document);

  const seen = new Set();
  const candidates = [];
  const textParts = [];
  let bestScrollFrame = null;

  const pushText = (doc) => {
    try {
      if (doc && doc.body) {
        const t = (doc.body.innerText || '').replace(/\s+/g, ' ').trim();
        if (t) textParts.push(t);
      }
    } catch (_) {}
  };
  pushText(document);

  const collect = (root, win, offX, offY, clipW, clipH, inFrame) => {
    let rawNodes = [];
    try {
      rawNodes = Array.from(root.querySelectorAll(selectors));
    } catch (_) {}
    for (const el of rawNodes) {
      if (seen.has(el)) continue;
      seen.add(el);
      const rect = el.getBoundingClientRect();
      if (rect.width < 6 || rect.height < 6) continue;
      let style;
      try {
        style = win.getComputedStyle(el);
      } catch (_) {
        continue;
      }
      if (!style || style.display === 'none' || style.visibility === 'hidden' || parseFloat(style.opacity || '1') <= 0.02) continue;
      if (inFrame && (rect.right < 0 || rect.left > clipW)) continue;
      const topLeft = offX + rect.left;
      const topTop = offY + rect.top;
      const topRight = topLeft + rect.width;
      const topBottom = topTop + rect.height;
      if (topRight < 0 || topLeft > viewW) continue;

      const tag = (el.tagName || '').toLowerCase();
      const resAction = (el.getAttribute('data-res-action') || el.getAttribute('data-action') || '').trim();
      const role = (el.getAttribute('role') || el.getAttribute('type') || (resAction ? 'button' : '')).toLowerCase();
      let text = (el.innerText || el.getAttribute('aria-label') || el.getAttribute('title') || el.getAttribute('alt') || (tag === 'input' ? el.value : '') || '').replace(/\s+/g, ' ').trim();
      if (!text && resAction) {
        const row = el.closest('tr,li,.f-cb,.m-info');
        const actLabel = resAction === 'play' ? '播放' : resAction;
        let ctx = '';
        if (row) {
          const titled = row.querySelector('b[title],a[title]');
          const rawTitled = titled ? (titled.getAttribute('title') || '') : '';
          ctx = (rawTitled || row.innerText || '').replace(/\s+/g, ' ').trim().slice(0, 36);
        }
        text = ctx ? (actLabel + ' ' + ctx) : actLabel;
      }
      if (!text) {
        text = (el.textContent || '').replace(/\s+/g, ' ').trim();
      }
      text = text.slice(0, 72);

      const lblEl = (el.labels && el.labels[0]) || (el.parentElement && el.parentElement.querySelector('label'));
      const lblText = lblEl ? (lblEl.innerText || '') : '';
      const placeholder = (el.getAttribute('placeholder') || el.getAttribute('aria-label') || lblText || el.getAttribute('name') || ((tag === 'input' || tag === 'textarea') ? el.id : '') || '').replace(/\s+/g, ' ').trim().slice(0, 40);
      const href = (el.getAttribute('href') || '').trim().slice(0, 96);
      const val = (tag === 'input' || tag === 'textarea' || tag === 'select') ? String(el.value || '').slice(0, 48) : '';
      const isInput = tag === 'input' || tag === 'textarea' || tag === 'select' || role === 'textbox' || el.isContentEditable;
      if (!text && !placeholder && !val && !isInput) continue;

      const inViewport = topBottom > 0 && topTop < viewH && (!inFrame || (rect.bottom > 0 && rect.top < clipH));
      candidates.push({
        el,
        topLeft,
        topTop,
        w: rect.width,
        h: rect.height,
        tag,
        role,
        text,
        placeholder,
        href,
        value: val,
        inViewport,
      });
    }

    try {
      const iframes = root.querySelectorAll('iframe');
      for (const ifr of iframes) {
        let fStyle;
        try { fStyle = win.getComputedStyle(ifr); } catch (_) { continue; }
        if (!fStyle || fStyle.display === 'none' || fStyle.visibility === 'hidden') continue;
        const fr = ifr.getBoundingClientRect();
        if (fr.width < 12 || fr.height < 12) continue;
        const fTopLeft = offX + fr.left;
        const fTopRight = fTopLeft + fr.width;
        if (fTopRight < 0 || fTopLeft > viewW) continue;
        try {
          const fdoc = ifr.contentDocument;
          const fwin = ifr.contentWindow;
          if (!fdoc || !fwin) continue;
          pushText(fdoc);
          const fScrollH = fdoc.documentElement ? fdoc.documentElement.scrollHeight : 0;
          const area = fr.width * fr.height;
          if (fScrollH > fr.height + 24 && (!bestScrollFrame || area > bestScrollFrame.area)) {
            bestScrollFrame = {
              area,
              scrollY: fwin.scrollY || 0,
              scrollH: fScrollH,
            };
          }
          collect(
            fdoc,
            fwin,
            offX + fr.left + (ifr.clientLeft || 0),
            offY + fr.top + (ifr.clientTop || 0),
            fr.width,
            fr.height,
            true
          );
        } catch (_) {}
      }
    } catch (_) {}

    try {
      const all = root.querySelectorAll('*');
      for (const node of all) {
        if (node.shadowRoot) {
          collect(node.shadowRoot, win, offX, offY, clipW, clipH, inFrame);
        }
      }
    } catch (_) {}
  };

  collect(document, window, 0, 0, viewW, viewH, false);

  candidates.sort((a, b) => (b.inViewport - a.inViewport) || (a.topTop - b.topTop) || (a.topLeft - b.topLeft));
  const picked = candidates.slice(0, __MAX_ELS__);
  const elements = picked.map((item, idx) => {
    const id = idx + 1;
    item.el.setAttribute('data-astmora-id', String(id));
    return {
      id,
      tag: item.tag,
      role: item.role,
      text: item.text,
      placeholder: item.placeholder,
      href: item.href,
      value: item.value,
      cx: item.topLeft + item.w * 0.5,
      cy: item.topTop + item.h * 0.5,
      w: item.w,
      h: item.h,
    };
  });

  const bodyText = textParts.join('\n').slice(0, __MAX_TEXT__);
  let scrollY = window.scrollY || 0;
  let scrollH = document.documentElement ? document.documentElement.scrollHeight : 0;
  if (scrollH <= viewH + 24 && bestScrollFrame) {
    scrollY = bestScrollFrame.scrollY;
    scrollH = bestScrollFrame.scrollH;
  }

  return {
    url: location.href,
    title: document.title || '',
    scroll_y: scrollY,
    scroll_h: scrollH,
    view_w: viewW,
    view_h: viewH,
    elements,
    page_text: bodyText,
  };
})()"#
        .replace("__MAX_ELS__", &MAX_SNAPSHOT_ELEMENTS.to_string())
        .replace("__MAX_TEXT__", &MAX_PAGE_TEXT_CHARS.to_string());
        let val = self.eval_json(&js).await?;
        serde_json::from_value::<DomSnapshot>(val)
            .map_err(|e| format!("解析页面 DOM 快照失败: {e}"))
    }

    async fn prepare_element_box(
        &mut self,
        id: u32,
        color: &str,
        badge: &str,
    ) -> Result<(f64, f64), String> {
        let color_json = serde_json::to_string(color).unwrap_or_else(|_| "\"#10B981\"".to_owned());
        let badge_json = serde_json::to_string(badge).unwrap_or_else(|_| "\"小牛\"".to_owned());
        let js = format!(
            r#"(() => {{
  {FIND_ASTMORA_ELEMENT_JS}
  const hit = findAstmoraElement({id});
  if (!hit || !hit.el) return {{ ok: false }};
  hit.el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }});
  for (let i = hit.frameChain.length - 1; i >= 0; i--) {{
    const fr = hit.frameChain[i].getBoundingClientRect();
    if (fr.bottom <= 0 || fr.top >= (window.innerHeight || 800)) {{
      hit.frameChain[i].scrollIntoView({{ block: 'nearest', inline: 'nearest', behavior: 'instant' }});
    }}
  }}
  let offX = 0, offY = 0;
  for (const ifr of hit.frameChain) {{
    const fr = ifr.getBoundingClientRect();
    offX += fr.left + (ifr.clientLeft || 0);
    offY += fr.top + (ifr.clientTop || 0);
  }}
  const rect = hit.el.getBoundingClientRect();
  const topLeft = offX + rect.left;
  const topTop = offY + rect.top;
  const prev = document.getElementById('astmora-live-highlight-box');
  if (prev) prev.remove();
  const box = document.createElement('div');
  box.id = 'astmora-live-highlight-box';
  box.style.cssText = 'position:fixed;pointer-events:none;z-index:2147483647;border:2.5px solid ' + {color_json} + ';border-radius:6px;box-shadow:0 0 12px ' + {color_json} + ';left:' + Math.max(0, topLeft - 3) + 'px;top:' + Math.max(0, topTop - 3) + 'px;width:' + (rect.width + 6) + 'px;height:' + (rect.height + 6) + 'px;';
  const tag = document.createElement('span');
  tag.textContent = {badge_json};
  tag.style.cssText = 'position:absolute;top:-20px;left:0;background:' + {color_json} + ';color:#052e16;font-size:11px;font-weight:700;padding:1px 6px;border-radius:999px;white-space:nowrap;';
  box.appendChild(tag);
  document.documentElement.appendChild(box);
  setTimeout(() => box.remove(), 950);
  return {{ ok: true, cx: topLeft + rect.width * 0.5, cy: topTop + rect.height * 0.5 }};
}})()"#
        );
        let res = self.eval_json(&js).await?;
        if res.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(format!("未在当前页面找到元素 #{id}"));
        }
        let cx = res.get("cx").and_then(Value::as_f64).unwrap_or(100.0);
        let cy = res.get("cy").and_then(Value::as_f64).unwrap_or(100.0);
        sleep(Duration::from_millis(45)).await;
        Ok((cx, cy))
    }

    async fn dispatch_mouse_click(&mut self, cx: f64, cy: f64) -> Result<(), String> {
        let _ = self
            .send_cmd(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseMoved", "x": cx, "y": cy }),
            )
            .await?;
        let _ = self
            .send_cmd(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mousePressed",
                    "x": cx,
                    "y": cy,
                    "button": "left",
                    "clickCount": 1
                }),
            )
            .await?;
        let _ = self
            .send_cmd(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseReleased",
                    "x": cx,
                    "y": cy,
                    "button": "left",
                    "clickCount": 1
                }),
            )
            .await?;
        Ok(())
    }

    pub async fn click_element(&mut self, id: u32, highlight_label: &str) -> Result<(), String> {
        let (cx, cy) = self
            .prepare_element_box(id, "#10B981", highlight_label)
            .await?;
        self.dispatch_mouse_click(cx, cy).await
    }

    pub async fn type_element(
        &mut self,
        id: u32,
        text: &str,
        submit: bool,
    ) -> Result<(), String> {
        let (cx, cy) = self.prepare_element_box(id, "#0EA5E9", "小牛输入").await?;
        self.dispatch_mouse_click(cx, cy).await?;
        sleep(Duration::from_millis(40)).await;

        let focus_js = format!(
            r#"(() => {{
  {FIND_ASTMORA_ELEMENT_JS}
  const hit = findAstmoraElement({id});
  const el = hit && hit.el;
  if (!el) return;
  el.focus();
  if (typeof el.select === 'function') {{
    el.select();
  }} else if (el.isContentEditable) {{
    (el.ownerDocument || document).execCommand('selectAll', false, null);
  }}
}})()"#
        );
        let _ = self.eval_json(&focus_js).await;

        let _ = self
            .send_cmd(
                "Input.dispatchKeyEvent",
                json!({
                    "type": "rawKeyDown",
                    "key": "a",
                    "code": "KeyA",
                    "modifiers": 2,
                    "windowsVirtualKeyCode": 65,
                    "nativeVirtualKeyCode": 65,
                }),
            )
            .await?;
        let _ = self
            .send_cmd(
                "Input.dispatchKeyEvent",
                json!({
                    "type": "keyUp",
                    "key": "a",
                    "code": "KeyA",
                    "modifiers": 2,
                    "windowsVirtualKeyCode": 65,
                    "nativeVirtualKeyCode": 65,
                }),
            )
            .await?;
        self.press_key("Backspace").await?;

        let _ = self
            .send_cmd("Input.insertText", json!({ "text": text }))
            .await?;

        if submit {
            sleep(Duration::from_millis(45)).await;
            self.press_key("Enter").await?;
        }
        Ok(())
    }

    pub async fn press_key(&mut self, key_name: &str) -> Result<(), String> {
        let (key, code, vk) = match key_name.trim().to_ascii_lowercase().as_str() {
            "enter" | "return" => ("Enter", "Enter", 13),
            "escape" | "esc" => ("Escape", "Escape", 27),
            "tab" => ("Tab", "Tab", 9),
            "backspace" => ("Backspace", "Backspace", 8),
            "space" => (" ", "Space", 32),
            "arrowdown" | "down" => ("ArrowDown", "ArrowDown", 40),
            "arrowup" | "up" => ("ArrowUp", "ArrowUp", 38),
            _ => ("Enter", "Enter", 13),
        };
        let _ = self
            .send_cmd(
                "Input.dispatchKeyEvent",
                json!({
                    "type": "rawKeyDown",
                    "key": key,
                    "code": code,
                    "windowsVirtualKeyCode": vk,
                    "nativeVirtualKeyCode": vk,
                }),
            )
            .await?;
        let _ = self
            .send_cmd(
                "Input.dispatchKeyEvent",
                json!({
                    "type": "keyUp",
                    "key": key,
                    "code": code,
                    "windowsVirtualKeyCode": vk,
                    "nativeVirtualKeyCode": vk,
                }),
            )
            .await?;
        Ok(())
    }

    pub async fn scroll(&mut self, direction: &str, px: i64) -> Result<(), String> {
        let amt = px.clamp(120, 3_000);
        let dir = match direction.trim().to_ascii_lowercase().as_str() {
            "up" => "up",
            "top" => "top",
            "bottom" => "bottom",
            _ => "down",
        };
        let js = r#"(() => {
  const dir = __DIR__;
  const amt = __AMT__;
  const viewH = window.innerHeight || document.documentElement.clientHeight || 800;
  const doScrollWin = (w, docEl) => {
    if (dir === 'up') w.scrollBy({ top: -amt, behavior: 'smooth' });
    else if (dir === 'top') w.scrollTo({ top: 0, behavior: 'smooth' });
    else if (dir === 'bottom') w.scrollTo({ top: docEl ? docEl.scrollHeight : 99999, behavior: 'smooth' });
    else w.scrollBy({ top: amt, behavior: 'smooth' });
  };
  const doScrollEl = (el) => {
    if (dir === 'up') el.scrollBy({ top: -amt, behavior: 'smooth' });
    else if (dir === 'top') el.scrollTo({ top: 0, behavior: 'smooth' });
    else if (dir === 'bottom') el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' });
    else el.scrollBy({ top: amt, behavior: 'smooth' });
  };

  if (document.documentElement && document.documentElement.scrollHeight > viewH + 24) {
    doScrollWin(window, document.documentElement);
    return { target: 'window' };
  }

  let bestFrame = null;
  let bestFrameArea = 0;
  const scanFrames = (root) => {
    try {
      for (const ifr of root.querySelectorAll('iframe')) {
        const fr = ifr.getBoundingClientRect();
        if (fr.width < 40 || fr.height < 40) continue;
        try {
          const fdoc = ifr.contentDocument;
          const fwin = ifr.contentWindow;
          if (!fdoc || !fwin) continue;
          const fEl = fdoc.documentElement;
          const area = fr.width * fr.height;
          if (fEl && fEl.scrollHeight > ifr.clientHeight + 24 && area > bestFrameArea) {
            bestFrameArea = area;
            bestFrame = { win: fwin, docEl: fEl };
          }
          scanFrames(fdoc);
        } catch (_) {}
      }
    } catch (_) {}
  };
  scanFrames(document);
  if (bestFrame) {
    doScrollWin(bestFrame.win, bestFrame.docEl);
    return { target: 'iframe' };
  }

  let bestOverflow = null;
  let bestOverflowArea = 0;
  for (const el of document.querySelectorAll('*')) {
    if (el === document.documentElement || el === document.body) continue;
    if (el.scrollHeight <= el.clientHeight + 24 || el.clientHeight < 80) continue;
    const st = window.getComputedStyle(el);
    if (st.overflowY === 'auto' || st.overflowY === 'scroll') {
      const area = el.clientWidth * el.clientHeight;
      if (area > bestOverflowArea) {
        bestOverflowArea = area;
        bestOverflow = el;
      }
    }
  }
  if (bestOverflow) {
    doScrollEl(bestOverflow);
    return { target: 'overflow' };
  }

  doScrollWin(window, document.documentElement);
  return { target: 'fallback' };
})()"#
        .replace("__DIR__", &serde_json::to_string(dir).unwrap_or_else(|_| "\"down\"".to_owned()))
        .replace("__AMT__", &amt.to_string());
        let _ = self.eval_json(&js).await?;
        Ok(())
    }

    pub async fn go_back(&mut self) -> Result<(), String> {
        let _ = self.eval_json("history.back(); true").await?;
        sleep(Duration::from_millis(300)).await;
        Ok(())
    }

    pub async fn go_forward(&mut self) -> Result<(), String> {
        let _ = self.eval_json("history.forward(); true").await?;
        sleep(Duration::from_millis(300)).await;
        Ok(())
    }

    pub async fn reload(&mut self) -> Result<(), String> {
        let _ = self
            .send_cmd("Page.reload", json!({ "ignoreCache": false }))
            .await?;
        sleep(Duration::from_millis(250)).await;
        self.wait_dom_settled(2_500).await;
        Ok(())
    }
}

async fn resolve_target_tab(http: &reqwest::Client, requested_tab_id: Option<&str>) -> Result<CdpTab, String> {
    let tabs = list_page_tabs(http).await?;
    if tabs.is_empty() {
        let tab = open_new_tab(http, "https://www.baidu.com").await?;
        *active_tab_slot().lock().await = Some(tab.id.clone());
        return Ok(tab);
    }
    if let Some(req_id) = requested_tab_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(hit) = tabs.iter().find(|t| t.id == req_id) {
            *active_tab_slot().lock().await = Some(hit.id.clone());
            return Ok(hit.clone());
        }
    }
    // Chrome `/json/list` returns MRU tabs with the active foreground tab first.
    let chosen = tabs[0].clone();
    *active_tab_slot().lock().await = Some(chosen.id.clone());
    Ok(chosen)
}

async fn open_or_navigate_visible_tab(
    http: &reqwest::Client,
    target_url: &str,
    force_new_tab: bool,
    bring_front: bool,
) -> Result<CdpTab, String> {
    let tabs = list_page_tabs(http).await?;
    if force_new_tab || tabs.is_empty() {
        let tab = open_new_tab(http, target_url).await?;
        *active_tab_slot().lock().await = Some(tab.id.clone());
        if bring_front {
            let _ = activate_tab(http, &tab.id).await;
        }
        if let Some(ws) = tab.ws_url.as_deref() {
            if let Ok(mut sess) = CdpPageSession::connect(ws).await {
                if bring_front {
                    let _ = sess.bring_to_front().await;
                }
                sess.wait_dom_settled(2_200).await;
            }
        }
        return list_page_tabs(http)
            .await
            .ok()
            .and_then(|list| list.into_iter().find(|t| t.id == tab.id))
            .map(Ok)
            .unwrap_or(Ok(tab));
    }

    let current = resolve_target_tab(http, None).await?;
    if current.url.trim_end_matches('/') == target_url.trim_end_matches('/') {
        if bring_front {
            if let Some(ws) = current.ws_url.as_deref() {
                let mut sess = CdpPageSession::connect(ws).await?;
                let _ = sess.bring_to_front().await;
                let _ = activate_tab(http, &current.id).await;
            }
        }
        return Ok(current);
    }

    let is_blank = current.url.is_empty()
        || current.url == "about:blank"
        || current.url.starts_with("chrome://newtab");
    let same_host = reqwest::Url::parse(&current.url)
        .ok()
        .zip(reqwest::Url::parse(target_url).ok())
        .is_some_and(|(a, b)| a.host_str() == b.host_str());

    if is_blank || same_host {
        if let Some(ws) = current.ws_url.as_deref() {
            let mut sess = CdpPageSession::connect(ws).await?;
            if bring_front {
                let _ = sess.bring_to_front().await;
            }
            sess.navigate(target_url).await?;
            let updated = list_page_tabs(http)
                .await
                .ok()
                .and_then(|list| list.into_iter().find(|t| t.id == current.id))
                .unwrap_or(current);
            return Ok(updated);
        }
    }

    let tab = open_new_tab(http, target_url).await?;
    *active_tab_slot().lock().await = Some(tab.id.clone());
    if bring_front {
        let _ = activate_tab(http, &tab.id).await;
    }
    if let Some(ws) = tab.ws_url.as_deref() {
        if let Ok(mut sess) = CdpPageSession::connect(ws).await {
            if bring_front {
                let _ = sess.bring_to_front().await;
            }
            sess.wait_dom_settled(2_200).await;
        }
    }
    Ok(list_page_tabs(http)
        .await
        .ok()
        .and_then(|list| list.into_iter().find(|t| t.id == tab.id))
        .unwrap_or(tab))
}

async fn track_new_tab_after_action(
    http: &reqwest::Client,
    tabs_before: &HashSet<String>,
    fallback_tab_id: &str,
    bring_front: bool,
) -> (bool, CdpTab) {
    if let Ok(tabs_after) = list_page_tabs(http).await {
        if let Some(new_tab) = tabs_after.iter().find(|t| !tabs_before.contains(&t.id)).cloned() {
            *active_tab_slot().lock().await = Some(new_tab.id.clone());
            if bring_front {
                let _ = activate_tab(http, &new_tab.id).await;
            }
            if let Some(new_ws) = new_tab.ws_url.as_deref() {
                if let Ok(mut ns) = CdpPageSession::connect(new_ws).await {
                    if bring_front {
                        let _ = ns.bring_to_front().await;
                    }
                    ns.wait_dom_settled(2_200).await;
                }
            }
            let refreshed = list_page_tabs(http)
                .await
                .ok()
                .and_then(|list| list.into_iter().find(|t| t.id == new_tab.id))
                .unwrap_or(new_tab);
            return (true, refreshed);
        }
        if let Some(cur) = tabs_after.into_iter().find(|t| t.id == fallback_tab_id) {
            return (false, cur);
        }
    }
    (
        false,
        CdpTab {
            id: fallback_tab_id.to_owned(),
            title: String::new(),
            url: String::new(),
            kind: "page".to_owned(),
            ws_url: None,
        },
    )
}

/// Registers `browser.cdp` into `astmora-control` so local and Mesh RPC peers can drive visible Chrome.
pub fn register_local_browser_cdp_action() {
    astmora_control::register_local_action_extension(
        "browser.cdp",
        Arc::new(|params, ai| Box::pin(execute_local_browser_cdp(params, ai))),
    );
}

/// Executes a local `browser.cdp` action against `127.0.0.1:9222`.
pub async fn execute_local_browser_cdp(params: Value, _ai: bool) -> Result<Value, String> {
    let op = params
        .get("op")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if op.is_empty() {
        return Err("browser.cdp 缺少 op 参数".to_owned());
    }
    let http = shared_http_client();
    let req_tab_id = params.get("tab_id").and_then(Value::as_str);
    let background = value_as_bool(params.get("background")).unwrap_or(false);
    let virt_info = astmora_control::active_virtual_display_rect();
    let should_bring_front = !background;
    let virt_json = virt_info
        .as_ref()
        .map(|(name, x, y, w, h)| json!({ "name": name, "x": x, "y": y, "w": w, "h": h }));
    if !matches!(op.as_str(), "status" | "wait") {
        if let Some((ref vname, ..)) = virt_info {
            if is_cdp_alive(http).await {
                ensure_cdp_windows_on_virtual_display(vname, false).await;
            }
        }
    }

    match op.as_str() {
        "status" => {
            let alive = is_cdp_alive(http).await;
            if !alive {
                return Ok(json!({
                    "ok": true,
                    "alive": false,
                    "port": cdp_port(),
                    "active_tab": Value::Null,
                    "tabs_count": 0,
                    "background": background,
                    "virtual_display": virt_json,
                }));
            }
            let tabs = list_page_tabs(http).await.unwrap_or_default();
            let active = tabs.first();
            Ok(json!({
                "ok": true,
                "alive": true,
                "port": cdp_port(),
                "active_tab": active.map(|t| json!({
                    "id": t.id,
                    "title": t.title,
                    "url": t.url,
                })),
                "tabs_count": tabs.len(),
                "background": background,
                "virtual_display": virt_json,
            }))
        }
        "open" => {
            let raw_url = params
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let target_url = if raw_url.is_empty() {
                "https://www.baidu.com".to_owned()
            } else {
                sanitize_http_url(raw_url)
                    .ok_or_else(|| format!("browser.cdp open 仅支持 http/https 网址: {raw_url}"))?
            };
            let new_tab = params
                .get("new_tab")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let tab = if !is_cdp_alive(http).await {
                ensure_visible_cdp_browser(http, Some(&target_url), virt_info.as_ref()).await?;
                let tab = resolve_target_tab(http, None).await?;
                if let Some(ws) = tab.ws_url.as_deref() {
                    if let Ok(mut sess) = CdpPageSession::connect(ws).await {
                        if should_bring_front {
                            let _ = sess.bring_to_front().await;
                        }
                        sess.wait_dom_settled(2_200).await;
                    }
                }
                list_page_tabs(http)
                    .await
                    .ok()
                    .and_then(|list| list.into_iter().find(|t| t.id == tab.id))
                    .unwrap_or(tab)
            } else {
                open_or_navigate_visible_tab(http, &target_url, new_tab, should_bring_front).await?
            };
            Ok(json!({
                "ok": true,
                "tab_id": tab.id,
                "url": tab.url,
                "title": tab.title,
                "background": background,
                "virtual_display": virt_json,
            }))
        }
        "snapshot" => {
            if !is_cdp_alive(http).await {
                ensure_visible_cdp_browser(http, None, virt_info.as_ref()).await?;
            }
            let tab = resolve_target_tab(http, req_tab_id).await?;
            let ws = tab
                .ws_url
                .as_deref()
                .ok_or_else(|| "当前标签页不可操控（缺少 CDP 地址）".to_owned())?;
            let mut sess = CdpPageSession::connect(ws).await?;
            if should_bring_front {
                let _ = sess.bring_to_front().await;
            }
            sess.wait_dom_settled(1_800).await;
            let snap = sess.snapshot_dom().await?;
            let tabs = list_page_tabs(http).await.unwrap_or_default();
            Ok(json!({
                "ok": true,
                "tab_id": tab.id,
                "tabs": tabs,
                "snapshot": snap,
            }))
        }
        "click" => {
            if !is_cdp_alive(http).await {
                return Err("可见浏览器尚未启动".to_owned());
            }
            let id = value_as_u64(params.get("id"))
                .ok_or_else(|| "browser.cdp click 缺少元素 id".to_owned())? as u32;
            let label = params
                .get("highlight_label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("小牛点击");
            let tabs_before: HashSet<String> = list_page_tabs(http)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|t| t.id)
                .collect();
            let tab = resolve_target_tab(http, req_tab_id).await?;
            let ws = tab
                .ws_url
                .as_deref()
                .ok_or_else(|| "当前标签页缺少 CDP 调试地址".to_owned())?;
            let mut sess = CdpPageSession::connect(ws).await?;
            if should_bring_front {
                let _ = sess.bring_to_front().await;
            }
            sess.click_element(id, label).await?;
            sleep(Duration::from_millis(650)).await;
            let (new_tab_switched, active) =
                track_new_tab_after_action(http, &tabs_before, &tab.id, should_bring_front).await;
            Ok(json!({
                "ok": true,
                "new_tab_switched": new_tab_switched,
                "tab_id": active.id,
                "active_url": active.url,
                "active_title": active.title,
            }))
        }
        "type" => {
            if !is_cdp_alive(http).await {
                return Err("可见浏览器尚未启动".to_owned());
            }
            let id = value_as_u64(params.get("id"))
                .ok_or_else(|| "browser.cdp type 缺少元素 id".to_owned())? as u32;
            let text = params
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let submit = value_as_bool(params.get("submit")).unwrap_or(false);
            let tabs_before: HashSet<String> = list_page_tabs(http)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|t| t.id)
                .collect();
            let tab = resolve_target_tab(http, req_tab_id).await?;
            let ws = tab
                .ws_url
                .as_deref()
                .ok_or_else(|| "当前标签页缺少 CDP 调试地址".to_owned())?;
            let mut sess = CdpPageSession::connect(ws).await?;
            if should_bring_front {
                let _ = sess.bring_to_front().await;
            }
            sess.type_element(id, &text, submit).await?;
            sleep(Duration::from_millis(if submit { 650 } else { 150 })).await;
            let (new_tab_switched, active) = if submit {
                track_new_tab_after_action(http, &tabs_before, &tab.id, should_bring_front).await
            } else {
                (false, tab)
            };
            Ok(json!({
                "ok": true,
                "new_tab_switched": new_tab_switched,
                "tab_id": active.id,
                "active_url": active.url,
                "active_title": active.title,
            }))
        }
        "scroll" => {
            if !is_cdp_alive(http).await {
                return Err("可见浏览器尚未启动".to_owned());
            }
            let tab = resolve_target_tab(http, req_tab_id).await?;
            let ws = tab
                .ws_url
                .as_deref()
                .ok_or_else(|| "当前标签页缺少 CDP 调试地址".to_owned())?;
            let mut sess = CdpPageSession::connect(ws).await?;
            if should_bring_front {
                let _ = sess.bring_to_front().await;
            }
            let (dir, px) = if let Some(dy) = value_as_i64(params.get("dy")) {
                if dy < 0 {
                    ("up".to_owned(), dy.unsigned_abs() as i64)
                } else {
                    ("down".to_owned(), dy.max(120))
                }
            } else {
                let d = params
                    .get("direction")
                    .and_then(Value::as_str)
                    .unwrap_or("down")
                    .trim()
                    .to_owned();
                let p = value_as_i64(params.get("px")).unwrap_or(640);
                (d, p)
            };
            sess.scroll(&dir, px).await?;
            sleep(Duration::from_millis(280)).await;
            Ok(json!({
                "ok": true,
                "tab_id": tab.id,
                "direction": dir,
            }))
        }
        "nav" => {
            if !is_cdp_alive(http).await {
                return Err("可见浏览器尚未启动".to_owned());
            }
            let dir = params
                .get("dir")
                .or_else(|| params.get("direction"))
                .and_then(Value::as_str)
                .unwrap_or("reload")
                .trim()
                .to_ascii_lowercase();
            let tab = resolve_target_tab(http, req_tab_id).await?;
            let ws = tab
                .ws_url
                .as_deref()
                .ok_or_else(|| "当前标签页缺少 CDP 调试地址".to_owned())?;
            let mut sess = CdpPageSession::connect(ws).await?;
            if should_bring_front {
                let _ = sess.bring_to_front().await;
            }
            match dir.as_str() {
                "back" => sess.go_back().await?,
                "forward" => sess.go_forward().await?,
                "reload" | "refresh" => sess.reload().await?,
                other => return Err(format!("不支持的导航方向: {other}")),
            }
            let updated = list_page_tabs(http)
                .await
                .ok()
                .and_then(|list| list.into_iter().find(|t| t.id == tab.id))
                .unwrap_or(tab);
            Ok(json!({
                "ok": true,
                "tab_id": updated.id,
                "active_url": updated.url,
                "active_title": updated.title,
            }))
        }
        "new_tab" => {
            let raw_url = params
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let url = if raw_url.is_empty() {
                "https://www.baidu.com".to_owned()
            } else {
                sanitize_http_url(raw_url)
                    .ok_or_else(|| format!("browser.cdp new_tab 仅支持 http/https 网址: {raw_url}"))?
            };
            if !is_cdp_alive(http).await {
                ensure_visible_cdp_browser(http, Some(&url), virt_info.as_ref()).await?;
                let tab = resolve_target_tab(http, None).await?;
                return Ok(json!({
                    "ok": true,
                    "tab_id": tab.id,
                    "url": tab.url,
                    "title": tab.title,
                }));
            }
            let tab = open_new_tab(http, &url).await?;
            *active_tab_slot().lock().await = Some(tab.id.clone());
            if should_bring_front {
                let _ = activate_tab(http, &tab.id).await;
            }
            if let Some(ws) = tab.ws_url.as_deref() {
                if let Ok(mut sess) = CdpPageSession::connect(ws).await {
                    if should_bring_front {
                        let _ = sess.bring_to_front().await;
                    }
                    sess.wait_dom_settled(2_000).await;
                }
            }
            Ok(json!({
                "ok": true,
                "tab_id": tab.id,
                "url": tab.url,
                "title": tab.title,
            }))
        }
        "switch_tab" => {
            if !is_cdp_alive(http).await {
                return Err("可见浏览器尚未启动".to_owned());
            }
            let idx = value_as_u64(params.get("index")).unwrap_or(0) as usize;
            let tabs = list_page_tabs(http).await?;
            let target = tabs
                .get(idx)
                .cloned()
                .ok_or_else(|| format!("没有第 {} 个标签页", idx + 1))?;
            *active_tab_slot().lock().await = Some(target.id.clone());
            activate_tab(http, &target.id).await?;
            if should_bring_front {
                if let Some(ws) = target.ws_url.as_deref() {
                    if let Ok(mut sess) = CdpPageSession::connect(ws).await {
                        let _ = sess.bring_to_front().await;
                    }
                }
            }
            Ok(json!({
                "ok": true,
                "tab_id": target.id,
                "url": target.url,
                "title": target.title,
            }))
        }
        "close_tab" => {
            if !is_cdp_alive(http).await {
                return Err("可见浏览器尚未启动".to_owned());
            }
            // fb_bc2b96985d22 ②: semantic close — target by explicit tab_id, else by
            // `index` (0-based), else by fuzzy `title` match, else the current tab.
            // Closes exactly ONE tab; never falls through to Ctrl+W-style window close.
            let tabs = list_page_tabs(http).await?;
            if tabs.is_empty() {
                return Err("当前浏览器没有任何标签页".to_owned());
            }
            let chosen: CdpTab = if let Some(req_id) = req_tab_id.map(str::trim).filter(|s| !s.is_empty()) {
                tabs.iter()
                    .find(|t| t.id == req_id)
                    .cloned()
                    .ok_or_else(|| format!("没有 id 为 {req_id} 的标签页"))?
            } else if let Some(idx) = params.get("index").and_then(|v| v.as_u64()) {
                let idx = idx as usize;
                tabs.get(idx)
                    .cloned()
                    .ok_or_else(|| format!("没有第 {} 个标签页", idx + 1))?
            } else if let Some(title_q) = params
                .get("title")
                .or_else(|| params.get("title_contains"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let q = title_q.to_ascii_lowercase();
                tabs.iter()
                    .find(|t| t.title.to_ascii_lowercase().contains(&q))
                    .cloned()
                    .ok_or_else(|| format!("没有标题包含「{title_q}」的标签页"))?
            } else if let Some(url_q) = params
                .get("url_contains")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let q = url_q.to_ascii_lowercase();
                tabs.iter()
                    .find(|t| t.url.to_ascii_lowercase().contains(&q))
                    .cloned()
                    .ok_or_else(|| format!("没有 URL 包含「{url_q}」的标签页"))?
            } else {
                resolve_target_tab(http, req_tab_id).await?
            };
            close_tab(http, &chosen.id).await?;

            let remaining = list_page_tabs(http).await.unwrap_or_default();
            // fb_bc2b96985d22 ②: survival check — after closing the (only) tab, report
            // whether the browser window itself is still alive so the planner never
            // mistakes a window teardown for a tab close.
            let browser_alive = is_cdp_alive(http).await;
            let next_id = remaining.first().map(|t| t.id.clone());
            *active_tab_slot().lock().await = next_id.clone();
            Ok(json!({
                "ok": true,
                "closed_tab_id": chosen.id,
                "closed_tab_title": chosen.title,
                "closed_tab_url": chosen.url,
                "tab_id": next_id,
                "remaining_tabs": remaining.len(),
                // true = the Chrome/Edge window itself survived (empty window or other
                // tabs remain); false = the window went down with the last tab.
                "browser_window_alive": browser_alive,
            }))
        }
        "key" => {
            if !is_cdp_alive(http).await {
                return Err("可见浏览器尚未启动".to_owned());
            }
            let key = params
                .get("key")
                .and_then(Value::as_str)
                .unwrap_or("Enter");
            let tabs_before: HashSet<String> = list_page_tabs(http)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|t| t.id)
                .collect();
            let tab = resolve_target_tab(http, req_tab_id).await?;
            let ws = tab
                .ws_url
                .as_deref()
                .ok_or_else(|| "当前标签页缺少 CDP 调试地址".to_owned())?;
            let mut sess = CdpPageSession::connect(ws).await?;
            if should_bring_front {
                let _ = sess.bring_to_front().await;
            }
            sess.press_key(key).await?;
            sleep(Duration::from_millis(450)).await;
            let (new_tab_switched, active) =
                track_new_tab_after_action(http, &tabs_before, &tab.id, should_bring_front).await;
            Ok(json!({
                "ok": true,
                "new_tab_switched": new_tab_switched,
                "tab_id": active.id,
                "active_url": active.url,
                "active_title": active.title,
            }))
        }
        "wait" => {
            let ms = value_as_u64(params.get("ms"))
                .unwrap_or(800)
                .clamp(100, 5_000);
            sleep(Duration::from_millis(ms)).await;
            Ok(json!({ "ok": true, "waited_ms": ms }))
        }
        other => Err(format!("browser.cdp 不支持的操作: {other}")),
    }
}

pub fn format_dom_snapshot_for_llm(
    snap: &DomSnapshot,
    tabs: &[CdpTab],
    active_tab_id: &str,
) -> String {
    let mut out = String::with_capacity(2_500);
    out.push_str(&format!(
        "当前页面: {} ({})\n视口: {}x{}, 滚动: {}/{}\n",
        snap.title.trim(),
        snap.url.trim(),
        snap.view_w as i32,
        snap.view_h as i32,
        snap.scroll_y as i32,
        snap.scroll_h as i32
    ));

    if tabs.len() > 1 {
        out.push_str("打开的标签页:\n");
        for (idx, t) in tabs.iter().take(6).enumerate() {
            let mark = if t.id == active_tab_id { "*" } else { " " };
            let title: String = t.title.trim().chars().take(36).collect();
            out.push_str(&format!("  {mark}[{idx}] {title} ({})\n", t.url));
        }
    }

    out.push_str("可交互元素:\n");
    for el in &snap.elements {
        let mut desc = format!("[{}] <{}", el.id, el.tag);
        if !el.role.is_empty() && el.role != el.tag {
            desc.push_str(&format!(" {}", el.role));
        }
        desc.push('>');
        if !el.text.is_empty() {
            desc.push_str(&format!(" {}", el.text));
        }
        if !el.placeholder.is_empty() && el.placeholder != el.text {
            desc.push_str(&format!(" (占位:{})", el.placeholder));
        }
        if !el.value.is_empty() && el.value != el.text {
            desc.push_str(&format!(" [当前值:{}]", el.value));
        }
        if !el.href.is_empty() && el.href.starts_with("http") {
            let short_href: String = el.href.chars().take(48).collect();
            desc.push_str(&format!(" -> {short_href}"));
        }
        desc.push('\n');
        out.push_str(&desc);
    }

    if !snap.page_text.is_empty() {
        out.push_str("\n页面可见摘要:\n");
        let excerpt: String = snap.page_text.chars().take(MAX_PAGE_TEXT_CHARS).collect();
        out.push_str(&excerpt);
        out.push('\n');
    }
    out
}

/// Checks if clicking a DOM element or typing text touches sensitive categories requiring user Confirm Pill.
pub fn detect_sensitive_dom_target(
    el: Option<&DomElement>,
    extra_text: Option<&str>,
) -> Option<(&'static str, String)> {
    let mut combined = String::new();
    if let Some(e) = el {
        combined.push_str(&e.text);
        combined.push(' ');
        combined.push_str(&e.placeholder);
        combined.push(' ');
        combined.push_str(&e.href);
        combined.push(' ');
        combined.push_str(&e.role);
    }
    if let Some(t) = extra_text {
        combined.push(' ');
        combined.push_str(t);
    }
    let lower = combined.to_ascii_lowercase();

    for kw in [
        "支付",
        "付款",
        "转账",
        "立即购买",
        "提交订单",
        "下单",
        "结账",
        "checkout",
        "pay now",
    ] {
        if lower.contains(kw) {
            return Some(("payment", format!("检测到网页支付/交易操作（{kw}）")));
        }
    }
    for kw in ["删除", "清空", "注销", "移除", "卸载", "delete", "remove"] {
        if lower.contains(kw) {
            return Some(("destructive", format!("检测到网页删除/破坏性操作（{kw}）")));
        }
    }
    for kw in ["密码", "验证码", "password", "passwd", "secret", "otp"] {
        if lower.contains(kw) {
            return Some(("credential", format!("检测到网页密码/验证码相关操作（{kw}）")));
        }
    }
    for kw in ["发送", "发布", "提交评论", "群发", "send", "publish"] {
        if lower.contains(kw) {
            return Some(("outbound", format!("检测到网页对外发送/发布操作（{kw}）")));
        }
    }
    None
}

pub fn extract_first_json_object(raw: &str) -> Option<&str> {
    let mut trimmed = raw.trim();
    if let Some(after_fence) = trimmed.strip_prefix("```") {
        let rest = after_fence
            .trim_start_matches("json")
            .trim_start_matches("JSON");
        trimmed = rest.trim();
    }
    let start = trimmed.find('{')?;
    let mut depth: usize = 0;
    let mut in_str = false;
    let mut esc = false;
    for (idx, ch) in trimmed[start..].char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let end = start + idx + 1;
                    return Some(&trimmed[start..end]);
                }
            }
            _ => {}
        }
    }
    trimmed[start..]
        .rfind('}')
        .map(|rel_end| &trimmed[start..=start + rel_end])
}

fn is_known_json_key(s: &str) -> bool {
    let inner = s.trim_start().strip_prefix('"');
    let Some(rest) = inner else {
        return false;
    };
    let Some(end_q) = rest.find('"') else {
        return false;
    };
    let key = &rest[..end_q];
    !key.is_empty()
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && rest[end_q + 1..].trim_start().starts_with(':')
}

fn strip_trailing_commas(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<(usize, char)> = raw.char_indices().collect();
    let mut in_str = false;
    let mut esc = false;
    for i in 0..chars.len() {
        let ch = chars[i].1;
        if in_str {
            out.push(ch);
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        if ch == '"' {
            in_str = true;
            out.push(ch);
            continue;
        }
        if ch == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].1.is_whitespace() {
                j += 1;
            }
            if j < chars.len() && matches!(chars[j].1, '}' | ']') {
                continue;
            }
        }
        out.push(ch);
    }
    out
}

/// Repairs minor LLM JSON violations: unescaped ASCII `"` inside string values,
/// raw control characters/newlines inside strings, and trailing commas before `}`/`]`.
pub fn repair_llm_json(raw: &str) -> String {
    let candidate = extract_first_json_object(raw).unwrap_or(raw).trim();
    let mut repaired = String::with_capacity(candidate.len() + 16);
    let mut in_str = false;
    let mut esc = false;

    for (idx, ch) in candidate.char_indices() {
        if !in_str {
            if ch == '"' {
                in_str = true;
            }
            repaired.push(ch);
            continue;
        }
        if esc {
            repaired.push(ch);
            esc = false;
            continue;
        }
        match ch {
            '\\' => {
                repaired.push('\\');
                esc = true;
            }
            '\n' | '\r' | '\t' => {
                repaired.push(' ');
            }
            '"' => {
                let rest = candidate[idx + ch.len_utf8()..].trim_start();
                let is_closing = match rest.chars().next() {
                    None | Some(':' | '}' | ']') => true,
                    Some(',') => {
                        let after_comma = rest[1..].trim_start();
                        matches!(after_comma.chars().next(), Some('}' | ']'))
                            || is_known_json_key(after_comma)
                    }
                    _ => false,
                };
                if is_closing {
                    in_str = false;
                    repaired.push('"');
                } else {
                    repaired.push_str("\\\"");
                }
            }
            _ => repaired.push(ch),
        }
    }

    strip_trailing_commas(&repaired)
}

fn value_as_u64(v: Option<&Value>) -> Option<u64> {
    let val = v?;
    if let Some(n) = val.as_u64() {
        return Some(n);
    }
    if let Some(n) = val.as_i64() {
        return (n >= 0).then_some(n as u64);
    }
    val.as_str()?
        .trim()
        .trim_start_matches('#')
        .parse::<u64>()
        .ok()
}

fn value_as_i64(v: Option<&Value>) -> Option<i64> {
    let val = v?;
    if let Some(n) = val.as_i64() {
        return Some(n);
    }
    val.as_str()?.trim().parse::<i64>().ok()
}

fn value_as_bool(v: Option<&Value>) -> Option<bool> {
    let val = v?;
    if let Some(b) = val.as_bool() {
        return Some(b);
    }
    match val.as_str()?.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

pub fn parse_browser_action(raw_json: &str) -> Result<BrowserAction, String> {
    let v: Value = match serde_json::from_str(raw_json) {
        Ok(val) => val,
        Err(first_err) => {
            let fixed = repair_llm_json(raw_json);
            serde_json::from_str(&fixed).map_err(|_| format!("动作 JSON 语法错误: {first_err}"))?
        }
    };
    let op = v
        .get("op")
        .or_else(|| v.get("action"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let note = v
        .get("note")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();

    match op.as_str() {
        "open" | "navigate" | "goto" => {
            let url = v
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "open 缺少 url".to_owned())?
                .to_owned();
            Ok(BrowserAction::Open { url, note })
        }
        "click" => {
            let id = value_as_u64(v.get("id"))
                .ok_or_else(|| "click 缺少元素 id".to_owned())? as u32;
            Ok(BrowserAction::Click { id, note })
        }
        "type" | "input" | "fill" => {
            let id = value_as_u64(v.get("id"))
                .ok_or_else(|| "type 缺少元素 id".to_owned())? as u32;
            let text = v
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let submit = value_as_bool(v.get("submit")).unwrap_or(false);
            Ok(BrowserAction::Type {
                id,
                text,
                submit,
                note,
            })
        }
        "scroll" => {
            let direction = v
                .get("direction")
                .and_then(Value::as_str)
                .unwrap_or("down")
                .trim()
                .to_owned();
            let px = value_as_i64(v.get("px")).unwrap_or(650);
            Ok(BrowserAction::Scroll {
                direction,
                px,
                note,
            })
        }
        "back" => Ok(BrowserAction::Back { note }),
        "forward" => Ok(BrowserAction::Forward { note }),
        "reload" | "refresh" => Ok(BrowserAction::Reload { note }),
        "new_tab" => {
            let url = v
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("https://www.baidu.com")
                .to_owned();
            Ok(BrowserAction::NewTab { url, note })
        }
        "switch_tab" => {
            let index = value_as_u64(v.get("index")).unwrap_or(0) as usize;
            Ok(BrowserAction::SwitchTab { index, note })
        }
        "close_tab" => Ok(BrowserAction::CloseTab { note }),
        "key" => {
            let key = v
                .get("key")
                .and_then(Value::as_str)
                .unwrap_or("Enter")
                .to_owned();
            Ok(BrowserAction::Key { key, note })
        }
        "wait" => {
            let ms = value_as_u64(v.get("ms")).unwrap_or(800);
            Ok(BrowserAction::Wait { ms, note })
        }
        "done" | "finish" => {
            let summary = v
                .get("summary")
                .or_else(|| v.get("message"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("已完成网页操作")
                .to_owned();
            Ok(BrowserAction::Done { summary })
        }
        other => Err(format!("未知浏览器动作 `{other}`")),
    }
}

pub fn parse_smart_intent_decision(raw_json: &str) -> Result<SmartRouterOutput, String> {
    let v: Value = match serde_json::from_str(raw_json) {
        Ok(val) => val,
        Err(first_err) => {
            let fixed = repair_llm_json(raw_json);
            serde_json::from_str(&fixed).map_err(|_| format!("意图 JSON 语法错误: {first_err}"))?
        }
    };

    let target_device = v
        .get("target_device")
        .or_else(|| v.get("device"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("null") && *s != "默认")
        .map(str::to_owned);

    let route = v
        .get("route")
        .or_else(|| v.get("mode"))
        .or_else(|| v.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let decision = match route.as_str() {
        "browser_task" => {
            let start_url = v
                .get("start_url")
                .or_else(|| v.get("url"))
                .and_then(Value::as_str)
                .and_then(sanitize_http_url);
            let goal = v
                .get("goal")
                .or_else(|| v.get("summary"))
                .or_else(|| v.get("instruction"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "browser_task 缺少 goal".to_owned())?
                .to_owned();
            SmartIntentDecision::BrowserTask { start_url, goal }
        }
        "browser_open" => {
            let url = v
                .get("url")
                .or_else(|| v.get("start_url"))
                .and_then(Value::as_str)
                .and_then(sanitize_http_url)
                .ok_or_else(|| "browser_open 缺少有效 http(s) url".to_owned())?;
            let speak_hint = v
                .get("speak_hint")
                .or_else(|| v.get("reply"))
                .or_else(|| v.get("note"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("已为你打开网页")
                .to_owned();
            SmartIntentDecision::BrowserOpen { url, speak_hint }
        }
        "device_action" | "desktop_action" => {
            let instruction = v
                .get("instruction")
                .or_else(|| v.get("command"))
                .or_else(|| v.get("goal"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "device_action 缺少 instruction".to_owned())?
                .to_owned();
            SmartIntentDecision::DeviceAction { instruction }
        }
        "motor_action" | "visual_motor" | "motor" => {
            let objective = v
                .get("objective")
                .or_else(|| v.get("instruction"))
                .or_else(|| v.get("goal"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "motor_action 缺少 objective".to_owned())?
                .to_owned();
            SmartIntentDecision::MotorAction { objective }
        }
        "chat" | "reply" => {
            let reply = v
                .get("reply")
                .or_else(|| v.get("summary"))
                .or_else(|| v.get("text"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("我在呢，有什么可以帮你？")
                .to_owned();
            SmartIntentDecision::ChatReply { reply }
        }
        other => return Err(format!("未知意图路由 `{other}`")),
    };

    Ok(SmartRouterOutput {
        target_device,
        decision,
    })
}

fn should_retry_json_parse(err: &str) -> bool {
    err.contains("JSON") || err.contains("未找到") || err.contains("未知")
}

async fn call_server_llm_json_once<T, F>(
    llm: &Arc<dyn LlmClient>,
    system_prompt: &str,
    prompt: &str,
    max_tokens: u32,
    mut cancel_rx: watch::Receiver<bool>,
    parse_fn: &F,
) -> Result<T, String>
where
    F: Fn(&str) -> Result<T, String>,
{
    let req = CompletionRequest {
        model: String::new(),
        messages: vec![
            LlmMessage::system(system_prompt),
            LlmMessage::user(prompt),
        ],
        max_output_tokens: Some(max_tokens),
        temperature: Some(0.1),
        reasoning_effort: Some(
            std::env::var("ASTMORA_LIVE_REASONING_EFFORT")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "none".to_owned()),
        ),
        agent_id: Some("live-control".to_owned()),
        window_id: Some("mesh-browser".to_owned()),
        ..Default::default()
    };

    let resp = llm
        .complete(req, None, Some(&mut cancel_rx))
        .await
        .map_err(|e| format!("请求大脑规划模型失败: {e}"))?;
    let content = resp.content.trim();
    if content.is_empty() {
        return Err("模型未生成有效规划内容".to_owned());
    }
    let json_slice = extract_first_json_object(content)
        .ok_or_else(|| format!("模型输出中未找到 JSON 对象: {content}"))?;
    parse_fn(json_slice)
}

pub async fn call_server_llm_json_with_retry<T, F>(
    llm: &Arc<dyn LlmClient>,
    system_prompt: &str,
    prompt: &str,
    max_tokens: u32,
    cancel_rx: watch::Receiver<bool>,
    parse_fn: F,
) -> Result<T, String>
where
    F: Fn(&str) -> Result<T, String>,
{
    match call_server_llm_json_once(
        llm,
        system_prompt,
        prompt,
        max_tokens,
        cancel_rx.clone(),
        &parse_fn,
    )
    .await
    {
        Ok(parsed) => Ok(parsed),
        Err(first_err) if !*cancel_rx.borrow() && should_retry_json_parse(&first_err) => {
            let retry_prompt = format!(
                "{prompt}\n\n[重要纠错] 上一次输出未能解析为合法 JSON（{first_err}）。请严格只输出一行合法 JSON 对象：禁止 Markdown 代码块，JSON 字符串内部禁止出现英文双引号 \"，如需引用请用中文「」。"
            );
            call_server_llm_json_once(
                llm,
                system_prompt,
                &retry_prompt,
                max_tokens,
                cancel_rx,
                &parse_fn,
            )
            .await
        }
        Err(err) => Err(err),
    }
}

fn map_cdp_rpc_error(err: String) -> String {
    if err.contains("unsupported control action")
        || err.contains("暂不支持")
        || err.contains("无法启动可见浏览器")
        || err.contains("CDP 端口未就绪")
    {
        format!("BROWSER_CDP_UNSUPPORTED: {err}")
    } else {
        err
    }
}

fn emit_event(tx: Option<&mpsc::UnboundedSender<LivePlannerEvent>>, ev: LivePlannerEvent) {
    if let Some(sender) = tx {
        let _ = sender.send(ev);
    }
}

fn with_virtual_cdp_ctx(
    mut params: Value,
    virtual_mode: bool,
    virtual_display: Option<&str>,
) -> Value {
    if let Some(obj) = params.as_object_mut() {
        if virtual_mode {
            obj.insert("background".to_owned(), Value::Bool(true));
        }
        if let Some(disp) = virtual_display.map(str::trim).filter(|s| !s.is_empty()) {
            obj.insert("display".to_owned(), Value::String(disp.to_owned()));
        }
    }
    params
}

#[allow(clippy::too_many_arguments)]
fn paused_for_takeover_result(
    device_id: &str,
    device_name: &str,
    reason: Option<&str>,
    round: usize,
    executed_lines: usize,
    step_results: Vec<Value>,
    started: Instant,
    progress_tx: Option<&mpsc::UnboundedSender<LivePlannerEvent>>,
) -> Value {
    let why = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("用户在虚拟屏人工接管");
    let msg = format!(
        "已暂停网页执行，交由你在「{device_name}」人工接管（{why}），操作完点「交还 AI」即可继续。"
    );
    emit_event(
        progress_tx,
        LivePlannerEvent::Status {
            phase: "human_takeover".to_owned(),
            message: msg.clone(),
        },
    );
    let total_ms = started.elapsed().as_millis() as u64;
    json!({
        "ok": true,
        "paused": true,
        "human_takeover": true,
        "source": "browser_agent",
        "device_id": device_id,
        "device_name": device_name,
        "rounds": round,
        "executed_lines": executed_lines,
        "summary": msg,
        "reply": msg,
        "steps": step_results,
        "clocks": { "total_ms": total_ms },
    })
}

/// Runs up to 8 closed-loop rounds driving visible Chrome (`browser.cdp`) on any local or Mesh desktop.
#[allow(clippy::too_many_arguments)]
pub async fn run_mesh_browser_agent<F, Fut>(
    llm: Arc<dyn LlmClient>,
    device_id: &str,
    device_name: &str,
    goal: &str,
    start_url: Option<&str>,
    allow_confirm: bool,
    virtual_mode: bool,
    virtual_display: Option<&str>,
    mut cancel_rx: watch::Receiver<bool>,
    progress_tx: Option<mpsc::UnboundedSender<LivePlannerEvent>>,
    invoke_rpc: F,
) -> Result<Value, String>
where
    F: Fn(String, Value) -> Fut + Send + Sync,
    Fut: Future<Output = Result<Value, String>> + Send,
{
    let started = Instant::now();
    let arbiter = DeviceTakeoverArbiter::global();
    let snap_init = arbiter.snapshot(device_id);
    if snap_init.human_takeover {
        return Ok(paused_for_takeover_result(
            device_id,
            device_name,
            snap_init.pause_reason.as_deref(),
            0,
            0,
            Vec::new(),
            started,
            progress_tx.as_ref(),
        ));
    }
    arbiter.check_ai_action_allowed(device_id, "browser.cdp")?;

    let mut current_tab_id: Option<String> = None;
    let mut history: Vec<String> = Vec::new();
    let mut step_results: Vec<Value> = Vec::new();
    let mut executed_lines: usize = 0;
    let mut last_title = String::new();

    if let Some(url) = start_url.and_then(sanitize_http_url) {
        emit_event(
            progress_tx.as_ref(),
            LivePlannerEvent::Status {
                phase: "browser_open".to_owned(),
                message: format!("在 {device_name} 打开网页…"),
            },
        );
        let open_res = match invoke_rpc(
            "browser.cdp".to_owned(),
            with_virtual_cdp_ctx(
                json!({ "op": "open", "url": url }),
                virtual_mode,
                virtual_display,
            ),
        )
        .await
        .map_err(map_cdp_rpc_error)
        {
            Ok(v) => v,
            Err(err) => {
                let s = arbiter.snapshot(device_id);
                if s.human_takeover || err.contains("human_takeover") {
                    return Ok(paused_for_takeover_result(
                        device_id,
                        device_name,
                        s.pause_reason.as_deref(),
                        0,
                        executed_lines,
                        step_results,
                        started,
                        progress_tx.as_ref(),
                    ));
                }
                return Err(err);
            }
        };
        if let Some(tid) = open_res.get("tab_id").and_then(Value::as_str) {
            current_tab_id = Some(tid.to_owned());
        }
        if let Some(t) = open_res.get("title").and_then(Value::as_str) {
            if !t.trim().is_empty() {
                last_title = t.to_owned();
            }
        }
    }

    for round in 1..=MAX_AGENT_ROUNDS {
        let s = arbiter.snapshot(device_id);
        if s.human_takeover {
            return Ok(paused_for_takeover_result(
                device_id,
                device_name,
                s.pause_reason.as_deref(),
                round,
                executed_lines,
                step_results,
                started,
                progress_tx.as_ref(),
            ));
        }
        if *cancel_rx.borrow() {
            return Err("用户取消或触发急停".to_owned());
        }
        arbiter.check_ai_action_allowed(device_id, "browser.cdp")?;

        let snap_res = match invoke_rpc(
            "browser.cdp".to_owned(),
            with_virtual_cdp_ctx(
                json!({
                    "op": "snapshot",
                    "tab_id": current_tab_id,
                }),
                virtual_mode,
                virtual_display,
            ),
        )
        .await
        .map_err(map_cdp_rpc_error)
        {
            Ok(v) => v,
            Err(err) => {
                let s = arbiter.snapshot(device_id);
                if s.human_takeover || err.contains("human_takeover") {
                    return Ok(paused_for_takeover_result(
                        device_id,
                        device_name,
                        s.pause_reason.as_deref(),
                        round,
                        executed_lines,
                        step_results,
                        started,
                        progress_tx.as_ref(),
                    ));
                }
                return Err(err);
            }
        };

        let active_tab_id = snap_res
            .get("tab_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if !active_tab_id.is_empty() {
            current_tab_id = Some(active_tab_id.clone());
        }

        let snap_val = snap_res
            .get("snapshot")
            .cloned()
            .ok_or_else(|| "browser.cdp snapshot 缺少 snapshot 字段".to_owned())?;
        let snap: DomSnapshot = serde_json::from_value(snap_val)
            .map_err(|e| format!("解析远端 DOM 快照失败: {e}"))?;
        let tabs: Vec<CdpTab> = snap_res
            .get("tabs")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();

        if !snap.title.trim().is_empty() {
            last_title = snap.title.clone();
        }

        let page_label = if snap.title.trim().is_empty() {
            snap.url.as_str()
        } else {
            snap.title.as_str()
        };
        emit_event(
            progress_tx.as_ref(),
            LivePlannerEvent::Status {
                phase: "browser_thinking".to_owned(),
                message: format!("第 {round}/{MAX_AGENT_ROUNDS} 轮思考：{page_label}"),
            },
        );

        let dom_text = format_dom_snapshot_for_llm(&snap, &tabs, &active_tab_id);
        let hist_str = if history.is_empty() {
            "无（第 1 轮）".to_owned()
        } else {
            history.join("\n")
        };
        let prompt = format!(
            "目标设备: {device_name}\n用户总目标: {goal}\n当前轮次: {round}/{MAX_AGENT_ROUNDS}\n\n已完成动作:\n{hist_str}\n\n{dom_text}\n请输出下一步单个 JSON 动作:"
        );

        let action = match call_server_llm_json_with_retry(
            &llm,
            BROWSER_AGENT_SYSTEM_PROMPT,
            &prompt,
            3200,
            cancel_rx.clone(),
            parse_browser_action,
        )
        .await
        {
            Ok(act) => act,
            Err(err) => {
                let s = arbiter.snapshot(device_id);
                if s.human_takeover {
                    return Ok(paused_for_takeover_result(
                        device_id,
                        device_name,
                        s.pause_reason.as_deref(),
                        round,
                        executed_lines,
                        step_results,
                        started,
                        progress_tx.as_ref(),
                    ));
                }
                return Err(err);
            }
        };

        let s = arbiter.snapshot(device_id);
        if s.human_takeover {
            return Ok(paused_for_takeover_result(
                device_id,
                device_name,
                s.pause_reason.as_deref(),
                round,
                executed_lines,
                step_results,
                started,
                progress_tx.as_ref(),
            ));
        }
        if *cancel_rx.borrow() {
            return Err("用户取消或触发急停".to_owned());
        }

        let sensitive = match &action {
            BrowserAction::Click { id, .. } => {
                let el = snap.elements.iter().find(|e| e.id == *id);
                detect_sensitive_dom_target(el, None)
            }
            BrowserAction::Type { id, text, .. } => {
                let el = snap.elements.iter().find(|e| e.id == *id);
                detect_sensitive_dom_target(el, Some(text))
            }
            BrowserAction::Open { url, .. } | BrowserAction::NewTab { url, .. } => {
                detect_sensitive_dom_target(None, Some(url))
            }
            _ => None,
        };

        if let Some((cat, reason)) = sensitive {
            if !allow_confirm {
                return Err(format!("confirm_required ({cat}): {reason}"));
            }
            let confirm_id = format!("cfm-{}", Uuid::new_v4().simple());
            let step_desc = action.short_label();
            let req = ConfirmRequest {
                confirm_id: confirm_id.clone(),
                device_id: device_id.to_owned(),
                display_id: 0,
                category: cat.to_owned(),
                summary: reason.clone(),
                command: format!("[{device_name}] {step_desc}"),
                timeout_secs: 30,
                expires_at_ms: Utc::now().timestamp_millis() + 30_000,
                x: None,
                y: None,
            };
            let broker = LiveConfirmBroker::global();
            let approved = tokio::select! {
                res = broker.request_confirmation(req) => res,
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        let _ = broker.resolve(&confirm_id, false, "用户取消或触发急停");
                    }
                    false
                }
            };
            if *cancel_rx.borrow() {
                return Err("用户取消或触发急停".to_owned());
            }
            if !approved {
                return Err(format!("敏感网页操作已取消或确认超时：{reason}"));
            }
        }

        if let BrowserAction::Done { summary } = action {
            let total_ms = started.elapsed().as_millis() as u64;
            let clocks = json!({ "total_ms": total_ms });
            emit_event(
                progress_tx.as_ref(),
                LivePlannerEvent::Done {
                    total_lines: executed_lines,
                    executed_lines,
                    clocks: clocks.clone(),
                },
            );
            LiveMetricsStore::global().record(SixClocksRecord {
                id: format!("clk-{}", Uuid::new_v4().simple()),
                timestamp: Utc::now().to_rfc3339(),
                device_id: device_id.to_owned(),
                source: "browser_agent".to_owned(),
                mode: if virtual_mode {
                    "background".to_owned()
                } else {
                    "drive".to_owned()
                },
                command: goal.chars().take(64).collect(),
                observe_ms: 0,
                transport_ms: 0,
                infer_ms: 0,
                gate_ms: 0,
                dispatch_ms: total_ms,
                feedback_ms: 0,
                total_ms,
                ok: true,
                detail: format!("rounds={round},executed={executed_lines}"),
            });
            return Ok(json!({
                "ok": true,
                "source": "browser_agent",
                "device_id": device_id,
                "device_name": device_name,
                "rounds": round,
                "executed_lines": executed_lines,
                "summary": summary,
                "reply": summary,
                "steps": step_results,
                "clocks": clocks,
            }));
        }

        let step_desc = action.short_label();
        emit_event(
            progress_tx.as_ref(),
            LivePlannerEvent::Status {
                phase: "browser_step".to_owned(),
                message: format!("第 {round} 轮：{step_desc}"),
            },
        );

        let step_t0 = Instant::now();
        let rpc_params = match &action {
            BrowserAction::Open { url, .. } => json!({ "op": "open", "url": url }),
            BrowserAction::Click { id, .. } => json!({
                "op": "click",
                "id": id,
                "tab_id": current_tab_id,
                "highlight_label": "小牛点击",
            }),
            BrowserAction::Type { id, text, submit, .. } => json!({
                "op": "type",
                "id": id,
                "text": text,
                "submit": submit,
                "tab_id": current_tab_id,
            }),
            BrowserAction::Scroll { direction, px, .. } => json!({
                "op": "scroll",
                "direction": direction,
                "px": px,
                "tab_id": current_tab_id,
            }),
            BrowserAction::Back { .. } => json!({
                "op": "nav",
                "dir": "back",
                "tab_id": current_tab_id,
            }),
            BrowserAction::Forward { .. } => json!({
                "op": "nav",
                "dir": "forward",
                "tab_id": current_tab_id,
            }),
            BrowserAction::Reload { .. } => json!({
                "op": "nav",
                "dir": "reload",
                "tab_id": current_tab_id,
            }),
            BrowserAction::NewTab { url, .. } => json!({
                "op": "new_tab",
                "url": url,
            }),
            BrowserAction::SwitchTab { index, .. } => json!({
                "op": "switch_tab",
                "index": index,
            }),
            BrowserAction::CloseTab { .. } => json!({
                "op": "close_tab",
                "tab_id": current_tab_id,
            }),
            BrowserAction::Key { key, .. } => json!({
                "op": "key",
                "key": key,
                "tab_id": current_tab_id,
            }),
            BrowserAction::Wait { ms, .. } => json!({
                "op": "wait",
                "ms": ms,
            }),
            BrowserAction::Done { .. } => unreachable!(),
        };

        let exec_res = invoke_rpc(
            "browser.cdp".to_owned(),
            with_virtual_cdp_ctx(rpc_params, virtual_mode, virtual_display),
        )
        .await
        .map_err(map_cdp_rpc_error);
        let step_ms = step_t0.elapsed().as_millis() as u64;

        match exec_res {
            Ok(detail) => {
                executed_lines += 1;
                if let Some(tid) = detail.get("tab_id").and_then(Value::as_str) {
                    if !tid.is_empty() {
                        current_tab_id = Some(tid.to_owned());
                    }
                }
                let tab_note = if detail.get("new_tab_switched").and_then(Value::as_bool)
                    == Some(true)
                {
                    let new_title = detail
                        .get("active_title")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    format!("已自动切入新标签页「{new_title}」")
                } else {
                    "已执行".to_owned()
                };

                history.push(format!("- 第{round}轮: {step_desc} -> {tab_note}"));
                emit_event(
                    progress_tx.as_ref(),
                    LivePlannerEvent::LineExecuted {
                        index: executed_lines,
                        line: step_desc.clone(),
                        ok: true,
                        detail: detail.clone(),
                        elapsed_ms: step_ms,
                    },
                );
                step_results.push(json!({
                    "round": round,
                    "action": step_desc,
                    "ok": true,
                    "elapsed_ms": step_ms,
                }));
            }
            Err(err) => {
                let s = arbiter.snapshot(device_id);
                if s.human_takeover || err.contains("human_takeover") {
                    return Ok(paused_for_takeover_result(
                        device_id,
                        device_name,
                        s.pause_reason.as_deref(),
                        round,
                        executed_lines,
                        step_results,
                        started,
                        progress_tx.as_ref(),
                    ));
                }
                if err.starts_with("BROWSER_CDP_UNSUPPORTED:") {
                    return Err(err);
                }
                history.push(format!("- 第{round}轮尝试失败: {step_desc} ({err})"));
                emit_event(
                    progress_tx.as_ref(),
                    LivePlannerEvent::LineExecuted {
                        index: executed_lines + 1,
                        line: step_desc.clone(),
                        ok: false,
                        detail: json!({ "error": err }),
                        elapsed_ms: step_ms,
                    },
                );
                step_results.push(json!({
                    "round": round,
                    "action": step_desc,
                    "ok": false,
                    "error": err,
                    "elapsed_ms": step_ms,
                }));
                if round == MAX_AGENT_ROUNDS {
                    return Err(format!("网页操作未完成：{err}"));
                }
            }
        }
    }

    let total_ms = started.elapsed().as_millis() as u64;
    let summary = format!("已完成 {MAX_AGENT_ROUNDS} 轮网页操作，当前页面：{last_title}");
    let clocks = json!({ "total_ms": total_ms });
    emit_event(
        progress_tx.as_ref(),
        LivePlannerEvent::Done {
            total_lines: executed_lines,
            executed_lines,
            clocks: clocks.clone(),
        },
    );
    Ok(json!({
        "ok": true,
        "source": "browser_agent",
        "device_id": device_id,
        "device_name": device_name,
        "rounds": MAX_AGENT_ROUNDS,
        "executed_lines": executed_lines,
        "summary": summary,
        "reply": summary,
        "steps": step_results,
        "clocks": clocks,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repairs_unescaped_inner_quotes_and_trailing_commas() {
        let broken = r#"{"op":"type","id":1,"text":"今天天气","submit":true,"note":"在百度搜索框输入"今天天气"并提交",}"#;
        let parsed = parse_browser_action(broken).expect("must repair inner unescaped quotes");
        assert_eq!(
            parsed,
            BrowserAction::Type {
                id: 1,
                text: "今天天气".to_owned(),
                submit: true,
                note: "在百度搜索框输入\"今天天气\"并提交".to_owned(),
            }
        );

        let multiline = "{\n  \"op\": \"done\",\n  \"summary\": \"今日天气：\n晴转多云\"\n}";
        assert_eq!(
            parse_browser_action(multiline).unwrap(),
            BrowserAction::Done {
                summary: "今日天气： 晴转多云".to_owned(),
            }
        );
    }

    #[test]
    fn parses_smart_intent_router_with_target_device() {
        let raw = r#"{"route":"browser_task","target_device":"WORK-M","start_url":"https://www.baidu.com/s?wd=7900xtx 价格","goal":"查「7900xtx」参考价格"}"#;
        let parsed = parse_smart_intent_decision(raw).unwrap();
        assert_eq!(parsed.target_device.as_deref(), Some("WORK-M"));
        assert_eq!(
            parsed.decision,
            SmartIntentDecision::BrowserTask {
                start_url: Some("https://www.baidu.com/s?wd=7900xtx%20价格".to_owned()),
                goal: "查「7900xtx」参考价格".to_owned(),
            }
        );

        let mode_alias = r#"{"mode":"device_action","target_device":"Xiaomi-2206122SC","instruction":"打开微信"}"#;
        let parsed2 = parse_smart_intent_decision(mode_alias).unwrap();
        assert_eq!(parsed2.target_device.as_deref(), Some("Xiaomi-2206122SC"));
        assert_eq!(
            parsed2.decision,
            SmartIntentDecision::DeviceAction {
                instruction: "打开微信".to_owned(),
            }
        );

        let motor_json = r#"{"route":"motor_action","objective":"把进度条拖到45秒"}"#;
        let parsed3 = parse_smart_intent_decision(motor_json).unwrap();
        assert_eq!(
            parsed3.decision,
            SmartIntentDecision::MotorAction {
                objective: "把进度条拖到45秒".to_owned(),
            }
        );
    }

    #[tokio::test]
    async fn browser_cdp_validates_params_cleanly() {
        let missing_op = execute_local_browser_cdp(json!({}), true).await;
        assert!(missing_op.is_err());

        let bad_url =
            execute_local_browser_cdp(json!({ "op": "open", "url": "file:///etc/passwd" }), true)
                .await;
        assert!(bad_url.is_err());

        let bad_op = execute_local_browser_cdp(json!({ "op": "invalid_op" }), true).await;
        assert!(bad_op.is_err());
    }

    #[test]
    fn with_virtual_cdp_ctx_injects_background_and_display() {
        let out = with_virtual_cdp_ctx(json!({ "op": "open", "url": "https://a.com" }), true, Some("HEADLESS-1"));
        assert_eq!(out["background"], true);
        assert_eq!(out["display"], "HEADLESS-1");

        let no_bg = with_virtual_cdp_ctx(json!({ "op": "snapshot" }), false, Some("  "));
        assert!(no_bg.get("background").is_none());
        assert!(no_bg.get("display").is_none());
    }

    struct UnusedLlm;

    #[async_trait::async_trait]
    impl crate::llm::LlmClient for UnusedLlm {
        async fn complete(
            &self,
            _req: CompletionRequest,
            _events: Option<crate::llm::EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<crate::llm::CompletionResponse, crate::llm::LlmError> {
            unreachable!("LLM should not be called when human takeover is active");
        }
    }

    #[tokio::test]
    async fn browser_agent_yields_cleanly_on_human_takeover() {
        let dev = "test-takeover-browser-yield";
        let arbiter = DeviceTakeoverArbiter::global();
        let _ = arbiter.set_human_takeover(dev, Some("测试虚拟屏接管".to_owned()));
        let (_tx, rx) = watch::channel(false);
        let res = run_mesh_browser_agent(
            Arc::new(UnusedLlm),
            dev,
            "TestNode",
            "查天气",
            None,
            false,
            true,
            Some("@virtual"),
            rx,
            None,
            |_act, _params| async { Ok(json!({})) },
        )
        .await;
        let _ = arbiter.resume_agent(dev);

        let val = res.expect("human takeover should yield paused Ok rather than hard error");
        assert_eq!(val["ok"], true);
        assert_eq!(val["paused"], true);
        assert_eq!(val["human_takeover"], true);
        assert_eq!(val["device_id"], dev);
    }
}
