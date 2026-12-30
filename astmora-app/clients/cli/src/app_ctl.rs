//! First-class `astmora app` CLI (`Skill + CLI` bridge for Astmora Workbench Apps).
//!
//! Operates installed Workbench Apps across BOTH local and Attach / Remote Host modes
//! (LAN/WAN paired hosts via `device_token` and Astmora Mesh P2P peers via local tunnel)
//! through the `/api/apps/workbench/*` gateway so every call retains Vault credential
//! isolation, on-demand runtime supervision, permission guards, and audit trails.

use std::{
    fs,
    io::{IsTerminal, Read, Write},
    path::Path,
};

use serde_json::{json, Map, Value};

use crate::{
    hosts,
    mesh_ctl::{ensure_local_mesh_daemon, http_client, open_mesh_tunnel, send_json},
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppTargetOpts {
    pub base: Option<String>,
    pub host: Option<String>,
    pub token: Option<String>,
    pub local: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppAction {
    List {
        json: bool,
    },
    Info {
        app_id: String,
        json: bool,
    },
    Skill {
        app_id: String,
    },
    Methods {
        app_id: String,
        json: bool,
    },
    Call {
        app_id: String,
        method: String,
        params_json: Option<String>,
        from_stdin: bool,
        kv_args: Vec<(String, String)>,
        pretty: bool,
    },
    Run {
        app_id: String,
        args: Vec<String>,
    },
    Restart {
        app_id: String,
        json: bool,
    },
}

const APP_HELP: &str = "\
用法：astmora app <子命令> [参数] [--host 主机 | --local | --base URL] [--token 凭证]

子命令：
  list | ls [--json]                         列出已安装的工作台应用及 Skill + CLI 状态
  info | show <app-id> [--json]              查看应用详情与运行时状态
  skill | guide <app-id>                     打印应用的 SKILL.md 智能体使用手册
  methods | schema <app-id> [--json]         查看应用暴露的 RPC 方法列表与参数说明
  call <app-id> <method> [参数]              通过安全 RPC 网关调用应用能力
      --json '<JSON对象>' | --params '<JSON>'   以 JSON 对象传参
      --stdin                                   从标准输入读取 JSON 参数
      --<key> <value>                           以扁平键值参数传递（自动合并到 JSON）
      --pretty                                  格式化输出 JSON
  run <app-id> [-- <args...>]                执行应用声明的独立 CLI 脚本（agent.cli.entry）
  restart <app-id> [--json]                  重启应用托管服务

主机路由选项（支持接入模式与 Mesh 跨机调用）：
  --host <主机名|ID|NodeID>   指定目标远端主机（自动复用 hosts.json 中的设备凭证或开启 Mesh 隧道）
  --local                     强制连接本机 Daemon（忽略已选中的远端默认主机）
  --base <URL>                直接指定目标服务地址（也支持环境变量 ASTMORA_BASE）
  --token <TOKEN>             指定配对设备凭证（也支持环境变量 ASTMORA_TOKEN）

示例：
  astmora app list
  astmora app --host studio-mac methods mijia-home
  astmora app call mijia-home devices.list --room_name 客厅
  astmora app call astmora-studio list_projects --pretty
  astmora app call ops-studio ops_list_assets --pretty";

fn validate_app_segment(id: &str) -> Result<&str, String> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        || trimmed.contains("..")
    {
        return Err(format!("无效的应用 ID `{id}`"));
    }
    Ok(trimmed)
}

fn is_string_preserved_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "id" | "did"
            | "uid"
            | "pid"
            | "name"
            | "title"
            | "query"
            | "keyword"
            | "sql"
            | "command"
            | "cmd"
            | "path"
            | "file"
            | "url"
            | "text"
            | "body"
            | "code"
            | "token"
            | "phone"
            | "pattern"
            | "index"
            | "database"
            | "room_name"
            | "prop_name"
            | "action_name"
    ) || lower.ends_with("_id")
        || lower.ends_with("id")
}

/// Convert a flat CLI `--key value` string into a typed JSON value while keeping IDs/strings safe.
pub(crate) fn coerce_cli_param(key: &str, raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed == "true" {
        return Value::Bool(true);
    }
    if trimmed == "false" {
        return Value::Bool(false);
    }
    if trimmed == "null" {
        return Value::Null;
    }
    if (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
    {
        if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
            return parsed;
        }
    }
    if !is_string_preserved_key(key) && !trimmed.is_empty() {
        let has_leading_zero = trimmed.len() > 1
            && trimmed.starts_with('0')
            && !trimmed.starts_with("0.");
        if !has_leading_zero {
            if let Ok(n) = trimmed.parse::<i64>() {
                return json!(n);
            }
            if trimmed.contains('.') {
                if let Ok(f) = trimmed.parse::<f64>() {
                    if f.is_finite() {
                        return json!(f);
                    }
                }
            }
        }
    }
    Value::String(raw.to_owned())
}

fn build_call_params(
    params_json: Option<&str>,
    from_stdin: bool,
    kv_args: &[(String, String)],
) -> Result<Value, String> {
    let mut map: Map<String, Value> = if from_stdin {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| format!("读取标准输入失败：{e}"))?;
        let trimmed = buf.trim();
        if trimmed.is_empty() {
            Map::new()
        } else {
            serde_json::from_str::<Value>(trimmed)
                .map_err(|e| format!("标准输入不是合法 JSON：{e}"))?
                .as_object()
                .cloned()
                .ok_or_else(|| "标准输入参数必须是 JSON 对象 `{...}`".to_owned())?
        }
    } else if let Some(raw) = params_json {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            Map::new()
        } else {
            serde_json::from_str::<Value>(trimmed)
                .map_err(|e| format!("--json 参数解析失败：{e}"))?
                .as_object()
                .cloned()
                .ok_or_else(|| "--json 参数必须是 JSON 对象 `{...}`".to_owned())?
        }
    } else {
        Map::new()
    };

    for (k, v) in kv_args {
        map.insert(k.clone(), coerce_cli_param(k, v));
    }
    Ok(Value::Object(map))
}

fn write_stdout_line(line: &str) {
    let mut out = std::io::stdout().lock();
    if let Err(err) = writeln!(out, "{line}") {
        if err.kind() == std::io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
    }
}

fn print_json(value: &Value, force_pretty: bool) {
    let pretty = force_pretty || std::io::stdout().is_terminal();
    let out = if pretty {
        serde_json::to_string_pretty(value)
    } else {
        serde_json::to_string(value)
    }
    .unwrap_or_else(|_| "{}".to_owned());
    write_stdout_line(&out);
}

fn local_daemon_base_for_home(home: &Path) -> String {
    let daemon_json = home.join("daemon.json");
    if let Ok(raw) = fs::read_to_string(&daemon_json) {
        if let Ok(val) = serde_json::from_str::<Value>(&raw) {
            if let Some(bind) = val.get("bind").and_then(Value::as_str) {
                let clean = bind.trim();
                if let Some(port) = clean.strip_prefix("0.0.0.0:") {
                    return format!("http://127.0.0.1:{port}");
                }
                if let Some(port) = clean.strip_prefix("[::]:") {
                    return format!("http://127.0.0.1:{port}");
                }
                if !clean.is_empty() {
                    return if clean.starts_with("http://") || clean.starts_with("https://") {
                        clean.trim_end_matches('/').to_owned()
                    } else {
                        format!("http://{clean}")
                    };
                }
            }
        }
    }
    crate::cli::default_local_base()
}

fn find_saved_token_for_url(store: &hosts::HostStore, target_url: &str) -> Option<String> {
    let norm = target_url.trim().trim_end_matches('/');
    for h in &store.hosts {
        let Some(tok) = h
            .device_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if h.last_working_url
            .as_deref()
            .is_some_and(|u| u.trim().trim_end_matches('/') == norm)
            || h.endpoints
                .iter()
                .any(|ep| ep.url.trim().trim_end_matches('/') == norm)
        {
            return Some(tok.to_owned());
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedAppTarget {
    Direct {
        base: String,
        token: Option<String>,
        ensure_local: bool,
    },
    MeshPeer {
        node_id: String,
        fallback_url: Option<String>,
        token: Option<String>,
    },
}

/// Pure resolution step (unit-testable without network) determining how `astmora app` connects.
pub(crate) fn resolve_app_target_plan(
    home: &Path,
    opts: &AppTargetOpts,
    env_base: Option<&str>,
    env_token: Option<&str>,
) -> Result<ResolvedAppTarget, String> {
    let explicit_token = opts
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            env_token
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });

    if opts.local {
        return Ok(ResolvedAppTarget::Direct {
            base: local_daemon_base_for_home(home),
            token: explicit_token,
            ensure_local: true,
        });
    }

    let store = hosts::load_host_store(home);

    if let Some(base) = opts
        .base
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| env_base.map(str::trim).filter(|s| !s.is_empty()))
    {
        let clean = base.trim_end_matches('/').to_owned();
        let tok = explicit_token.or_else(|| find_saved_token_for_url(&store, &clean));
        let is_local = crate::mesh_ctl::is_loopback_base(&clean);
        return Ok(ResolvedAppTarget::Direct {
            base: clean,
            token: tok,
            ensure_local: is_local,
        });
    }

    let selected_host = if let Some(needle) = opts
        .host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(
            hosts::find_host(&store, needle)
                .ok_or_else(|| {
                    format!(
                        "未在主机清单中找到 `{needle}`（请先运行 `astmora host ls` 或 `astmora host add`）"
                    )
                })?
                .clone(),
        )
    } else {
        store
            .active_host
            .as_deref()
            .and_then(|active| hosts::find_host(&store, active))
            .cloned()
    };

    if let Some(saved) = selected_host {
        let tok = explicit_token.clone().or_else(|| {
            saved
                .device_token
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
        let direct_url = saved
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
            })
            .map(|u| u.trim_end_matches('/').to_owned());

        if saved.is_mesh() {
            if let Some(node_id) = saved
                .node_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Ok(ResolvedAppTarget::MeshPeer {
                    node_id: node_id.to_owned(),
                    fallback_url: direct_url,
                    token: tok,
                });
            }
        }
        if let Some(url) = direct_url {
            return Ok(ResolvedAppTarget::Direct {
                ensure_local: crate::mesh_ctl::is_loopback_base(&url),
                base: url,
                token: tok,
            });
        }
    }

    Ok(ResolvedAppTarget::Direct {
        base: local_daemon_base_for_home(home),
        token: explicit_token,
        ensure_local: true,
    })
}

/// Saved host id that the pure plan would have used, or `None` when the caller pinned an
/// explicit address (`--base` / `ASTMORA_BASE` / `--local`) — those must never fail over.
fn saved_host_id_for_plan(
    home: &Path,
    opts: &AppTargetOpts,
    env_base: Option<&str>,
) -> Option<String> {
    if opts.local {
        return None;
    }
    if opts
        .base
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some()
        || env_base.map(str::trim).filter(|s| !s.is_empty()).is_some()
    {
        return None;
    }

    let store = hosts::load_host_store(home);
    let needle = opts
        .host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| store.active_host.clone())?;
    hosts::find_host(&store, &needle).map(|h| h.id.clone())
}

/// Actionable error naming the real address source (hosts.json / active_host) instead of
/// letting users chase `~/.config/astmora/base.txt`, which `astmora app` never reads.
fn host_unreachable_error(
    home: &Path,
    saved: &hosts::SavedHost,
    tried: &[hosts::SavedEndpoint],
) -> String {
    let path = hosts::hosts_file_path(home);
    let urls: Vec<&str> = tried.iter().map(|e| e.url.trim()).collect();
    let tried_line = if urls.is_empty() {
        "（该主机未记录任何候选地址）".to_owned()
    } else {
        urls.join(", ")
    };
    format!(
        "无法连接已保存主机 `{}`（id: {}）的任何候选地址：{}\n\
         地址来源：{} 中的 active_host / 主机清单；`astmora app` 不读 ~/.config/astmora/base.txt（改它对 app 无效）\n\
         排查建议：运行 `astmora host ls` 核对候选地址；用 `--host <主机名|ID|NodeID>` 指定其他主机，或用 `--base <URL>` 临时指定地址。",
        saved.name,
        saved.id,
        tried_line,
        path.display()
    )
}

/// Probe all candidate endpoints of a saved host, keep `last_working_url` when it is still
/// reachable, otherwise switch to the best reachable one and persist the new choice.
async fn failover_saved_host(
    home: &Path,
    host_id: &str,
    token: Option<String>,
) -> Result<ResolvedAppTarget, String> {
    let mut store = hosts::load_host_store(home);
    let Some(idx) = store.hosts.iter().position(|h| h.id == host_id) else {
        return Err(format!(
            "主机清单 {} 中已找不到 `{host_id}`，请运行 `astmora host ls` 核对",
            hosts::hosts_file_path(home).display()
        ));
    };
    let saved = store.hosts[idx].clone();
    let tok = token.or_else(|| {
        saved
            .device_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });

    if saved.endpoints.is_empty() {
        let direct = saved
            .last_working_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|u| u.trim_end_matches('/').to_owned());
        return match direct {
            Some(base) => Ok(ResolvedAppTarget::Direct {
                ensure_local: crate::mesh_ctl::is_loopback_base(&base),
                base,
                token: tok,
            }),
            None => Err(host_unreachable_error(home, &saved, &saved.endpoints)),
        };
    }

    let reachable = hosts::probe_endpoints(&saved.endpoints).await?;
    if reachable.is_empty() {
        return Err(host_unreachable_error(home, &saved, &saved.endpoints));
    }

    let last_working = saved
        .last_working_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|u| u.trim_end_matches('/').to_owned());

    let chosen = last_working
        .as_deref()
        .and_then(|lw| reachable.iter().find(|r| r.url == lw).cloned())
        .or_else(|| hosts::pick_best_endpoint(reachable.clone(), last_working.as_deref()))
        .ok_or_else(|| host_unreachable_error(home, &saved, &saved.endpoints))?;

    {
        let entry = &mut store.hosts[idx];
        entry.last_working_url = Some(chosen.url.clone());
        entry.last_rtt_ms = Some(chosen.latency_ms);
        entry.updated_at = chrono::Utc::now().to_rfc3339();
    }
    if let Err(err) = hosts::save_host_store(home, &store) {
        eprintln!(
            "提示：回写 {} 失败（{err}），本次仍继续使用 {}",
            hosts::hosts_file_path(home).display(),
            chosen.url
        );
    }

    Ok(ResolvedAppTarget::Direct {
        ensure_local: crate::mesh_ctl::is_loopback_base(&chosen.url),
        base: chosen.url,
        token: tok,
    })
}

/// Network-aware wrapper around [`resolve_app_target_plan`]: saved (non-mesh) hosts fail over
/// across their candidate endpoints instead of dying on a stale `last_working_url`.
pub(crate) async fn resolve_app_target_plan_with_failover(
    home: &Path,
    opts: &AppTargetOpts,
    env_base: Option<&str>,
    env_token: Option<&str>,
) -> Result<ResolvedAppTarget, String> {
    let plan = resolve_app_target_plan(home, opts, env_base, env_token)?;
    match plan {
        ResolvedAppTarget::Direct {
            base,
            token,
            ensure_local,
        } => match saved_host_id_for_plan(home, opts, env_base) {
            Some(host_id) => failover_saved_host(home, &host_id, token).await,
            None => Ok(ResolvedAppTarget::Direct {
                base,
                token,
                ensure_local,
            }),
        },
        other => Ok(other),
    }
}

fn with_auth(req: reqwest::RequestBuilder, token: Option<&str>) -> reqwest::RequestBuilder {
    if let Some(tok) = token.map(str::trim).filter(|s| !s.is_empty()) {
        req.header("authorization", format!("Bearer {tok}"))
            .header("x-astmora-device-token", tok)
    } else {
        req
    }
}

pub fn app_help_text() -> &'static str {
    APP_HELP
}

pub async fn run_app(home: &Path, target: AppTargetOpts, action: AppAction) -> Result<(), String> {
    let env_base = std::env::var("ASTMORA_BASE").ok();
    let env_token = std::env::var("ASTMORA_TOKEN").ok();
    let plan =
        resolve_app_target_plan_with_failover(home, &target, env_base.as_deref(), env_token.as_deref())
            .await?;

    let (clean, token) = match plan {
        ResolvedAppTarget::Direct {
            base,
            token,
            ensure_local,
        } => {
            if ensure_local {
                ensure_local_mesh_daemon(home, &base).await?;
            }
            (base, token)
        }
        ResolvedAppTarget::MeshPeer {
            node_id,
            fallback_url,
            token,
        } => {
            let local_base = local_daemon_base_for_home(home);
            ensure_local_mesh_daemon(home, &local_base).await?;
            match open_mesh_tunnel(&local_base, &node_id).await {
                Ok(tunnel) => (tunnel.local_url.trim_end_matches('/').to_owned(), None),
                Err(err) => {
                    if let Some(fb) = fallback_url {
                        (fb, token)
                    } else {
                        return Err(format!("无法通过 Mesh 隧道连接远端主机 `{node_id}`：{err}"));
                    }
                }
            }
        }
    };

    let client = http_client(120)?;
    let tok_ref = token.as_deref();

    match action {
        AppAction::List { json: as_json } => {
            let url = format!("{clean}/api/apps/workbench");
            let resp: Value =
                send_json(with_auth(client.get(&url), tok_ref), &clean, "列出工作台应用").await?;
            let apps = resp
                .get("apps")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if as_json {
                print_json(&Value::Array(apps), true);
                return Ok(());
            }
            if apps.is_empty() {
                write_stdout_line("当前未安装任何工作台应用。");
                return Ok(());
            }
            write_stdout_line(&format!("已安装的工作台应用 ({})：", apps.len()));
            for app in &apps {
                let m = app.get("manifest").unwrap_or(&Value::Null);
                let s = app.get("status").unwrap_or(&Value::Null);
                let id = m.get("id").and_then(Value::as_str).unwrap_or("-");
                let name = m.get("name").and_then(Value::as_str).unwrap_or(id);
                let ver = m.get("version").and_then(Value::as_str).unwrap_or("-");
                let enabled = s.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                let rt_state = s
                    .get("runtime")
                    .and_then(|r| r.get("state"))
                    .and_then(Value::as_str)
                    .unwrap_or("static");
                let has_cli = m.get("has_cli").and_then(Value::as_bool).unwrap_or(false)
                    || m.get("has_rpc").and_then(Value::as_bool).unwrap_or(false);
                let has_skill = m
                    .get("has_skill_doc")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mode = match (has_skill, has_cli) {
                    (true, true) => "Skill+CLI",
                    (false, true) => "CLI/RPC",
                    (true, false) => "Skill",
                    (false, false) => "UI",
                };
                let state_tag = if enabled { rt_state } else { "disabled" };
                write_stdout_line(&format!("  {id:<22} {name}  v{ver}  [{state_tag}]  [{mode}]"));
            }
            write_stdout_line(
                "\n提示：使用 `astmora app methods <app-id>` 查看方法，或 `astmora app skill <app-id>` 阅读手册。",
            );
            Ok(())
        }
        AppAction::Info {
            app_id,
            json: as_json,
        } => {
            let id = validate_app_segment(&app_id)?;
            let url = format!("{clean}/api/apps/workbench/{id}?include_body=false");
            let resp: Value =
                send_json(with_auth(client.get(&url), tok_ref), &clean, "查看应用详情").await?;
            let app = resp.get("app").cloned().unwrap_or(resp);
            if as_json {
                print_json(&app, true);
                return Ok(());
            }
            let m = app.get("manifest").unwrap_or(&Value::Null);
            let s = app.get("status").unwrap_or(&Value::Null);
            write_stdout_line(&format!(
                "{} ({}) v{}",
                m.get("name").and_then(Value::as_str).unwrap_or(id),
                id,
                m.get("version").and_then(Value::as_str).unwrap_or("-")
            ));
            if let Some(desc) = m.get("description").and_then(Value::as_str) {
                if !desc.trim().is_empty() {
                    write_stdout_line(&format!("说明：{desc}"));
                }
            }
            let enabled = s.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let rt_state = s
                .get("runtime")
                .and_then(|r| r.get("state"))
                .and_then(Value::as_str)
                .unwrap_or("none");
            let has_rpc = m.get("has_rpc").and_then(Value::as_bool).unwrap_or(false);
            let has_skill = m
                .get("has_skill_doc")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            write_stdout_line(&format!(
                "状态：{} | 运行时：{rt_state} | RPC：{} | SKILL.md：{}",
                if enabled { "已启用" } else { "已停用" },
                if has_rpc { "可用" } else { "无" },
                if has_skill { "有" } else { "无" }
            ));
            if has_rpc {
                write_stdout_line(&format!("调用示例：astmora app methods {id}"));
                write_stdout_line(&format!("          astmora app call {id} <method> --json '{{}}'"));
            }
            if let Some(entry) = m.get("cli_entry").and_then(Value::as_str) {
                write_stdout_line(&format!(
                    "独立 CLI：{entry}（调用：`astmora app run {id} -- --help`）"
                ));
            }
            Ok(())
        }
        AppAction::Skill { app_id } => {
            let id = validate_app_segment(&app_id)?;
            let url = format!("{clean}/api/apps/workbench/{id}?include_body=true");
            let resp: Value =
                send_json(with_auth(client.get(&url), tok_ref), &clean, "读取应用 SKILL.md").await?;
            let body = resp
                .get("app")
                .and_then(|a| a.get("skill_body"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if body.trim().is_empty() {
                return Err(format!("应用 `{id}` 未包含 SKILL.md 使用手册"));
            }
            write_stdout_line(body);
            Ok(())
        }
        AppAction::Methods {
            app_id,
            json: as_json,
        } => {
            let id = validate_app_segment(&app_id)?;
            let url = format!("{clean}/api/apps/workbench/{id}/methods");
            let resp: Value =
                send_json(with_auth(client.get(&url), tok_ref), &clean, "查询应用方法列表").await?;
            if as_json {
                print_json(&resp, true);
                return Ok(());
            }
            let name = resp.get("name").and_then(Value::as_str).unwrap_or(id);
            let methods = resp
                .get("methods")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            write_stdout_line(&format!(
                "{name} (`{id}`) · 可用 CLI/RPC 方法 ({})：",
                methods.len()
            ));
            if methods.is_empty() {
                if let Some(err) = resp.get("introspection_error").and_then(Value::as_str) {
                    write_stdout_line(&format!("  （未能自动列举方法：{err}）"));
                } else {
                    write_stdout_line(&format!("  （该应用未通过 rpc.methods 暴露自省列表，可运行 `astmora app skill {id}` 查看调用说明）"));
                }
            } else {
                for m in &methods {
                    let m_name = m
                        .get("name")
                        .or_else(|| m.get("method"))
                        .and_then(Value::as_str)
                        .unwrap_or("-");
                    let desc = m.get("description").and_then(Value::as_str).unwrap_or("");
                    let req_fields: Vec<&str> = m
                        .get("inputSchema")
                        .or_else(|| m.get("params_schema"))
                        .and_then(|s| s.get("required"))
                        .and_then(Value::as_array)
                        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    let req_hint = if req_fields.is_empty() {
                        String::new()
                    } else {
                        format!(" [必填: {}]", req_fields.join(", "))
                    };
                    if desc.is_empty() {
                        write_stdout_line(&format!("  - {m_name}{req_hint}"));
                    } else {
                        write_stdout_line(&format!("  - {m_name:<30}{req_hint}  {desc}"));
                    }
                }
            }
            write_stdout_line(&format!(
                "\n调用格式：astmora app call {id} <method> --json '{{...}}'"
            ));
            Ok(())
        }
        AppAction::Call {
            app_id,
            method,
            params_json,
            from_stdin,
            kv_args,
            pretty,
        } => {
            let id = validate_app_segment(&app_id)?;
            let method_clean = method.trim();
            if method_clean.is_empty() {
                return Err("缺少要调用的 RPC 方法名 <method>".to_owned());
            }
            let params = build_call_params(params_json.as_deref(), from_stdin, &kv_args)?;
            let url = format!("{clean}/api/apps/workbench/{id}/rpc");
            let resp: Value = send_json(
                with_auth(
                    client.post(&url).json(&json!({
                        "method": method_clean,
                        "params": params,
                    })),
                    tok_ref,
                ),
                &clean,
                &format!("调用应用 `{id}` 方法 `{method_clean}`"),
            )
            .await?;
            let result = resp.get("result").unwrap_or(&resp);
            print_json(result, pretty);
            Ok(())
        }
        AppAction::Run { app_id, args } => {
            let id = validate_app_segment(&app_id)?;
            let url = format!("{clean}/api/apps/workbench/{id}/cli");
            let resp: Value = send_json(
                with_auth(client.post(&url).json(&json!({ "args": args })), tok_ref),
                &clean,
                &format!("执行应用 `{id}` CLI"),
            )
            .await?;
            if let Some(out) = resp.get("stdout").and_then(Value::as_str) {
                if !out.is_empty() {
                    print!("{out}");
                }
            }
            if let Some(err) = resp.get("stderr").and_then(Value::as_str) {
                if !err.is_empty() {
                    eprint!("{err}");
                }
            }
            let exit_code = resp.get("exit_code").and_then(Value::as_i64).unwrap_or(0);
            if exit_code != 0 {
                return Err(format!("应用 `{id}` CLI 退出码 {exit_code}"));
            }
            Ok(())
        }
        AppAction::Restart {
            app_id,
            json: as_json,
        } => {
            let id = validate_app_segment(&app_id)?;
            let url = format!("{clean}/api/apps/workbench/{id}/runtime/restart");
            let resp: Value = send_json(
                with_auth(client.post(&url), tok_ref),
                &clean,
                &format!("重启应用 `{id}`"),
            )
            .await?;
            if as_json {
                print_json(&resp, true);
            } else {
                write_stdout_line(&format!("已重启工作台应用 `{id}`。"));
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosts::{HostStore, SavedEndpoint, SavedHost};
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_health_server() -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf).await;
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (port, task)
    }

    async fn dead_port() -> u16 {
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        port
    }

    fn endpoint(url: String, kind: &str) -> SavedEndpoint {
        SavedEndpoint {
            url,
            kind: kind.into(),
            label: kind.into(),
        }
    }

    fn saved_host(
        id: &str,
        endpoints: Vec<SavedEndpoint>,
        last_working_url: Option<String>,
    ) -> SavedHost {
        SavedHost {
            id: id.into(),
            daemon_id: format!("d-{id}"),
            name: format!("Host {id}"),
            endpoints,
            device_id: None,
            device_token: Some("tok-secret".into()),
            last_working_url,
            node_id: None,
            hub_url: None,
            transport: Some("direct_url".into()),
            last_path_kind: None,
            last_rtt_ms: None,
            updated_at: String::new(),
        }
    }

    #[test]
    fn coerce_preserves_ids_and_parses_typed_values() {
        assert_eq!(coerce_cli_param("did", "108475281"), json!("108475281"));
        assert_eq!(coerce_cli_param("project_id", "42"), json!("42"));
        assert_eq!(coerce_cli_param("limit", "20"), json!(20));
        assert_eq!(coerce_cli_param("online_only", "true"), json!(true));
        assert_eq!(coerce_cli_param("brightness", "60"), json!(60));
        assert_eq!(coerce_cli_param("room_name", "客厅"), json!("客厅"));
        assert_eq!(
            coerce_cli_param("items", r#"[{"prop_name":"on","value":true}]"#),
            json!([{"prop_name": "on", "value": true}])
        );
    }

    #[test]
    fn build_params_merges_json_and_kv_flags() {
        let params = build_call_params(
            Some(r#"{"room_name":"客厅","limit":5}"#),
            false,
            &[("online_only".into(), "true".into())],
        )
        .unwrap();
        assert_eq!(
            params,
            json!({"room_name": "客厅", "limit": 5, "online_only": true})
        );
    }

    #[test]
    fn resolve_target_supports_remote_active_host_mesh_and_local_override() {
        let dir = tempdir().unwrap();
        let store = HostStore {
            active_host: Some("office-lan".into()),
            hosts: vec![
                SavedHost {
                    id: "office-lan".into(),
                    daemon_id: "d-1".into(),
                    name: "Office Host".into(),
                    endpoints: vec![SavedEndpoint {
                        url: "http://192.168.1.10:8000".into(),
                        kind: "lan".into(),
                        label: "LAN".into(),
                    }],
                    device_id: Some("dev-1".into()),
                    device_token: Some("tok-lan-secret".into()),
                    last_working_url: Some("http://192.168.1.10:8000".into()),
                    node_id: None,
                    hub_url: None,
                    transport: Some("http".into()),
                    last_path_kind: None,
                    last_rtt_ms: None,
                    updated_at: String::new(),
                },
                SavedHost {
                    id: "home-mesh".into(),
                    daemon_id: "d-2".into(),
                    name: "Home Mesh".into(),
                    endpoints: vec![],
                    device_id: None,
                    device_token: None,
                    last_working_url: None,
                    node_id: Some("12D3KooWTestNode".into()),
                    hub_url: Some("https://mesh.example".into()),
                    transport: Some("mesh".into()),
                    last_path_kind: None,
                    last_rtt_ms: None,
                    updated_at: String::new(),
                },
            ],
        };
        hosts::save_host_store(dir.path(), &store).unwrap();

        // 1. Default uses active_host + paired device_token
        let plan = resolve_app_target_plan(dir.path(), &AppTargetOpts::default(), None, None).unwrap();
        assert_eq!(
            plan,
            ResolvedAppTarget::Direct {
                base: "http://192.168.1.10:8000".into(),
                token: Some("tok-lan-secret".into()),
                ensure_local: false,
            }
        );

        // 2. --host selects Mesh peer cleanly
        let mesh_plan = resolve_app_target_plan(
            dir.path(),
            &AppTargetOpts {
                host: Some("home-mesh".into()),
                ..Default::default()
            },
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            mesh_plan,
            ResolvedAppTarget::MeshPeer {
                node_id: "12D3KooWTestNode".into(),
                fallback_url: None,
                token: None,
            }
        );

        // 3. --local overrides active_host back to loopback
        let local_plan = resolve_app_target_plan(
            dir.path(),
            &AppTargetOpts {
                local: true,
                ..Default::default()
            },
            None,
            None,
        )
        .unwrap();
        assert!(matches!(
            local_plan,
            ResolvedAppTarget::Direct {
                ensure_local: true,
                ..
            }
        ));

        // 4. --base inherits saved device_token for that host when --token omitted
        let base_plan = resolve_app_target_plan(
            dir.path(),
            &AppTargetOpts {
                base: Some("http://192.168.1.10:8000/".into()),
                ..Default::default()
            },
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            base_plan,
            ResolvedAppTarget::Direct {
                base: "http://192.168.1.10:8000".into(),
                token: Some("tok-lan-secret".into()),
                ensure_local: false,
            }
        );
    }

    #[tokio::test]
    async fn saved_host_failover_switches_when_last_working_stale() {
        let (alive_port, task) = spawn_health_server().await;
        let dead = dead_port().await;
        let dead_url = format!("http://127.0.0.1:{dead}");
        let alive_url = format!("http://127.0.0.1:{alive_port}");

        let dir = tempdir().unwrap();
        let store = HostStore {
            active_host: Some("home-server".into()),
            hosts: vec![saved_host(
                "home-server",
                vec![
                    endpoint(dead_url.clone(), "lan"),
                    endpoint(alive_url.clone(), "lan"),
                ],
                Some(dead_url.clone()),
            )],
        };
        hosts::save_host_store(dir.path(), &store).unwrap();

        let plan =
            resolve_app_target_plan_with_failover(dir.path(), &AppTargetOpts::default(), None, None)
                .await
                .unwrap();
        match plan {
            ResolvedAppTarget::Direct { base, token, .. } => {
                assert_eq!(base, alive_url);
                assert_eq!(token.as_deref(), Some("tok-secret"));
            }
            other => panic!("unexpected plan: {other:?}"),
        }

        let reloaded = hosts::load_host_store(dir.path());
        assert_eq!(
            reloaded.hosts[0].last_working_url.as_deref(),
            Some(alive_url.as_str())
        );
        assert!(reloaded.hosts[0].last_rtt_ms.is_some());
        task.abort();
    }

    #[tokio::test]
    async fn saved_host_failover_error_names_active_host_and_hosts_json() {
        let dead_a = dead_port().await;
        let dead_b = dead_port().await;
        let dir = tempdir().unwrap();
        let store = HostStore {
            active_host: Some("home-server".into()),
            hosts: vec![saved_host(
                "home-server",
                vec![
                    endpoint(format!("http://127.0.0.1:{dead_a}"), "lan"),
                    endpoint(format!("http://127.0.0.1:{dead_b}"), "lan"),
                ],
                Some(format!("http://127.0.0.1:{dead_a}")),
            )],
        };
        hosts::save_host_store(dir.path(), &store).unwrap();

        let err =
            resolve_app_target_plan_with_failover(dir.path(), &AppTargetOpts::default(), None, None)
                .await
                .unwrap_err();
        for needle in [
            "home-server",
            "hosts.json",
            "astmora host ls",
            "--host",
            "--base",
            "base.txt",
        ] {
            assert!(err.contains(needle), "错误文案缺少 `{needle}`：{err}");
        }
    }

    #[tokio::test]
    async fn saved_host_failover_keeps_reachable_last_working() {
        let (port_a, task_a) = spawn_health_server().await;
        let (port_b, task_b) = spawn_health_server().await;
        let url_a = format!("http://127.0.0.1:{port_a}");
        let url_b = format!("http://127.0.0.1:{port_b}");

        let dir = tempdir().unwrap();
        let store = HostStore {
            active_host: Some("home-server".into()),
            hosts: vec![saved_host(
                "home-server",
                vec![
                    endpoint(url_a.clone(), "lan"),
                    endpoint(url_b.clone(), "loopback"),
                ],
                Some(url_a.clone()),
            )],
        };
        hosts::save_host_store(dir.path(), &store).unwrap();

        let plan =
            resolve_app_target_plan_with_failover(dir.path(), &AppTargetOpts::default(), None, None)
                .await
                .unwrap();
        match plan {
            ResolvedAppTarget::Direct { base, .. } => assert_eq!(base, url_a),
            other => panic!("unexpected plan: {other:?}"),
        }
        assert_eq!(
            hosts::load_host_store(dir.path()).hosts[0]
                .last_working_url
                .as_deref(),
            Some(url_a.as_str())
        );
        task_a.abort();
        task_b.abort();
    }
}
