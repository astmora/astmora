use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde_json::{json, Map, Value};

use crate::{daemon_ctl, hosts};

const DEFAULT_TIMEOUT_MS: u64 = 25_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlCliInvocation {
    pub home: Option<PathBuf>,
    pub base: Option<String>,
    pub token: Option<String>,
    pub kind: ControlCliKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlCliKind {
    Control(Vec<String>),
    Desktop(Vec<String>),
    Phone(Vec<String>),
}

#[derive(Clone, Debug)]
struct ControlDeviceDto {
    id: String,
    node_id: String,
    kind: String,
    name: String,
    host_platform: String,
    is_local: bool,
    online: bool,
}

impl ControlDeviceDto {
    fn is_phone(&self) -> bool {
        self.kind.eq_ignore_ascii_case("phone")
            || self.host_platform.eq_ignore_ascii_case("android")
            || self.host_platform.eq_ignore_ascii_case("harmonyos")
    }
}

struct CommonFlags {
    base: Option<String>,
    host: Option<String>,
    token: Option<String>,
    device: Option<String>,
    ai: bool,
    pretty: bool,
    save: Option<PathBuf>,
    omit_image: bool,
    timeout_ms: Option<u64>,
    refresh: bool,
    type_filter: Option<String>,
    online_only: bool,
    display: Option<String>,
    display_id: Option<i64>,
    max_edge: Option<u32>,
    quality: Option<u8>,
    limit: Option<u32>,
    no_ocr: bool,
    json_raw: Option<String>,
    button: Option<String>,
    double_click: bool,
    long_press: bool,
    submit: bool,
    clear: bool,
    target: Option<String>,
    duration_ms: Option<u64>,
    x: Option<i64>,
    y: Option<i64>,
    mode: Option<String>,
    count: Option<u8>,
    width: Option<u32>,
    height: Option<u32>,
    scale_percent: Option<u32>,
    stream: Option<String>,
    hour: Option<u32>,
    minute: Option<u32>,
    seconds: Option<u64>,
    message: Option<String>,
    title: Option<String>,
    body: Option<String>,
    reason: Option<String>,
    mark: Option<u32>,
    no_som: bool,
    grid: bool,
    crop: Option<String>,
    no_verify: bool,
    settle_ms: Option<u64>,
    som_after: bool,
    positionals: Vec<String>,
}

impl Default for CommonFlags {
    fn default() -> Self {
        Self {
            base: None,
            host: None,
            token: None,
            device: None,
            ai: false,
            pretty: false,
            save: None,
            omit_image: false,
            timeout_ms: None,
            refresh: false,
            type_filter: None,
            online_only: false,
            display: None,
            display_id: None,
            max_edge: None,
            quality: None,
            limit: None,
            no_ocr: false,
            json_raw: None,
            button: None,
            double_click: false,
            long_press: false,
            submit: false,
            clear: false,
            target: None,
            duration_ms: None,
            x: None,
            y: None,
            mode: None,
            count: None,
            width: None,
            height: None,
            scale_percent: None,
            stream: None,
            hour: None,
            minute: None,
            seconds: None,
            message: None,
            title: None,
            body: None,
            reason: None,
            mark: None,
            no_som: false,
            grid: false,
            crop: None,
            no_verify: false,
            settle_ms: None,
            som_after: false,
            positionals: Vec::new(),
        }
    }
}

fn parse_flags(args: &[String]) -> Result<CommonFlags, String> {
    let mut f = CommonFlags::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let next_val = |idx: &mut usize, flag: &str| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("{flag} 缺少参数值"))
        };
        match a {
            "--base" => f.base = Some(next_val(&mut i, a)?),
            "--host" => f.host = Some(next_val(&mut i, a)?),
            "--token" => f.token = Some(next_val(&mut i, a)?),
            "-d" | "--device" => f.device = Some(next_val(&mut i, a)?),
            "--ai" => f.ai = true,
            "--pretty" | "--json-pretty" => f.pretty = true,
            "--save" => f.save = Some(PathBuf::from(next_val(&mut i, a)?)),
            "--omit-image" => f.omit_image = true,
            "--refresh" => f.refresh = true,
            "--online" => f.online_only = true,
            "--no-ocr" => f.no_ocr = true,
            "--no-som" => f.no_som = true,
            "--grid" => f.grid = true,
            "--no-verify" => f.no_verify = true,
            "--som-after" => f.som_after = true,
            "--mark" => {
                let raw = next_val(&mut i, a)?;
                f.mark = Some(
                    raw.trim()
                        .trim_start_matches('#')
                        .parse::<u32>()
                        .map_err(|_| format!("--mark 不是有效整数: {raw}"))?,
                );
            }
            "--crop" => f.crop = Some(next_val(&mut i, a)?),
            "--settle-ms" => {
                let raw = next_val(&mut i, a)?;
                f.settle_ms = Some(
                    raw.trim()
                        .parse::<u64>()
                        .map_err(|_| format!("--settle-ms 不是有效整数: {raw}"))?,
                );
            }
            "--double" => f.double_click = true,
            "--long-press" => f.long_press = true,
            "--submit" => f.submit = true,
            "--clear" => f.clear = true,
            "--type" => f.type_filter = Some(next_val(&mut i, a)?),
            "--display" => {
                let raw = next_val(&mut i, a)?;
                if let Ok(num) = raw.trim().parse::<i64>() {
                    f.display_id = Some(num);
                } else {
                    f.display = Some(raw);
                }
            }
            "--display-id" => {
                let raw = next_val(&mut i, a)?;
                f.display_id = Some(
                    raw.trim()
                        .parse::<i64>()
                        .map_err(|_| format!("--display-id 不是有效整数: {raw}"))?,
                );
            }
            "--max-edge" | "--max-long-edge" => {
                let raw = next_val(&mut i, a)?;
                f.max_edge = Some(
                    raw.trim()
                        .parse::<u32>()
                        .map_err(|_| format!("{a} 不是有效整数: {raw}"))?,
                );
            }
            "--quality" => {
                let raw = next_val(&mut i, a)?;
                f.quality = Some(
                    raw.trim()
                        .parse::<u8>()
                        .map_err(|_| format!("--quality 不是有效整数: {raw}"))?,
                );
            }
            "--limit" => {
                let raw = next_val(&mut i, a)?;
                f.limit = Some(
                    raw.trim()
                        .parse::<u32>()
                        .map_err(|_| format!("--limit 不是有效整数: {raw}"))?,
                );
            }
            "--timeout-ms" => {
                let raw = next_val(&mut i, a)?;
                f.timeout_ms = Some(
                    raw.trim()
                        .parse::<u64>()
                        .map_err(|_| format!("--timeout-ms 不是有效整数: {raw}"))?,
                );
            }
            "--json" => {
                // Support both `--json` (pretty print) and `--json '{...}'` (JSON payload)
                if let Some(next) = args.get(i + 1) {
                    let t = next.trim();
                    if t.starts_with('{') || t.starts_with('[') {
                        i += 1;
                        f.json_raw = Some(next.clone());
                    } else {
                        f.pretty = true;
                    }
                } else {
                    f.pretty = true;
                }
            }
            "--params" => f.json_raw = Some(next_val(&mut i, a)?),
            "--button" => f.button = Some(next_val(&mut i, a)?),
            "--target" => f.target = Some(next_val(&mut i, a)?),
            "--duration" | "--duration-ms" => {
                let raw = next_val(&mut i, a)?;
                f.duration_ms = Some(
                    raw.trim()
                        .parse::<u64>()
                        .map_err(|_| format!("{a} 不是有效整数: {raw}"))?,
                );
            }
            "--x" => {
                let raw = next_val(&mut i, a)?;
                f.x = Some(
                    raw.trim()
                        .parse::<i64>()
                        .map_err(|_| format!("--x 不是有效整数: {raw}"))?,
                );
            }
            "--y" => {
                let raw = next_val(&mut i, a)?;
                f.y = Some(
                    raw.trim()
                        .parse::<i64>()
                        .map_err(|_| format!("--y 不是有效整数: {raw}"))?,
                );
            }
            "--mode" => f.mode = Some(next_val(&mut i, a)?),
            "--count" => {
                let raw = next_val(&mut i, a)?;
                f.count = Some(
                    raw.trim()
                        .parse::<u8>()
                        .map_err(|_| format!("--count 不是有效整数: {raw}"))?,
                );
            }
            "--width" => {
                let raw = next_val(&mut i, a)?;
                f.width = Some(
                    raw.trim()
                        .parse::<u32>()
                        .map_err(|_| format!("--width 不是有效整数: {raw}"))?,
                );
            }
            "--height" => {
                let raw = next_val(&mut i, a)?;
                f.height = Some(
                    raw.trim()
                        .parse::<u32>()
                        .map_err(|_| format!("--height 不是有效整数: {raw}"))?,
                );
            }
            "--scale" | "--scale-percent" => {
                let raw = next_val(&mut i, a)?;
                f.scale_percent = Some(
                    raw.trim()
                        .parse::<u32>()
                        .map_err(|_| format!("{a} 不是有效整数: {raw}"))?,
                );
            }
            "--stream" => f.stream = Some(next_val(&mut i, a)?),
            "--hour" => {
                let raw = next_val(&mut i, a)?;
                f.hour = Some(
                    raw.trim()
                        .parse::<u32>()
                        .map_err(|_| format!("--hour 不是有效整数: {raw}"))?,
                );
            }
            "--minute" => {
                let raw = next_val(&mut i, a)?;
                f.minute = Some(
                    raw.trim()
                        .parse::<u32>()
                        .map_err(|_| format!("--minute 不是有效整数: {raw}"))?,
                );
            }
            "--seconds" => {
                let raw = next_val(&mut i, a)?;
                f.seconds = Some(
                    raw.trim()
                        .parse::<u64>()
                        .map_err(|_| format!("--seconds 不是有效整数: {raw}"))?,
                );
            }
            "--message" => f.message = Some(next_val(&mut i, a)?),
            "--title" => f.title = Some(next_val(&mut i, a)?),
            "--body" => f.body = Some(next_val(&mut i, a)?),
            "--reason" => f.reason = Some(next_val(&mut i, a)?),
            "--" => {
                f.positionals.extend(args[i + 1..].iter().cloned());
                break;
            }
            other if other.starts_with('-') => {
                // Allow negative numbers (e.g. scroll -3) as positional arguments.
                if other.parse::<i64>().is_ok() {
                    f.positionals.push(other.to_owned());
                } else {
                    return Err(format!("未知参数: {other}"));
                }
            }
            pos => f.positionals.push(pos.to_owned()),
        }
        i += 1;
    }
    Ok(f)
}

fn resolve_control_connection(
    home: Option<&Path>,
    explicit_base: Option<&str>,
    explicit_host: Option<&str>,
    explicit_token: Option<&str>,
) -> (String, Option<String>) {
    let env_token = explicit_token
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("ASTMORA_TOKEN")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        });

    if let Some(base) = explicit_base.map(str::trim).filter(|s| !s.is_empty()) {
        return (base.trim_end_matches('/').to_owned(), env_token);
    }
    if let Ok(env_base) = std::env::var("ASTMORA_BASE") {
        let trimmed = env_base.trim();
        if !trimmed.is_empty() {
            return (trimmed.trim_end_matches('/').to_owned(), env_token);
        }
    }

    let resolved_home = daemon_ctl::resolve_home(home);
    let store = hosts::load_host_store(&resolved_home);
    let target_host = explicit_host
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|needle| hosts::find_host(&store, needle))
        .or_else(|| {
            store
                .active_host
                .as_deref()
                .and_then(|active| hosts::find_host(&store, active))
        });

    if let Some(saved) = target_host {
        let url = saved
            .last_working_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                saved
                    .endpoints
                    .first()
                    .map(|e| e.url.trim())
                    .filter(|s| !s.is_empty())
            });
        if let Some(u) = url {
            let tok = env_token.or_else(|| {
                saved
                    .device_token
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });
            return (u.trim_end_matches('/').to_owned(), tok);
        }
    }

    let daemon_json = resolved_home.join("daemon.json");
    if let Ok(raw) = fs::read_to_string(&daemon_json) {
        if let Ok(val) = serde_json::from_str::<Value>(&raw) {
            if let Some(bind) = val.get("bind").and_then(Value::as_str) {
                let clean = bind.trim();
                if let Some(port) = clean.strip_prefix("0.0.0.0:") {
                    return (format!("http://127.0.0.1:{port}"), env_token);
                }
                if let Some(port) = clean.strip_prefix("[::]:") {
                    return (format!("http://127.0.0.1:{port}"), env_token);
                }
                if !clean.is_empty() {
                    let url = if clean.starts_with("http://") || clean.starts_with("https://") {
                        clean.trim_end_matches('/').to_owned()
                    } else {
                        format!("http://{clean}")
                    };
                    return (url, env_token);
                }
            }
        }
    }
    ("http://127.0.0.1:8000".to_owned(), env_token)
}

fn build_http_client(timeout_ms: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms.clamp(2_000, 130_000)))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))
}

async fn fetch_devices_raw(
    base: &str,
    token: Option<&str>,
    refresh: bool,
) -> Result<Value, String> {
    let client = build_http_client(15_000)?;
    let qs = if refresh { "?refresh=true" } else { "" };
    let url = format!("{base}/api/control/devices{qs}");
    let mut req = client.get(&url).header("accept", "application/json");
    if let Some(tok) = token {
        req = req.header("authorization", format!("Bearer {tok}"));
    }
    let resp = req.send().await.map_err(|e| {
        format!(
            "连接 Astmora 控制服务 ({url}) 失败：{e}\n提示：请先运行 `astmora daemon start` 或用 `--base http://<host>:8000` 指定服务端地址。"
        )
    })?;
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析设备列表响应失败：{e}"))?;
    if !status.is_success() {
        let msg = body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("请求失败");
        return Err(format!("查询控制设备失败 (HTTP {status}): {msg}"));
    }
    Ok(body)
}

fn parse_device_dtos(raw: &Value) -> Vec<ControlDeviceDto> {
    let mut out: Vec<ControlDeviceDto> = Vec::new();
    let Some(arr) = raw.get("devices").and_then(Value::as_array) else {
        return out;
    };
    for v in arr {
        let Some(id) = v.get("id").and_then(Value::as_str).map(str::to_owned) else {
            continue;
        };
        let node_id = v
            .get("node_id")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_owned();
        let is_ws_bridge = v.get("transport").and_then(Value::as_str) == Some("ws_bridge");
        if is_ws_bridge && !node_id.is_empty() && node_id != id {
            out.retain(|existing| existing.id != node_id);
        }
        out.push(ControlDeviceDto {
            id,
            node_id,
            kind: v
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("desktop")
                .to_owned(),
            name: v
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            host_platform: v
                .get("host_platform")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            is_local: v
                .get("is_local")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            online: v.get("online").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    out
}

fn resolve_device_id(
    devices: &[ControlDeviceDto],
    requested: Option<&str>,
    preferred_kind: Option<&str>,
) -> Result<String, String> {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        if raw.eq_ignore_ascii_case("local") || raw.eq_ignore_ascii_case("self") {
            if let Some(local) = devices.iter().find(|d| d.is_local) {
                return Ok(local.id.clone());
            }
            return Ok("local".to_owned());
        }
        if let Some(exact) = devices.iter().find(|d| d.id == raw || d.node_id == raw) {
            if !exact.online {
                return Err(format!("设备 `{}` ({}) 当前离线", exact.name, exact.id));
            }
            return Ok(exact.id.clone());
        }
        let lower = raw.to_ascii_lowercase();
        let exact_name: Vec<&ControlDeviceDto> = devices
            .iter()
            .filter(|d| d.online && d.name.to_ascii_lowercase() == lower)
            .collect();
        if exact_name.len() == 1 {
            return Ok(exact_name[0].id.clone());
        }
        let partial: Vec<&ControlDeviceDto> = devices
            .iter()
            .filter(|d| d.online && d.name.to_ascii_lowercase().contains(&lower))
            .collect();
        if partial.len() == 1 {
            return Ok(partial[0].id.clone());
        }
        let online_list = devices
            .iter()
            .filter(|d| d.online)
            .map(|d| format!("{} (`{}`, {})", d.name, d.id, d.kind))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "未找到匹配的在线设备 `{raw}`。当前在线可控设备：{}",
            if online_list.is_empty() {
                "无".to_owned()
            } else {
                online_list
            }
        ));
    }

    if preferred_kind == Some("phone") {
        let phones: Vec<&ControlDeviceDto> = devices
            .iter()
            .filter(|d| d.online && d.is_phone())
            .collect();
        return match phones.len() {
            0 => Err(
                "当前没有在线的 Android 手机设备。请确认手机端 Astmora App 已连接本服务并在线。"
                    .to_owned(),
            ),
            1 => Ok(phones[0].id.clone()),
            _ => {
                let list = phones
                    .iter()
                    .map(|d| format!("{} (`{}`)", d.name, d.id))
                    .collect::<Vec<_>>()
                    .join("、");
                Err(format!(
                    "检测到多台在线手机（{list}），请使用 `-d <设备名或ID>` 指定目标手机。"
                ))
            }
        };
    }

    if let Some(local) = devices.iter().find(|d| d.is_local && d.online) {
        return Ok(local.id.clone());
    }
    devices
        .iter()
        .find(|d| d.online)
        .map(|d| d.id.clone())
        .ok_or_else(|| "当前没有可用的在线控制设备".to_owned())
}

async fn invoke_control_api(
    base: &str,
    token: Option<&str>,
    device_id: &str,
    action: &str,
    params: Value,
    ai: bool,
    timeout_ms: Option<u64>,
) -> Result<Value, String> {
    let eff_timeout = timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS).clamp(1_000, 120_000);
    let client = build_http_client(eff_timeout + 5_000)?;
    let url = format!("{base}/api/control/devices/{}/invoke", url_encode(device_id));
    let mut req = client
        .post(&url)
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .json(&json!({
            "action": action,
            "params": params,
            "ai": ai,
            "timeout_ms": eff_timeout,
        }));
    if let Some(tok) = token {
        req = req.header("authorization", format!("Bearer {tok}"));
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("调用 {url} 失败：{e}"))?;
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析控制响应失败：{e}"))?;
    if !status.is_success() {
        let msg = body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("执行失败");
        return Err(format!("执行 `{action}` 失败 (HTTP {status}): {msg}"));
    }
    Ok(body)
}

fn url_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

pub(crate) fn postprocess_screenshot_payload(
    body: &mut Value,
    save_path: Option<&Path>,
    omit_image: bool,
) -> Result<(), String> {
    let target_obj = if let Some(res) = body.get_mut("result").and_then(Value::as_object_mut) {
        res
    } else if let Some(root) = body.as_object_mut() {
        root
    } else {
        return Ok(());
    };

    let b64 = target_obj
        .get("image_b64")
        .and_then(Value::as_str)
        .or_else(|| target_obj.get("imageBase64").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if let Some(path) = save_path {
        if let Some(ref encoded) = b64 {
            let bytes = B64
                .decode(encoded)
                .map_err(|e| format!("解码截图 base64 失败：{e}"))?;
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建截图目录 {} 失败：{e}", parent.display()))?;
            }
            fs::write(path, &bytes)
                .map_err(|e| format!("写入截图文件 {} 失败：{e}", path.display()))?;
            target_obj.remove("image_b64");
            target_obj.remove("imageBase64");
            target_obj.insert(
                "saved_path".to_owned(),
                json!(path.to_string_lossy().to_string()),
            );
            target_obj.insert("image_bytes".to_owned(), json!(bytes.len()));
        }
    } else if omit_image {
        target_obj.remove("image_b64");
        target_obj.remove("imageBase64");
    }
    Ok(())
}

fn print_json(val: &Value, pretty: bool) {
    if pretty {
        println!(
            "{}",
            serde_json::to_string_pretty(val).unwrap_or_else(|_| val.to_string())
        );
    } else {
        println!("{val}");
    }
}

pub async fn run_control_cli(inv: ControlCliInvocation) -> Result<(), String> {
    let args = match &inv.kind {
        ControlCliKind::Control(v) | ControlCliKind::Desktop(v) | ControlCliKind::Phone(v) => v,
    };
    if args.first().map(String::as_str).is_some_and(|a| matches!(a, "-h" | "--help" | "help")) {
        print_control_help(&inv.kind);
        return Ok(());
    }

    let flags = parse_flags(args)?;
    let (base, token) = resolve_control_connection(
        inv.home.as_deref(),
        flags.base.as_deref().or(inv.base.as_deref()),
        flags.host.as_deref(),
        flags.token.as_deref().or(inv.token.as_deref()),
    );

    match inv.kind {
        ControlCliKind::Control(_) => run_control_subcommand(&base, token.as_deref(), flags).await,
        ControlCliKind::Desktop(_) => run_desktop_subcommand(&base, token.as_deref(), flags).await,
        ControlCliKind::Phone(_) => run_phone_subcommand(&base, token.as_deref(), flags).await,
    }
}

async fn run_control_subcommand(
    base: &str,
    token: Option<&str>,
    flags: CommonFlags,
) -> Result<(), String> {
    let sub = flags
        .positionals
        .first()
        .map(String::as_str)
        .unwrap_or("devices");
    match sub {
        "devices" | "list" | "ls" => {
            let mut raw = fetch_devices_raw(base, token, flags.refresh).await?;
            if let Some(arr) = raw.get_mut("devices").and_then(Value::as_array_mut) {
                if let Some(ref tf) = flags.type_filter {
                    let want = tf.trim().to_ascii_lowercase();
                    arr.retain(|d| {
                        let k = d
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        k == want
                    });
                }
                if flags.online_only {
                    arr.retain(|d| d.get("online").and_then(Value::as_bool).unwrap_or(false));
                }
            }
            print_json(&raw, flags.pretty);
            Ok(())
        }
        "invoke" => {
            let device_arg = flags
                .device
                .as_deref()
                .or_else(|| flags.positionals.get(1).map(String::as_str))
                .ok_or_else(|| {
                    "用法：astmora control invoke <device> <action> [--json '{...}'] [--ai] [--save PATH] [--pretty]"
                        .to_owned()
                })?;
            let action_idx = if flags.device.is_some() { 1 } else { 2 };
            let action = flags
                .positionals
                .get(action_idx)
                .map(String::as_str)
                .ok_or_else(|| "缺少 <action> 参数".to_owned())?;
            let params: Value = match flags.json_raw.as_deref() {
                Some(raw) => {
                    serde_json::from_str(raw).map_err(|e| format!("解析 --json 失败：{e}"))?
                }
                None => json!({}),
            };
            let raw_devs = fetch_devices_raw(base, token, false).await?;
            let dtos = parse_device_dtos(&raw_devs);
            let device_id = resolve_device_id(&dtos, Some(device_arg), None)?;
            let mut resp = invoke_control_api(
                base,
                token,
                &device_id,
                action,
                params,
                flags.ai,
                flags.timeout_ms,
            )
            .await?;
            postprocess_screenshot_payload(&mut resp, flags.save.as_deref(), flags.omit_image)?;
            print_json(&resp, flags.pretty);
            Ok(())
        }
        other => Err(format!(
            "未知 control 子命令 `{other}`（支持：devices / invoke）"
        )),
    }
}

const DESKTOP_SUBCMDS: &[&str] = &[
    "status",
    "observe",
    "act",
    "batch",
    "macro",
    "rdp",
    "screen",
    "ui",
    "input",
    "clipboard",
    "virtual",
    "takeover",
    "devices",
];

async fn run_desktop_subcommand(
    base: &str,
    token: Option<&str>,
    flags: CommonFlags,
) -> Result<(), String> {
    if flags.positionals.is_empty() {
        print_control_help(&ControlCliKind::Desktop(Vec::new()));
        return Ok(());
    }
    // Allow both `astmora desktop status` (defaults to local) and `astmora desktop <device> status`.
    let (dev_arg, rest): (Option<&str>, &[String]) = if flags.device.is_some() {
        (flags.device.as_deref(), &flags.positionals)
    } else if DESKTOP_SUBCMDS.contains(&flags.positionals[0].as_str()) {
        (None, &flags.positionals)
    } else {
        (Some(flags.positionals[0].as_str()), &flags.positionals[1..])
    };
    let sub = rest
        .first()
        .map(String::as_str)
        .ok_or_else(|| "缺少 desktop 子命令（status / screen / ui / input / clipboard / virtual / takeover）".to_owned())?;

    if sub == "devices" {
        let mut raw = fetch_devices_raw(base, token, flags.refresh).await?;
        if let Some(arr) = raw.get_mut("devices").and_then(Value::as_array_mut) {
            arr.retain(|d| d.get("kind").and_then(Value::as_str) == Some("desktop"));
        }
        print_json(&raw, flags.pretty);
        return Ok(());
    }

    let mut raw_devs = fetch_devices_raw(base, token, false).await?;
    let mut dtos = parse_device_dtos(&raw_devs);
    let device_id = match resolve_device_id(&dtos, dev_arg, Some("desktop")) {
        Ok(id) => id,
        Err(_) => {
            raw_devs = fetch_devices_raw(base, token, true).await?;
            dtos = parse_device_dtos(&raw_devs);
            resolve_device_id(&dtos, dev_arg, Some("desktop"))?
        }
    };

    if sub == "rdp" {
        let client = build_http_client(15_000)?;
        let url = format!("{base}/api/control/devices/{}/rdp-tunnel", url_encode(&device_id));
        let mut req = client
            .post(&url)
            .header("content-type", "application/json")
            .header("accept", "application/json")
            .json(&json!({ "port": 3389 }));
        if let Some(tok) = token {
            req = req.header("authorization", format!("Bearer {tok}"));
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("建立 Mesh RDP 隧道失败：{e}"))?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析 RDP 隧道响应失败：{e}"))?;
        if !status.is_success() {
            let msg = body
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("建立 RDP 隧道失败");
            return Err(format!("建立 RDP 隧道失败 (HTTP {status}): {msg}"));
        }
        let port = body
            .get("port")
            .and_then(Value::as_u64)
            .ok_or_else(|| "响应缺少隧道端口".to_owned())? as u16;
        let host = reqwest::Url::parse(base)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_else(|| "127.0.0.1".to_owned());
        let addr = format!("{host}:{port}");
        let mut launched_with: Option<&'static str> = None;
        if !flags.omit_image {
            #[cfg(target_os = "linux")]
            for bin in ["sdl-freerdp3", "xfreerdp3", "xfreerdp"] {
                if std::process::Command::new(bin)
                    .arg(format!("/v:{addr}"))
                    .arg("/dynamic-resolution")
                    .arg("+clipboard")
                    .arg("/sound")
                    .arg("/gfx:AVC444")
                    .arg("+fonts")
                    .arg("/cert:ignore")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .is_ok()
                {
                    launched_with = Some(bin);
                    break;
                }
            }
            #[cfg(windows)]
            if std::process::Command::new("mstsc.exe")
                .arg(format!("/v:{addr}"))
                .spawn()
                .is_ok()
            {
                launched_with = Some("mstsc.exe");
            }
        }
        print_json(
            &json!({
                "ok": true,
                "device_id": device_id,
                "address": addr,
                "host": host,
                "port": port,
                "launched_client": launched_with,
            }),
            flags.pretty,
        );
        return Ok(());
    }

    let (rpc_action, params) = match sub {
        "status" => ("desktop.status", json!({})),
        "observe" => ("control.observe", build_observe_params(&flags, false)?),
        "act" => ("control.act", build_act_params(&flags, rest, false)?),
        "batch" => ("control.batch", build_batch_params(&flags, rest, false)?),
        "macro" => ("control.macro", build_macro_params(&flags, rest, false)?),
        "screen" => {
            let mut m = Map::new();
            if let Some(ref d) = flags.display {
                m.insert("display".into(), json!(d));
            }
            m.insert("max_long_edge".into(), json!(flags.max_edge.unwrap_or(1600)));
            m.insert("quality".into(), json!(flags.quality.unwrap_or(78)));
            ("screen.capture", Value::Object(m))
        }
        "ui" => {
            let op = rest.get(1).map(String::as_str).unwrap_or("snapshot");
            match op {
                "snapshot" | "tree" => {
                    let mut m = Map::new();
                    if let Some(ref d) = flags.display {
                        m.insert("display".into(), json!(d));
                    }
                    if let Some(lim) = flags.limit {
                        m.insert("max_nodes".into(), json!(lim));
                    }
                    ("desktop.ui", Value::Object(m))
                }
                "click" => {
                    let target = rest
                        .get(2)
                        .ok_or_else(|| "用法：astmora desktop [device] ui click <target>".to_owned())?;
                    ("desktop.ui_action", json!({ "operation": "click", "target": target }))
                }
                "action" => {
                    let raw = flags
                        .json_raw
                        .as_deref()
                        .ok_or_else(|| "用法：astmora desktop [device] ui action --json '{...}'".to_owned())?;
                    let val: Value =
                        serde_json::from_str(raw).map_err(|e| format!("解析 --json 失败：{e}"))?;
                    ("desktop.ui_action", val)
                }
                other => return Err(format!("未知 desktop ui 子命令 `{other}`（snapshot / click / action）")),
            }
        }
        "input" => {
            let op = rest
                .get(1)
                .map(String::as_str)
                .ok_or_else(|| "用法：astmora desktop [device] input <click|move|scroll|text|key|hotkey> ...".to_owned())?;
            let mut m = Map::new();
            if let Some(ref d) = flags.display {
                m.insert("display".into(), json!(d));
            }
            match op {
                "click" | "move" => {
                    let x: i64 = rest
                        .get(2)
                        .ok_or("缺少 x 坐标")?
                        .parse()
                        .map_err(|_| "x 坐标必须为整数")?;
                    let y: i64 = rest
                        .get(3)
                        .ok_or("缺少 y 坐标")?
                        .parse()
                        .map_err(|_| "y 坐标必须为整数")?;
                    m.insert("kind".into(), json!("mouse"));
                    m.insert(
                        "action".into(),
                        json!(if op == "move" {
                            "move"
                        } else if flags.double_click {
                            "double_click"
                        } else {
                            "click"
                        }),
                    );
                    m.insert("x".into(), json!(x));
                    m.insert("y".into(), json!(y));
                    if let Some(ref b) = flags.button {
                        m.insert("button".into(), json!(b));
                    }
                }
                "scroll" => {
                    let dy: i64 = rest
                        .get(2)
                        .ok_or("用法：astmora desktop [device] input scroll <dy> [--x X --y Y]")?
                        .parse()
                        .map_err(|_| "dy 必须为整数")?;
                    m.insert("kind".into(), json!("mouse"));
                    m.insert("action".into(), json!("scroll"));
                    m.insert("dy".into(), json!(dy));
                    if let Some(x) = flags.x {
                        m.insert("x".into(), json!(x));
                    }
                    if let Some(y) = flags.y {
                        m.insert("y".into(), json!(y));
                    }
                }
                "text" => {
                    let text = rest
                        .get(2)
                        .ok_or("用法：astmora desktop [device] input text \"文本\" [--submit]")?;
                    m.insert("kind".into(), json!("text"));
                    m.insert("text".into(), json!(text));
                    if flags.submit {
                        m.insert("submit".into(), json!(true));
                    }
                }
                "key" | "hotkey" => {
                    let key = rest
                        .get(2)
                        .ok_or("用法：astmora desktop [device] input hotkey \"ctrl+s\"")?;
                    m.insert("kind".into(), json!(op));
                    m.insert("key".into(), json!(key));
                }
                other => return Err(format!("未知 input 子命令 `{other}`（click / move / scroll / text / key / hotkey）")),
            }
            ("input.action", Value::Object(m))
        }
        "clipboard" => {
            let op = rest.get(1).map(String::as_str).unwrap_or("get");
            match op {
                "get" => ("clipboard.get", json!({})),
                "set" => {
                    let text = rest
                        .get(2)
                        .ok_or("用法：astmora desktop [device] clipboard set \"文本\"")?;
                    ("clipboard.set", json!({ "text": text }))
                }
                other => return Err(format!("未知 clipboard 子命令 `{other}`（get / set）")),
            }
        }
        "virtual" => {
            let op = rest.get(1).map(String::as_str).unwrap_or("status");
            match op {
                "status" => ("display.virtual.status", json!({})),
                "apply" => {
                    let mut m = Map::new();
                    m.insert(
                        "mode".into(),
                        json!(flags.mode.clone().unwrap_or_else(|| "extend".into())),
                    );
                    if let Some(c) = flags.count {
                        m.insert("count".into(), json!(c));
                    }
                    if let Some(w) = flags.width {
                        m.insert("width".into(), json!(w));
                    }
                    if let Some(h) = flags.height {
                        m.insert("height".into(), json!(h));
                    }
                    if let Some(s) = flags.scale_percent {
                        m.insert("scale_percent".into(), json!(s));
                    }
                    ("display.virtual.apply", Value::Object(m))
                }
                other => return Err(format!("未知 desktop virtual 子命令 `{other}`（status / apply）")),
            }
        }
        "takeover" => {
            let op = rest.get(1).map(String::as_str).unwrap_or("status");
            let mut m = Map::new();
            let mode = match op {
                "status" => "status",
                "human" | "human_takeover" | "pause" => "human_takeover",
                "resume" | "resume_agent" => "resume_agent",
                "release" | "release_inputs" => "release_inputs",
                "select-display" | "select_display" => {
                    let d = rest
                        .get(2)
                        .cloned()
                        .or(flags.display.clone())
                        .ok_or("select-display 需要显示器名称")?;
                    m.insert("display".into(), json!(d));
                    "select_display"
                }
                other => return Err(format!("未知 takeover 子命令 `{other}`")),
            };
            m.insert("mode".into(), json!(mode));
            if let Some(ref r) = flags.reason {
                m.insert("reason".into(), json!(r));
            }
            ("desktop.control", Value::Object(m))
        }
        other => return Err(format!("未知 desktop 子命令 `{other}`")),
    };

    let mut resp = invoke_control_api(
        base,
        token,
        &device_id,
        rpc_action,
        params,
        flags.ai,
        flags.timeout_ms,
    )
    .await?;
    postprocess_screenshot_payload(&mut resp, flags.save.as_deref(), flags.omit_image)?;
    print_json(&resp, flags.pretty);
    Ok(())
}

const PHONE_SUBCMDS: &[&str] = &[
    "devices",
    "status",
    "boost",
    "screen",
    "snapshot",
    "action",
    "steps",
    "virtual",
    "apps",
    "app",
    "url",
    "clipboard",
    "volume",
    "brightness",
    "torch",
    "alarm",
    "timer",
    "reminder",
    "notify",
    "takeover",
    "observe",
    "act",
    "batch",
    "macro",
];

async fn run_phone_subcommand(
    base: &str,
    token: Option<&str>,
    flags: CommonFlags,
) -> Result<(), String> {
    if flags.positionals.is_empty() {
        print_control_help(&ControlCliKind::Phone(Vec::new()));
        return Ok(());
    }
    let (dev_arg, rest): (Option<&str>, &[String]) = if flags.device.is_some() {
        (flags.device.as_deref(), &flags.positionals)
    } else if PHONE_SUBCMDS.contains(&flags.positionals[0].as_str()) {
        (None, &flags.positionals)
    } else {
        (Some(flags.positionals[0].as_str()), &flags.positionals[1..])
    };
    let sub = rest
        .first()
        .map(String::as_str)
        .ok_or_else(|| "缺少 phone 子命令（devices / status / boost / screen / snapshot / action / steps / virtual / apps / app / url / clipboard / ...）".to_owned())?;

    if sub == "devices" {
        let mut raw = fetch_devices_raw(base, token, flags.refresh).await?;
        if let Some(arr) = raw.get_mut("devices").and_then(Value::as_array_mut) {
            arr.retain(|d| d.get("kind").and_then(Value::as_str) == Some("phone"));
        }
        print_json(&raw, flags.pretty);
        return Ok(());
    }

    let mut raw_devs = fetch_devices_raw(base, token, false).await?;
    let mut dtos = parse_device_dtos(&raw_devs);
    let device_id = match resolve_device_id(&dtos, dev_arg, Some("phone")) {
        Ok(id) => id,
        Err(_) => {
            raw_devs = fetch_devices_raw(base, token, true).await?;
            dtos = parse_device_dtos(&raw_devs);
            resolve_device_id(&dtos, dev_arg, Some("phone"))?
        }
    };

    let mut params_map = Map::new();
    if let Some(did) = flags.display_id {
        params_map.insert("display_id".into(), json!(did));
        params_map.insert("displayId".into(), json!(did));
    }

    let (rpc_action, params) = match sub {
        "status" => ("device.status", json!({})),
        "observe" => ("control.observe", build_observe_params(&flags, true)?),
        "act" => ("control.act", build_act_params(&flags, rest, true)?),
        "batch" => ("control.batch", build_batch_params(&flags, rest, true)?),
        "macro" => ("control.macro", build_macro_params(&flags, rest, true)?),
        "boost" => ("shell.boost", json!({})),
        "screen" => {
            if let Some(me) = flags.max_edge {
                params_map.insert("max_long_edge".into(), json!(me));
                params_map.insert("maxLongEdge".into(), json!(me));
            }
            if let Some(q) = flags.quality {
                params_map.insert("quality".into(), json!(q));
            }
            if flags.omit_image && flags.save.is_none() {
                params_map.insert("omit_image".into(), json!(true));
                params_map.insert("omitImage".into(), json!(true));
            }
            let rpc = if flags.no_ocr {
                "screen.capture"
            } else {
                "ui.screen"
            };
            (rpc, Value::Object(params_map))
        }
        "snapshot" => {
            if let Some(lim) = flags.limit {
                params_map.insert("limit".into(), json!(lim));
            }
            ("ui.snapshot", Value::Object(params_map))
        }
        "action" => {
            let op = rest
                .get(1)
                .map(String::as_str)
                .ok_or("用法：astmora phone action <click|tap|swipe|scroll|type|key> ...")?;
            match op {
                "click" => {
                    let target = rest.get(2).ok_or("用法：astmora phone action click <shortId或文案>")?;
                    params_map.insert("operation".into(), json!("click"));
                    params_map.insert("target".into(), json!(target));
                }
                "tap" => {
                    let x: i64 = rest.get(2).ok_or("缺少 x")?.parse().map_err(|_| "x 须为整数")?;
                    let y: i64 = rest.get(3).ok_or("缺少 y")?.parse().map_err(|_| "y 须为整数")?;
                    params_map.insert(
                        "operation".into(),
                        json!(if flags.long_press { "long_press" } else { "tap" }),
                    );
                    params_map.insert("x".into(), json!(x));
                    params_map.insert("y".into(), json!(y));
                }
                "swipe" => {
                    let x1: i64 = rest.get(2).ok_or("缺少 x1")?.parse().map_err(|_| "x1 须为整数")?;
                    let y1: i64 = rest.get(3).ok_or("缺少 y1")?.parse().map_err(|_| "y1 须为整数")?;
                    let x2: i64 = rest.get(4).ok_or("缺少 x2")?.parse().map_err(|_| "x2 须为整数")?;
                    let y2: i64 = rest.get(5).ok_or("缺少 y2")?.parse().map_err(|_| "y2 须为整数")?;
                    params_map.insert("operation".into(), json!("swipe"));
                    params_map.insert("x1".into(), json!(x1));
                    params_map.insert("y1".into(), json!(y1));
                    params_map.insert("x2".into(), json!(x2));
                    params_map.insert("y2".into(), json!(y2));
                    if let Some(ms) = flags.duration_ms {
                        params_map.insert("duration_ms".into(), json!(ms));
                    }
                }
                "scroll" => {
                    let dir = rest
                        .get(2)
                        .ok_or("用法：astmora phone action scroll <up|down|left|right>")?;
                    params_map.insert("operation".into(), json!("scroll"));
                    params_map.insert("direction".into(), json!(dir));
                }
                "type" => {
                    let text = rest.get(2).ok_or("用法：astmora phone action type \"文本\"")?;
                    params_map.insert("operation".into(), json!("type"));
                    params_map.insert("text".into(), json!(text));
                    if let Some(ref t) = flags.target {
                        params_map.insert("target".into(), json!(t));
                    }
                    if flags.clear {
                        params_map.insert("clear".into(), json!(true));
                    }
                    if flags.submit {
                        params_map.insert("submit".into(), json!(true));
                    }
                }
                "key" => {
                    let key = rest
                        .get(2)
                        .ok_or("用法：astmora phone action key <back|home|enter|recents>")?;
                    params_map.insert("operation".into(), json!("key"));
                    params_map.insert("key".into(), json!(key));
                }
                other => return Err(format!("未知 phone action `{other}`（click / tap / swipe / scroll / type / key）")),
            }
            ("ui.action", Value::Object(params_map))
        }
        "steps" => {
            let raw = flags
                .json_raw
                .as_deref()
                .ok_or("用法：astmora phone steps --json '[{\"operation\":\"click\",\"text\":\"搜索\"}]'")?;
            let steps: Value =
                serde_json::from_str(raw).map_err(|e| format!("解析 --json 失败：{e}"))?;
            params_map.insert("steps".into(), steps);
            ("ui.steps", Value::Object(params_map))
        }
        "virtual" => {
            let op = rest.get(1).map(String::as_str).unwrap_or("list");
            match op {
                "list" => ("virtual.list", json!({})),
                "open" => {
                    let app = rest
                        .get(2)
                        .ok_or("用法：astmora phone virtual open <应用名或包名>")?;
                    params_map.insert("app".into(), json!(app));
                    if let Some(w) = flags.width {
                        params_map.insert("width".into(), json!(w));
                    }
                    if let Some(h) = flags.height {
                        params_map.insert("height".into(), json!(h));
                    }
                    ("virtual.open", Value::Object(params_map))
                }
                "show" => {
                    if let Some(arg) = rest.get(2) {
                        if let Ok(did) = arg.parse::<i64>() {
                            params_map.insert("display_id".into(), json!(did));
                            params_map.insert("displayId".into(), json!(did));
                        } else {
                            params_map.insert("app".into(), json!(arg));
                        }
                    }
                    ("virtual.show", Value::Object(params_map))
                }
                "close" => {
                    if let Some(arg) = rest.get(2) {
                        if let Ok(did) = arg.parse::<i64>() {
                            params_map.insert("display_id".into(), json!(did));
                            params_map.insert("displayId".into(), json!(did));
                        } else {
                            params_map.insert("app".into(), json!(arg));
                        }
                    }
                    ("virtual.close", Value::Object(params_map))
                }
                "resize" => {
                    let did = flags
                        .display_id
                        .or_else(|| rest.get(2).and_then(|s| s.parse::<i64>().ok()))
                        .ok_or("用法：astmora phone virtual resize --display <id> --width <w> --height <h>")?;
                    let w = flags
                        .width
                        .or_else(|| rest.get(3).and_then(|s| s.parse::<u32>().ok()))
                        .ok_or("缺少宽度 --width")?;
                    let h = flags
                        .height
                        .or_else(|| rest.get(4).and_then(|s| s.parse::<u32>().ok()))
                        .ok_or("缺少高度 --height")?;
                    params_map.insert("display_id".into(), json!(did));
                    params_map.insert("displayId".into(), json!(did));
                    params_map.insert("width".into(), json!(w));
                    params_map.insert("height".into(), json!(h));
                    ("virtual.resize", Value::Object(params_map))
                }
                "mute" => {
                    let val = rest.get(2).map(String::as_str).unwrap_or("on");
                    let muted = matches!(val.to_ascii_lowercase().as_str(), "on" | "true" | "1");
                    params_map.insert("muted".into(), json!(muted));
                    ("virtual.mute", Value::Object(params_map))
                }
                other => return Err(format!("未知 virtual 子命令 `{other}`（list / open / show / close / resize / mute）")),
            }
        }
        "apps" => ("android.apps", json!({})),
        "app" => {
            let op = rest.get(1).map(String::as_str).unwrap_or("");
            if op != "open" {
                return Err("用法：astmora phone app open <应用名或包名>".into());
            }
            let app = rest
                .get(2)
                .ok_or("用法：astmora phone app open <应用名或包名>")?;
            ("app.open", json!({ "app": app }))
        }
        "url" => {
            let url = rest.get(1).ok_or("用法：astmora phone url <https://...>")?;
            ("url.open", json!({ "url": url }))
        }
        "clipboard" => {
            let op = rest.get(1).map(String::as_str).unwrap_or("get");
            match op {
                "get" => ("clipboard.get", json!({})),
                "set" => {
                    let text = rest.get(2).ok_or("用法：astmora phone clipboard set \"文本\"")?;
                    ("clipboard.set", json!({ "text": text }))
                }
                other => return Err(format!("未知 clipboard 子命令 `{other}`（get / set）")),
            }
        }
        "volume" => {
            let level: i64 = rest
                .get(1)
                .ok_or("用法：astmora phone volume <0..100> [--stream music|ring|alarm]")?
                .parse()
                .map_err(|_| "音量须为整数")?;
            let mut m = json!({ "level": level });
            if let Some(ref s) = flags.stream {
                m["stream"] = json!(s);
            }
            ("volume.set", m)
        }
        "brightness" => {
            let level: i64 = rest
                .get(1)
                .ok_or("用法：astmora phone brightness <0..100>")?
                .parse()
                .map_err(|_| "亮度须为整数")?;
            ("brightness.set", json!({ "level": level }))
        }
        "torch" => {
            let val = rest.get(1).map(String::as_str).unwrap_or("on");
            let on = matches!(val.to_ascii_lowercase().as_str(), "on" | "true" | "1");
            ("torch.set", json!({ "enabled": on, "on": on }))
        }
        "alarm" => {
            let hour = flags.hour.ok_or("用法：astmora phone alarm --hour H --minute M [--message MSG]")?;
            let minute = flags.minute.unwrap_or(0);
            let mut m = json!({ "hour": hour, "minute": minute });
            if let Some(ref msg) = flags.message {
                m["message"] = json!(msg);
            }
            ("alarm.set", m)
        }
        "timer" => {
            let seconds = flags
                .seconds
                .ok_or("用法：astmora phone timer --seconds S [--message MSG]")?;
            let mut m = json!({ "seconds": seconds });
            if let Some(ref msg) = flags.message {
                m["message"] = json!(msg);
            }
            ("timer.set", m)
        }
        "reminder" => {
            let mut m = Map::new();
            if let Some(ref msg) = flags.message {
                m.insert("message".into(), json!(msg));
            }
            if let Some(ref t) = flags.title {
                m.insert("title".into(), json!(t));
            }
            if let Some(raw) = flags.json_raw.as_deref() {
                if let Ok(Value::Object(extra)) = serde_json::from_str::<Value>(raw) {
                    for (k, v) in extra {
                        m.insert(k, v);
                    }
                }
            }
            ("reminder.set", Value::Object(m))
        }
        "notify" => {
            let title = flags.title.unwrap_or_else(|| "Astmora".into());
            let body = flags
                .body
                .or(flags.message)
                .ok_or("用法：astmora phone notify --title T --body B")?;
            ("notification.post", json!({ "title": title, "body": body }))
        }
        "takeover" => {
            let op = rest.get(1).map(String::as_str).unwrap_or("status");
            let mode = match op {
                "status" => "status",
                "human" | "human_takeover" | "pause" => "human_takeover",
                "resume" | "resume_agent" => "resume_agent",
                other => return Err(format!("未知 phone takeover 子命令 `{other}`（status / human / resume）")),
            };
            let mut m = json!({ "mode": mode });
            if let Some(ref r) = flags.reason {
                m["reason"] = json!(r);
            }
            ("device.control", m)
        }
        other => return Err(format!("未知 phone 子命令 `{other}`")),
    };

    let mut resp = match invoke_control_api(
        base,
        token,
        &device_id,
        rpc_action,
        params.clone(),
        flags.ai,
        flags.timeout_ms,
    )
    .await
    {
        Ok(v) => v,
        Err(err) if err.contains("暂不支持") && rpc_action == "ui.screen" => {
            invoke_control_api(
                base,
                token,
                &device_id,
                "screen.capture",
                params,
                flags.ai,
                flags.timeout_ms,
            )
            .await?
        }
        Err(err) if err.contains("暂不支持") && rpc_action == "ui.action" => {
            invoke_control_api(
                base,
                token,
                &device_id,
                "input.action",
                params,
                flags.ai,
                flags.timeout_ms,
            )
            .await?
        }
        Err(err) => return Err(err),
    };
    postprocess_screenshot_payload(&mut resp, flags.save.as_deref(), flags.omit_image)?;
    print_json(&resp, flags.pretty);
    Ok(())
}

fn build_observe_params(flags: &CommonFlags, is_phone: bool) -> Result<Value, String> {
    let mut m = Map::new();
    if is_phone {
        if let Some(did) = flags.display_id {
            m.insert("display_id".into(), json!(did));
            m.insert("displayId".into(), json!(did));
        }
    } else if let Some(ref d) = flags.display {
        m.insert("display".into(), json!(d));
    }
    m.insert("som".into(), json!(!flags.no_som));
    if flags.grid {
        m.insert("grid".into(), json!(true));
    }
    if let Some(me) = flags.max_edge {
        m.insert("max_edge".into(), json!(me));
    }
    if let Some(q) = flags.quality {
        m.insert("quality".into(), json!(q));
    }
    if let Some(lim) = flags.limit {
        m.insert("max_marks".into(), json!(lim));
    }
    if flags.omit_image && flags.save.is_none() {
        m.insert("omit_image".into(), json!(true));
    }
    if let Some(ref raw_crop) = flags.crop {
        let parts: Vec<i64> = raw_crop
            .split(',')
            .map(|s| s.trim().parse::<i64>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| format!("--crop 格式须为 x,y,w,h（收到 `{raw_crop}`）"))?;
        if parts.len() != 4 {
            return Err(format!("--crop 格式须为 x,y,w,h（收到 `{raw_crop}`）"));
        }
        m.insert(
            "crop".into(),
            json!({ "x": parts[0], "y": parts[1], "w": parts[2], "h": parts[3] }),
        );
    }
    Ok(Value::Object(m))
}

fn build_act_params(
    flags: &CommonFlags,
    rest: &[String],
    is_phone: bool,
) -> Result<Value, String> {
    let mut m = match flags.json_raw.as_deref() {
        Some(raw) => serde_json::from_str::<Value>(raw)
            .map_err(|e| format!("解析 --json 失败：{e}"))?
            .as_object()
            .cloned()
            .ok_or_else(|| "act --json 须为 JSON 对象".to_owned())?,
        None => Map::new(),
    };
    if is_phone {
        if let Some(did) = flags.display_id {
            m.entry("display_id".to_owned()).or_insert(json!(did));
        }
    } else if let Some(ref d) = flags.display {
        m.entry("display".to_owned()).or_insert(json!(d));
    }
    if let Some(mark) = flags.mark {
        m.insert("mark".into(), json!(mark));
    }
    if let Some(op) = rest.get(1) {
        if let Ok(mark_num) = op.trim().trim_start_matches('#').parse::<u32>() {
            m.entry("mark".to_owned()).or_insert(json!(mark_num));
        } else {
            m.entry("op".to_owned()).or_insert(json!(op));
            if matches!(op.as_str(), "click" | "tap" | "move") {
                if let (Some(xs), Some(ys)) = (rest.get(2), rest.get(3)) {
                    if let (Ok(x), Ok(y)) = (xs.parse::<i64>(), ys.parse::<i64>()) {
                        m.entry("x".to_owned()).or_insert(json!(x));
                        m.entry("y".to_owned()).or_insert(json!(y));
                    }
                }
            } else if matches!(op.as_str(), "text" | "type") {
                if let Some(txt) = rest.get(2) {
                    m.entry("text".to_owned()).or_insert(json!(txt));
                }
            } else if matches!(op.as_str(), "key" | "hotkey") {
                if let Some(k) = rest.get(2) {
                    m.entry("key".to_owned()).or_insert(json!(k));
                }
            }
        }
    }
    if flags.submit {
        m.insert("submit".into(), json!(true));
    }
    if let Some(x) = flags.x {
        m.entry("x".to_owned()).or_insert(json!(x));
    }
    if let Some(y) = flags.y {
        m.entry("y".to_owned()).or_insert(json!(y));
    }
    if flags.no_verify {
        m.insert("verify".into(), json!(false));
    }
    if let Some(ms) = flags.settle_ms {
        m.insert("settle_ms".into(), json!(ms));
    }
    if flags.save.is_some() {
        m.entry("return_image".to_owned()).or_insert(json!("always"));
    } else if flags.omit_image {
        m.insert("return_image".into(), json!("never"));
    }
    Ok(Value::Object(m))
}

fn build_batch_params(
    flags: &CommonFlags,
    rest: &[String],
    is_phone: bool,
) -> Result<Value, String> {
    let raw = flags
        .json_raw
        .as_deref()
        .or_else(|| rest.get(1).map(String::as_str))
        .ok_or_else(|| "用法：batch --json '[{\"op\":\"click\",...}]' 或 --json '{\"steps\":[...]}'".to_owned())?;
    let parsed: Value =
        serde_json::from_str(raw).map_err(|e| format!("解析 batch JSON 失败：{e}"))?;
    let mut m = if let Some(arr) = parsed.as_array() {
        let mut map = Map::new();
        map.insert("steps".into(), Value::Array(arr.clone()));
        map
    } else if let Some(obj) = parsed.as_object() {
        obj.clone()
    } else {
        return Err("batch JSON 须为数组或包含 steps 的对象".to_owned());
    };
    if is_phone {
        if let Some(did) = flags.display_id {
            m.entry("display_id".to_owned()).or_insert(json!(did));
        }
    } else if let Some(ref d) = flags.display {
        m.entry("display".to_owned()).or_insert(json!(d));
    }
    if flags.som_after {
        m.insert("som_after".into(), json!(true));
    }
    if flags.omit_image && flags.save.is_none() {
        m.insert("omit_image".into(), json!(true));
    }
    Ok(Value::Object(m))
}

fn build_macro_params(
    flags: &CommonFlags,
    rest: &[String],
    is_phone: bool,
) -> Result<Value, String> {
    let mode = rest.get(1).map(String::as_str).unwrap_or("list");
    let mut m = match flags.json_raw.as_deref() {
        Some(raw) => {
            let v: Value =
                serde_json::from_str(raw).map_err(|e| format!("解析 macro JSON 失败：{e}"))?;
            if let Some(arr) = v.as_array() {
                let mut map = Map::new();
                map.insert("steps".into(), Value::Array(arr.clone()));
                map
            } else if let Some(obj) = v.as_object() {
                obj.clone()
            } else {
                Map::new()
            }
        }
        None => Map::new(),
    };
    m.insert("mode".into(), json!(mode));
    if let Some(name) = rest.get(2) {
        m.entry("name".to_owned()).or_insert(json!(name));
    }
    if is_phone {
        if let Some(did) = flags.display_id {
            m.entry("display_id".to_owned()).or_insert(json!(did));
        }
    } else if let Some(ref d) = flags.display {
        m.entry("display".to_owned()).or_insert(json!(d));
    }
    Ok(Value::Object(m))
}

fn print_control_help(kind: &ControlCliKind) {
    match kind {
        ControlCliKind::Control(_) => println!(
            "用法：astmora control <subcmd> [--base URL] [--token TOKEN]\n  \
             astmora control devices [--type desktop|phone] [--online] [--refresh] [--pretty]\n  \
             astmora control invoke <device> <action> [--json '{{...}}'] [--ai] [--save PATH] [--omit-image] [--pretty]\n\n\
             快捷入口：\n  \
             astmora desktop --help   电脑远程控制（截图/键鼠/Windows UIA/虚拟屏/剪贴板）\n  \
             astmora phone --help     Android 手机远程控制（OCR+UI树/点击/滑屏/独立虚拟屏/系统快捷）"
        ),
        ControlCliKind::Desktop(_) => println!(
            "用法：astmora desktop [device] <subcmd> [--ai] [--pretty] [--base URL]\n  \
             devices                                         列出桌面设备\n  \
             status                                          查显示器、虚拟屏与人类接管状态\n  \
             screen [--display NAME] [--save PATH]           截屏（--save 落盘并剥离 base64）\n  \
             ui snapshot | ui click <target> | ui action     Windows UI Automation 语义操控\n  \
             input click <x> <y> | move <x> <y> | scroll <dy> | text <str> [--submit] | key <k> | hotkey <k>\n  \
             clipboard get | set <text>                      读写剪贴板\n  \
             virtual status | apply --mode <off|extend|exclusive> [--count N] [--width W --height H]\n  \
             takeover status | human | resume | release | select-display <NAME>"
        ),
        ControlCliKind::Phone(_) => println!(
            "用法：astmora phone [-d <device> | device] <subcmd> [--ai] [--pretty] [--base URL]\n  \
             devices                                         列出在线 Android 手机\n  \
             status | boost                                  查电量/无障碍/特权引擎状态，或唤醒 Shizuku/Root 引擎\n  \
             screen [--display ID] [--save PATH] [--omit-image] [--no-ocr]\n  \
             snapshot [--display ID] [--limit 120]           零图像开销无障碍 UI 节点树\n  \
             action click <target> | tap <x> <y> [--long-press] | swipe <x1> <y1> <x2> <y2>\n  \
             action scroll <up|down|left|right> | type <text> [--target ID] [--clear] [--submit] | key <back|home|enter|recents>\n  \
             steps --json '[...]' [--display ID]             多步批量自动化\n  \
             virtual list | open <app> | show <app|id> | close <app|id> | resize | mute <on|off>\n  \
             apps | app open <app> | url <URL> | clipboard get|set <text>\n  \
             volume <0..100> | brightness <0..100> | torch <on|off> | alarm | timer | notify"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_devices_by_id_name_and_sole_phone_auto_pick() {
        let devices = vec![
            ControlDeviceDto {
                id: "node-local".into(),
                node_id: "node-local".into(),
                kind: "desktop".into(),
                name: "Workstation".into(),
                host_platform: "linux".into(),
                is_local: true,
                online: true,
            },
            ControlDeviceDto {
                id: "android-1".into(),
                node_id: "android-1".into(),
                kind: "phone".into(),
                name: "Xiaomi 12S Pro".into(),
                host_platform: "android".into(),
                is_local: false,
                online: true,
            },
        ];

        assert_eq!(resolve_device_id(&devices, None, Some("phone")).unwrap(), "android-1");
        assert_eq!(resolve_device_id(&devices, None, Some("desktop")).unwrap(), "node-local");
        assert_eq!(resolve_device_id(&devices, Some("local"), None).unwrap(), "node-local");
        assert_eq!(resolve_device_id(&devices, Some("xiaomi"), None).unwrap(), "android-1");
    }

    #[test]
    fn postprocess_saves_screenshot_and_strips_base64() {
        let dir = tempfile::tempdir().unwrap();
        let out_file = dir.path().join("shot.jpg");
        let raw_bytes = b"\xff\xd8\xff\xe0fake-jpeg-data";
        let mut payload = json!({
            "ok": true,
            "result": {
                "width": 1080,
                "height": 2400,
                "image_b64": B64.encode(raw_bytes),
                "imageBase64": B64.encode(raw_bytes),
            }
        });
        postprocess_screenshot_payload(&mut payload, Some(&out_file), false).unwrap();
        assert_eq!(fs::read(&out_file).unwrap(), raw_bytes);
        assert!(payload["result"].get("image_b64").is_none());
        assert!(payload["result"].get("imageBase64").is_none());
        assert_eq!(payload["result"]["image_bytes"], raw_bytes.len());
        assert_eq!(
            payload["result"]["saved_path"],
            out_file.to_string_lossy().to_string()
        );
    }
}
