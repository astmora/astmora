use std::collections::VecDeque;
use std::fs;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

pub(crate) type Socket = WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionMode {
    Local,
    Server,
}

impl ConnectionMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "本地模式",
            Self::Server => "服务模式",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Server => "server",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebAction {
    Status,
    Toggle,
    On {
        port: Option<u16>,
        allow_lan: Option<bool>,
        require_token: Option<bool>,
        access_token: Option<String>,
    },
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DaemonAction {
    Start {
        bind: Option<String>,
        workspace: Option<PathBuf>,
        data_dir: Option<PathBuf>,
        web_override: Option<astmora_server::web_access::ServerWebAccessConfig>,
    },
    Run {
        bind: Option<String>,
        workspace: Option<PathBuf>,
        data_dir: Option<PathBuf>,
        web_override: Option<astmora_server::web_access::ServerWebAccessConfig>,
        quiet: bool,
    },
    Stop,
    Restart,
    Status {
        json: bool,
    },
    Logs {
        lines: usize,
    },
    Install {
        bind: Option<String>,
        workspace: Option<PathBuf>,
    },
    Uninstall,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairAction {
    Create { json: bool },
    List,
    Revoke(String),
    Auth(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostAction {
    List,
    Add { target: String, name: Option<String> },
    Use(String),
    Probe(Option<String>),
    Discover,
    Remove(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MeshPairAction {
    Create {
        scopes: Vec<String>,
        ttl_secs: Option<u64>,
        same_owner: bool,
        json: bool,
    },
    Redeem {
        code_or_uri: String,
        json: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MeshGrantsAction {
    List { json: bool },
    Revoke(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MeshTunnelAction {
    Open { target: String, json: bool },
    Close { target: String, json: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MeshAction {
    Status {
        json: bool,
    },
    Connect {
        hub_url: Option<String>,
        device_name: Option<String>,
        access_key: Option<String>,
        json: bool,
    },
    Register {
        hub_url: Option<String>,
        handle: String,
        password: Option<String>,
        device_name: Option<String>,
        json: bool,
    },
    Login {
        hub_url: Option<String>,
        handle: String,
        password: Option<String>,
        device_name: Option<String>,
        json: bool,
    },
    Logout,
    Nodes {
        json: bool,
    },
    Ping {
        target: String,
        json: bool,
    },
    Pair(MeshPairAction),
    Grants(MeshGrantsAction),
    Tunnel(MeshTunnelAction),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupAction {
    List {
        public: bool,
        json: bool,
    },
    Create {
        name: String,
        topic: Option<String>,
        public: bool,
        json: bool,
    },
    Join {
        group_id: String,
        message: String,
        json: bool,
    },
    Requests {
        group_id: String,
        json: bool,
    },
    Approve {
        group_id: String,
        request_id: String,
        role: Option<String>,
        json: bool,
    },
    Reject {
        group_id: String,
        request_id: String,
        json: bool,
    },
    Members {
        group_id: String,
        json: bool,
    },
    Sync {
        group_id: String,
        json: bool,
    },
    Post {
        group_id: String,
        body: String,
        mentions: Vec<String>,
        json: bool,
    },
    Tasks {
        group_id: String,
        json: bool,
    },
    TaskCreate {
        group_id: String,
        title: String,
        description: Option<String>,
        capability: Option<String>,
        target_node_id: Option<String>,
        json: bool,
    },
    TaskClaim {
        group_id: String,
        task_id: String,
        lease_secs: Option<i64>,
        json: bool,
    },
    TaskSubmit {
        group_id: String,
        task_id: String,
        summary: String,
        artifact_path: Option<PathBuf>,
        json: bool,
    },
    TaskReview {
        group_id: String,
        task_id: String,
        accept: bool,
        note: Option<String>,
        json: bool,
    },
}

/// What the `astmora` unified single binary should do. No arguments opens the TUI chat
/// (auto-starting the embedded local daemon when needed).
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Serve {
        home: Option<PathBuf>,
        bind: Option<String>,
        workspace: Option<PathBuf>,
        data_dir: Option<PathBuf>,
        web_override: Option<astmora_server::web_access::ServerWebAccessConfig>,
        quiet: bool,
    },
    Daemon {
        home: Option<PathBuf>,
        base: String,
        action: DaemonAction,
    },
    Onboard {
        home: Option<PathBuf>,
        base: String,
        bind: Option<String>,
        workspace: Option<PathBuf>,
        no_pair: bool,
    },
    Doctor {
        deep_llm: bool,
    },
    Pair {
        base: String,
        action: PairAction,
    },
    Host {
        home: Option<PathBuf>,
        base: String,
        action: HostAction,
    },
    Mesh {
        home: Option<PathBuf>,
        base: String,
        action: MeshAction,
    },
    Group {
        home: Option<PathBuf>,
        base: String,
        action: GroupAction,
    },
    App {
        home: Option<PathBuf>,
        target: crate::app_ctl::AppTargetOpts,
        action: crate::app_ctl::AppAction,
    },
    Control(crate::control_ctl::ControlCliInvocation),
    Skill {
        action: crate::skill_ctl::SkillAction,
    },
    Join {
        home: Option<PathBuf>,
        target: Option<String>,
        name: Option<String>,
        cwd: Option<PathBuf>,
        read_only: bool,
        sandbox: bool,
    },
    Mode {
        home: Option<PathBuf>,
        mode: Option<ConnectionMode>,
    },
    Web {
        base: String,
        action: WebAction,
    },
    Send {
        base: String,
        agent: String,
        message: String,
        session: Option<String>,
    },
    Chat {
        base: String,
        mode: ConnectionMode,
        host: Option<String>,
        home: Option<PathBuf>,
        agent: Option<String>,
        session: Option<String>,
        cwd: Option<PathBuf>,
        read_only: bool,
    },
    Node {
        home: Option<PathBuf>,
        base: String,
        cwd: Option<PathBuf>,
        read_only: bool,
        sandbox: bool,
    },
    McpStdioBridge {
        url: String,
    },
    Shell {
        cwd: Option<PathBuf>,
    },
}

const DEFAULT_LOCAL_BASE: &str = "http://127.0.0.1:8000";

pub(crate) const HELP: &str = "\
用法（单文件 Daemon + CLI + TUI + 可控 Web，Linux / Windows 通用）
  astmora [--local|--server] [--host 主机] [--base URL] [--home 目录] [--cwd 目录] [--read-only]
                          打开交互式 TUI（默认本地模式；若本机 Daemon 未启动则自动拉起）
  astmora tui|chat|attach [--agent ID] [--session ID] [--host 节点|主机] [--base URL] [--local|--server] [--cwd 目录] [--read-only]
  astmora daemon <start|run|stop|restart|status|logs|install|uninstall> [--home 目录] [--bind ADDR] [--web] [--json]
                          管理本地 Daemon 守护进程、开机自启与日志
  astmora onboard [--home 目录] [--bind ADDR] [--workspace 目录] [--no-pair]
                          一键初始化检测环境、启动本地 Daemon 并生成多端配对二维码
  astmora doctor [--llm]
                          环境自检：Rust/Node 版本、server.env 关键项（不打印密钥）、端口占用、服务健康与 LLM 连通性
  astmora pair [list | revoke <设备ID> | auth <on|off>] [--json] [--base URL]
                          生成跨端扫码/粘贴配对二维码，管理已配对设备与跨网 Token 鉴权
  astmora host <ls | add <pair_uri|URL> [--name 别名] | use <主机> | probe [主机] | discover | rm <主机>>
                          管理多台 Daemon 主机、Astmora Mesh 自动发现与多路径测速选路
  astmora mesh <status | register/login <账号> | logout | pair [--owner] [redeem <串|码>] | nodes | ping <节点> | grants [revoke ID] | tunnel <open|close> <节点>>
                          多设备 P2P 组网：单机自用无需登录，登录账号后自动开启专属账号分组与多端互联
  astmora group <ls|create|join|requests|approve|reject|members|sync|post|tasks|task-create|task-claim|task-submit|task-review>
                          跨端 Agent 协作群：建群/审批、事件同步与 @ 唤醒、跨端任务认领/产物传输与验收
  astmora app <list|info|skill|methods|call|run|restart> [参数] [--base URL]
                          工作台应用 Skill + CLI 统一入口：查看应用、自省 RPC 方法与直接调用应用能力
  astmora control <devices|invoke> [--base URL] [--ai] [--save PATH] [--pretty]
  astmora desktop [设备] <status|screen|ui|input|clipboard|virtual|takeover> [--ai] [--save PATH]
  astmora phone [-d 设备] <devices|status|boost|screen|snapshot|action|steps|virtual|apps|app|url|clipboard|...> [--ai]
                          原生跨端控制电脑与 Android 手机（零外部依赖，可直接被外部 Agent 调用）
  astmora skill <install|uninstall|list|print> [--target all|agents|claude|codex|grok|agy|gemini|cursor|opencode|pi] [--dir 目录]
                          将内置 `astmora-device` Skill 安装到 Claude Code / Codex / Grok / AGY / Cursor / OpenCode / Pi 等外部 Agent
  astmora join [pair_uri|主机名|URL] [--name 别名] [--cwd 目录] [--read-only] [--sandbox]
                          接入模式：将本机全盘与本地 ACP (Claude/Codex) 接入中心主机
  astmora mode [host|join]
                          查看或切换主机模式（本机中枢）与接入模式
  astmora serve [--home 目录] [--bind 0.0.0.0:8000] [--workspace 目录] [--data-dir 目录] [--web] [--web-port 3000] [--web-local|--web-lan] [--web-token 口令]
                          前台运行 Daemon 服务端（默认关闭 Web 访问；开启后直接托管内置前端）
  astmora web [status | on [--port 3000] [--local|--lan] [--token 口令|--no-token] | off] [--base URL]
                          查看或动态开关本机 Daemon 的 Web 访问
  astmora node [--home 目录] [--base URL] [--cwd 目录] [--read-only] [--sandbox]
                          无界面后台节点：将本机全盘 Hands（默认全盘，--sandbox 限制单目录）与本地 ACP 注册到中心服务
  astmora send --agent ID --message 文本 [--session ID] [--base URL]
  astmora sh [--cwd 目录]
  astmora --version

对话内命令：/agent 换人，/session 切会话，/host 切主机，/pair 生成配对码，/device 切执行机器，/acp 切引擎，/mode 切模式，/web 开关 Web 访问，/stop 停下，/quit 离开。";

pub fn parse<I, S>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut raw: Vec<String> = args.into_iter().map(|arg| arg.as_ref().to_owned()).collect();
    if raw.is_empty() {
        return Ok(default_chat());
    }
    raw.remove(0);

    let mut leading_home: Option<PathBuf> = None;
    if raw.first().map(String::as_str) == Some("--home") {
        if raw.len() < 2 {
            return Err(format!("--home 缺少目录\n{HELP}"));
        }
        leading_home = Some(PathBuf::from(raw[1].trim()));
        raw.drain(0..2);
    }

    let mut args = raw.into_iter().peekable();
    match args.peek().map(String::as_str) {
        None => {
            let mut cmd = default_chat();
            if let Command::Chat { ref mut home, .. } = cmd {
                *home = leading_home;
            }
            Ok(cmd)
        }
        Some("-V" | "--version" | "version") => Ok(Command::Version),
        Some("serve" | "server") => {
            args.next();
            parse_serve(&mut args, leading_home)
        }
        Some("daemon") => {
            args.next();
            parse_daemon(&mut args, leading_home)
        }
        Some("onboard") => {
            args.next();
            parse_onboard(&mut args, leading_home)
        }
        Some("doctor") => {
            args.next();
            let mut deep_llm = false;
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--llm" => deep_llm = true,
                    other => return Err(format!("未知参数 {other}（astmora doctor [--llm]）")),
                }
            }
            Ok(Command::Doctor { deep_llm })
        }
        Some("pair") => {
            args.next();
            parse_pair(&mut args)
        }
        Some("host" | "hosts") => {
            args.next();
            parse_host(&mut args, leading_home)
        }
        Some("mesh") => {
            args.next();
            parse_mesh(&mut args, leading_home)
        }
        Some("group" | "groups") => {
            args.next();
            parse_group(&mut args, leading_home)
        }
        Some("app" | "apps") => {
            args.next();
            parse_app(&mut args, leading_home)
        }
        Some("control") => {
            args.next();
            Ok(Command::Control(crate::control_ctl::ControlCliInvocation {
                home: leading_home,
                base: None,
                token: None,
                kind: crate::control_ctl::ControlCliKind::Control(args.collect()),
            }))
        }
        Some("desktop") => {
            args.next();
            Ok(Command::Control(crate::control_ctl::ControlCliInvocation {
                home: leading_home,
                base: None,
                token: None,
                kind: crate::control_ctl::ControlCliKind::Desktop(args.collect()),
            }))
        }
        Some("phone") => {
            args.next();
            Ok(Command::Control(crate::control_ctl::ControlCliInvocation {
                home: leading_home,
                base: None,
                token: None,
                kind: crate::control_ctl::ControlCliKind::Phone(args.collect()),
            }))
        }
        Some("skill" | "skills") => {
            args.next();
            parse_skill(&mut args)
        }
        Some("join") => {
            args.next();
            parse_join(&mut args, leading_home)
        }
        Some("mode") => {
            args.next();
            parse_mode(&mut args, leading_home)
        }
        Some("web") => {
            args.next();
            parse_web(&mut args)
        }
        Some("send") => {
            args.next();
            parse_send(&mut args)
        }
        Some("chat" | "tui") => {
            args.next();
            parse_chat(&mut args, leading_home, false)
        }
        Some("attach") => {
            args.next();
            parse_chat(&mut args, leading_home, true)
        }
        Some("node" | "acp-serve") => {
            args.next();
            parse_node(&mut args, leading_home)
        }
        Some("mcp-stdio-bridge") => {
            args.next();
            let url = args
                .next()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "mcp-stdio-bridge requires <url>".to_owned())?;
            Ok(Command::McpStdioBridge { url })
        }
        Some("sh" | "shell") => {
            args.next();
            parse_shell(&mut args)
        }
        Some("-h" | "--help" | "help") => Ok(Command::Help),
        Some(flag) if flag.starts_with('-') => parse_chat(&mut args, leading_home, false),
        Some(other) => Err(format!("未知命令 {other}\n{HELP}")),
    }
}

fn parse_app(
    args: &mut impl Iterator<Item = String>,
    leading_home: Option<PathBuf>,
) -> Result<Command, String> {
    let mut home = leading_home;
    let mut target = crate::app_ctl::AppTargetOpts::default();
    let mut raw: Vec<String> = Vec::new();
    let mut passthrough_after_dash = false;
    let mut run_passthrough: Vec<String> = Vec::new();

    while let Some(arg) = args.next() {
        if passthrough_after_dash {
            run_passthrough.push(arg);
            continue;
        }
        if arg == "--" {
            passthrough_after_dash = true;
            continue;
        }
        match arg.as_str() {
            "--home" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("--home 缺少目录\n{}", crate::app_ctl::app_help_text()))?;
                if !value.trim().is_empty() {
                    home = Some(PathBuf::from(value.trim()));
                }
            }
            "--base" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("--base 缺少 URL\n{}", crate::app_ctl::app_help_text()))?;
                if !value.trim().is_empty() {
                    target.base = Some(value.trim().to_owned());
                }
            }
            "--host" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("--host 缺少主机名\n{}", crate::app_ctl::app_help_text()))?;
                if !value.trim().is_empty() {
                    target.host = Some(value.trim().to_owned());
                }
            }
            "--token" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("--token 缺少凭证\n{}", crate::app_ctl::app_help_text()))?;
                if !value.trim().is_empty() {
                    target.token = Some(value.trim().to_owned());
                }
            }
            "--local" => {
                target.local = true;
            }
            _ => raw.push(arg),
        }
    }

    let sub = raw.first().map(String::as_str).unwrap_or("list");
    let rest = if raw.is_empty() { &[][..] } else { &raw[1..] };

    match sub {
        "-h" | "--help" | "help" => {
            println!("{}", crate::app_ctl::app_help_text());
            std::process::exit(0);
        }
        "list" | "ls" => {
            let mut json = false;
            for tok in rest {
                match tok.as_str() {
                    "--json" => json = true,
                    "-h" | "--help" => {
                        println!("{}", crate::app_ctl::app_help_text());
                        std::process::exit(0);
                    }
                    other => {
                        return Err(format!(
                            "未知参数 `{other}`（用法：astmora app list [--json]）"
                        ));
                    }
                }
            }
            Ok(Command::App {
                home,
                target,
                action: crate::app_ctl::AppAction::List { json },
            })
        }
        "info" | "show" => {
            let mut app_id: Option<String> = None;
            let mut json = false;
            for tok in rest {
                match tok.as_str() {
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!(
                            "未知参数 `{other}`（用法：astmora app info <app-id> [--json]）"
                        ));
                    }
                    pos => {
                        if app_id.is_none() {
                            app_id = Some(pos.to_owned());
                        }
                    }
                }
            }
            let app_id = app_id.ok_or_else(|| "用法：astmora app info <app-id> [--json]".to_owned())?;
            Ok(Command::App {
                home,
                target,
                action: crate::app_ctl::AppAction::Info { app_id, json },
            })
        }
        "skill" | "guide" | "doc" => {
            let app_id = rest
                .first()
                .cloned()
                .ok_or_else(|| "用法：astmora app skill <app-id>".to_owned())?;
            Ok(Command::App {
                home,
                target,
                action: crate::app_ctl::AppAction::Skill { app_id },
            })
        }
        "methods" | "schema" => {
            let mut app_id: Option<String> = None;
            let mut json = false;
            for tok in rest {
                match tok.as_str() {
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!(
                            "未知参数 `{other}`（用法：astmora app methods <app-id> [--json]）"
                        ));
                    }
                    pos => {
                        if app_id.is_none() {
                            app_id = Some(pos.to_owned());
                        }
                    }
                }
            }
            let app_id = app_id.ok_or_else(|| "用法：astmora app methods <app-id> [--json]".to_owned())?;
            Ok(Command::App {
                home,
                target,
                action: crate::app_ctl::AppAction::Methods { app_id, json },
            })
        }
        "call" | "rpc" => {
            if rest.len() < 2 {
                return Err(format!(
                    "用法：astmora app call <app-id> <method> [--json '{{...}}' | --key val ...]\n\n{}",
                    crate::app_ctl::app_help_text()
                ));
            }
            let app_id = rest[0].clone();
            let method = rest[1].clone();
            let mut params_json: Option<String> = None;
            let mut from_stdin = false;
            let mut pretty = false;
            let mut kv_args: Vec<(String, String)> = Vec::new();
            let mut idx = 2usize;
            while idx < rest.len() {
                let tok = &rest[idx];
                match tok.as_str() {
                    "--json" | "--params" | "-p" => {
                        let val = rest
                            .get(idx + 1)
                            .ok_or_else(|| format!("{tok} 缺少 JSON 对象参数"))?;
                        params_json = Some(val.clone());
                        idx += 2;
                    }
                    "--stdin" => {
                        from_stdin = true;
                        idx += 1;
                    }
                    "--pretty" => {
                        pretty = true;
                        idx += 1;
                    }
                    other if other.starts_with("--") && other.len() > 2 => {
                        let stripped = &other[2..];
                        if let Some((k, v)) = stripped.split_once('=') {
                            kv_args.push((k.to_owned(), v.to_owned()));
                            idx += 1;
                        } else if let Some(next_val) = rest.get(idx + 1) {
                            if next_val.starts_with("--") {
                                kv_args.push((stripped.to_owned(), "true".to_owned()));
                                idx += 1;
                            } else {
                                kv_args.push((stripped.to_owned(), next_val.clone()));
                                idx += 2;
                            }
                        } else {
                            kv_args.push((stripped.to_owned(), "true".to_owned()));
                            idx += 1;
                        }
                    }
                    other => {
                        return Err(format!(
                            "无法识别的参数 `{other}`（请使用 --json '{{...}}' 或 --key value 传参）"
                        ));
                    }
                }
            }
            Ok(Command::App {
                home,
                target,
                action: crate::app_ctl::AppAction::Call {
                    app_id,
                    method,
                    params_json,
                    from_stdin,
                    kv_args,
                    pretty,
                },
            })
        }
        "run" => {
            let app_id = rest
                .first()
                .cloned()
                .ok_or_else(|| "用法：astmora app run <app-id> [-- <args...>]".to_owned())?;
            let mut cli_args: Vec<String> = rest.iter().skip(1).cloned().collect();
            cli_args.extend(run_passthrough);
            Ok(Command::App {
                home,
                target,
                action: crate::app_ctl::AppAction::Run {
                    app_id,
                    args: cli_args,
                },
            })
        }
        "restart" => {
            let mut app_id: Option<String> = None;
            let mut json = false;
            for tok in rest {
                match tok.as_str() {
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!(
                            "未知参数 `{other}`（用法：astmora app restart <app-id> [--json]）"
                        ));
                    }
                    pos => {
                        if app_id.is_none() {
                            app_id = Some(pos.to_owned());
                        }
                    }
                }
            }
            let app_id = app_id.ok_or_else(|| "用法：astmora app restart <app-id>".to_owned())?;
            Ok(Command::App {
                home,
                target,
                action: crate::app_ctl::AppAction::Restart { app_id, json },
            })
        }
        other => Err(format!(
            "未知 app 子命令 `{other}`\n\n{}",
            crate::app_ctl::app_help_text()
        )),
    }
}

fn parse_skill(args: &mut impl Iterator<Item = String>) -> Result<Command, String> {
    let sub = args.next().unwrap_or_else(|| "list".to_owned());
    match sub.as_str() {
        "install" | "uninstall" | "remove" | "rm" => {
            let is_install = sub == "install";
            let mut targets = Vec::new();
            let mut custom_dir = None;
            let mut skill = None;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--target" | "-t" => {
                        let v = args
                            .next()
                            .ok_or_else(|| format!("{arg} 缺少目标名称（all/agents/claude/codex/grok/agy/gemini/cursor/opencode/pi）"))?;
                        targets.push(v);
                    }
                    "--dir" => {
                        let v = args.next().ok_or("--dir 缺少目标目录路径")?;
                        if !v.trim().is_empty() {
                            custom_dir = Some(PathBuf::from(v.trim()));
                        }
                    }
                    "--skill" | "-s" => {
                        let v = args.next().ok_or("--skill 缺少 Skill 名称")?;
                        skill = Some(v);
                    }
                    "-h" | "--help" => return Ok(Command::Help),
                    other if other.starts_with('-') => {
                        return Err(format!(
                            "未知参数 {other}（用法：astmora skill {sub} [--target all|agents|claude/codex/grok/agy/gemini/cursor/opencode/pi] [--dir 路径]）"
                        ));
                    }
                    pos => {
                        if skill.is_none() {
                            skill = Some(pos.to_owned());
                        } else {
                            targets.push(pos.to_owned());
                        }
                    }
                }
            }
            let action = if is_install {
                crate::skill_ctl::SkillAction::Install {
                    targets,
                    custom_dir,
                    skill,
                }
            } else {
                crate::skill_ctl::SkillAction::Uninstall {
                    targets,
                    custom_dir,
                    skill,
                }
            };
            Ok(Command::Skill { action })
        }
        "list" | "ls" | "status" => {
            let mut json = false;
            for arg in args {
                match arg.as_str() {
                    "--json" => json = true,
                    "-h" | "--help" => return Ok(Command::Help),
                    other => return Err(format!("未知参数 {other}（用法：astmora skill list [--json]）")),
                }
            }
            Ok(Command::Skill {
                action: crate::skill_ctl::SkillAction::List { json },
            })
        }
        "print" | "show" | "cat" => {
            let skill = args.next();
            Ok(Command::Skill {
                action: crate::skill_ctl::SkillAction::Print { skill },
            })
        }
        "-h" | "--help" | "help" => Ok(Command::Help),
        other => Err(format!(
            "未知 skill 子命令 `{other}`（用法：astmora skill <install|uninstall|list|print>）"
        )),
    }
}

fn parse_serve(
    args: &mut impl Iterator<Item = String>,
    leading_home: Option<PathBuf>,
) -> Result<Command, String> {
    let mut home = leading_home;
    let mut bind = None;
    let mut workspace = None;
    let mut data_dir = None;
    let mut quiet = false;
    let mut web_flag: Option<bool> = None;
    let mut web_port: Option<u16> = None;
    let mut web_lan: Option<bool> = None;
    let mut web_token: Option<String> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--quiet" | "-q" => quiet = true,
            "--web" => web_flag = Some(true),
            "--no-web" => web_flag = Some(false),
            "--web-lan" => web_lan = Some(true),
            "--web-local" => web_lan = Some(false),
            "--home" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    home = Some(PathBuf::from(value.trim()));
                }
            }
            "--bind" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                bind = Some(value.trim().to_owned());
            }
            "--workspace" | "--cwd" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    workspace = Some(PathBuf::from(value));
                }
            }
            "--data-dir" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    data_dir = Some(PathBuf::from(value));
                }
            }
            "--web-port" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少端口\n{HELP}"))?;
                let port = value
                    .trim()
                    .parse::<u16>()
                    .map_err(|_| format!("--web-port 端口无效：{value}"))?;
                if port == 0 {
                    return Err("--web-port 必须为 1–65535".into());
                }
                web_port = Some(port);
            }
            "--web-token" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少口令\n{HELP}"))?;
                web_token = Some(value.trim().to_owned());
            }
            other => return Err(format!("serve 不认识 {other}\n{HELP}")),
        }
    }

    let web_override = if web_flag.is_some()
        || web_port.is_some()
        || web_lan.is_some()
        || web_token.is_some()
    {
        let token = web_token.unwrap_or_default();
        Some(astmora_server::web_access::ServerWebAccessConfig {
            enabled: web_flag.unwrap_or(true),
            port: web_port.unwrap_or(astmora_server::web_access::DEFAULT_WEB_ACCESS_PORT),
            allow_lan: web_lan.unwrap_or(true),
            require_token: !token.is_empty(),
            access_token: token,
            session_ttl_secs: 0,
        })
    } else {
        None
    };

    Ok(Command::Serve {
        home,
        bind,
        workspace,
        data_dir,
        web_override,
        quiet,
    })
}

fn parse_daemon(
    args: &mut impl Iterator<Item = String>,
    leading_home: Option<PathBuf>,
) -> Result<Command, String> {
    let mut home = leading_home;
    let mut base = default_local_base();
    let mut subcmd: Option<String> = None;
    let mut bind = None;
    let mut workspace = None;
    let mut data_dir = None;
    let mut quiet = false;
    let mut json = false;
    let mut lines = 80usize;
    let mut web_flag: Option<bool> = None;
    let mut web_port: Option<u16> = None;
    let mut web_lan: Option<bool> = None;
    let mut web_token: Option<String> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "start" | "run" | "stop" | "restart" | "status" | "logs" | "install" | "uninstall"
                if subcmd.is_none() =>
            {
                subcmd = Some(arg);
            }
            "--home" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    home = Some(PathBuf::from(value.trim()));
                }
            }
            "--base" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                base = value.trim_end_matches('/').to_owned();
            }
            "--bind" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                bind = Some(value.trim().to_owned());
            }
            "--workspace" | "--cwd" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    workspace = Some(PathBuf::from(value));
                }
            }
            "--data-dir" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    data_dir = Some(PathBuf::from(value));
                }
            }
            "--lines" | "-n" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少行数\n{HELP}"))?;
                lines = value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| format!("--lines 无效：{value}"))?;
            }
            "--quiet" | "-q" => quiet = true,
            "--json" => json = true,
            "--web" => web_flag = Some(true),
            "--no-web" => web_flag = Some(false),
            "--web-lan" => web_lan = Some(true),
            "--web-local" => web_lan = Some(false),
            "--web-port" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少端口\n{HELP}"))?;
                let port = value
                    .trim()
                    .parse::<u16>()
                    .map_err(|_| format!("--web-port 端口无效：{value}"))?;
                if port == 0 {
                    return Err("--web-port 必须为 1–65535".into());
                }
                web_port = Some(port);
            }
            "--web-token" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少口令\n{HELP}"))?;
                web_token = Some(value.trim().to_owned());
            }
            other => return Err(format!("daemon 不认识 {other}\n{HELP}")),
        }
    }

    let web_override = if web_flag.is_some()
        || web_port.is_some()
        || web_lan.is_some()
        || web_token.is_some()
    {
        let token = web_token.unwrap_or_default();
        Some(astmora_server::web_access::ServerWebAccessConfig {
            enabled: web_flag.unwrap_or(true),
            port: web_port.unwrap_or(astmora_server::web_access::DEFAULT_WEB_ACCESS_PORT),
            allow_lan: web_lan.unwrap_or(true),
            require_token: !token.is_empty(),
            access_token: token,
            session_ttl_secs: 0,
        })
    } else {
        None
    };

    let action = match subcmd.as_deref().unwrap_or("status") {
        "start" => DaemonAction::Start {
            bind,
            workspace,
            data_dir,
            web_override,
        },
        "run" => DaemonAction::Run {
            bind,
            workspace,
            data_dir,
            web_override,
            quiet,
        },
        "stop" => DaemonAction::Stop,
        "restart" => DaemonAction::Restart,
        "logs" => DaemonAction::Logs { lines },
        "install" => DaemonAction::Install { bind, workspace },
        "uninstall" => DaemonAction::Uninstall,
        _ => DaemonAction::Status { json },
    };

    Ok(Command::Daemon { home, base, action })
}

fn parse_onboard(
    args: &mut impl Iterator<Item = String>,
    leading_home: Option<PathBuf>,
) -> Result<Command, String> {
    let mut home = leading_home;
    let mut base = default_local_base();
    let mut bind = None;
    let mut workspace = None;
    let mut no_pair = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--no-pair" => no_pair = true,
            "--home" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    home = Some(PathBuf::from(value.trim()));
                }
            }
            "--base" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                base = value.trim_end_matches('/').to_owned();
            }
            "--bind" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                bind = Some(value.trim().to_owned());
            }
            "--workspace" | "--cwd" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    workspace = Some(PathBuf::from(value));
                }
            }
            other => return Err(format!("onboard 不认识 {other}\n{HELP}")),
        }
    }

    Ok(Command::Onboard {
        home,
        base,
        bind,
        workspace,
        no_pair,
    })
}

fn parse_pair(args: &mut impl Iterator<Item = String>) -> Result<Command, String> {
    let mut base = default_local_base();
    let mut subcmd: Option<String> = None;
    let mut arg_val: Option<String> = None;
    let mut json = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--base" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                base = value.trim_end_matches('/').to_owned();
            }
            "create" | "list" | "ls" | "revoke" | "auth" if subcmd.is_none() => {
                subcmd = Some(arg);
            }
            other if !other.starts_with('-') && arg_val.is_none() => {
                arg_val = Some(other.to_owned());
            }
            other => return Err(format!("pair 不认识 {other}\n{HELP}")),
        }
    }

    let action = match subcmd.as_deref().unwrap_or("create") {
        "list" | "ls" => PairAction::List,
        "revoke" => {
            let id = arg_val.ok_or_else(|| format!("pair revoke 需要设备 ID\n{HELP}"))?;
            PairAction::Revoke(id)
        }
        "auth" => match arg_val.as_deref() {
            Some("on" | "true" | "1") => PairAction::Auth(true),
            Some("off" | "false" | "0") => PairAction::Auth(false),
            _ => return Err(format!("pair auth 需要 on 或 off\n{HELP}")),
        },
        _ => PairAction::Create { json },
    };

    Ok(Command::Pair { base, action })
}

fn parse_host(
    args: &mut impl Iterator<Item = String>,
    leading_home: Option<PathBuf>,
) -> Result<Command, String> {
    let mut home = leading_home;
    let mut base = default_local_base();
    let mut subcmd: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut alias_name: Option<String> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--home" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    home = Some(PathBuf::from(value.trim()));
                }
            }
            "--base" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                base = value.trim_end_matches('/').to_owned();
            }
            "--name" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少名称\n{HELP}"))?;
                alias_name = Some(value.trim().to_owned());
            }
            "ls" | "list" | "add" | "use" | "probe" | "discover" | "rm" | "remove"
                if subcmd.is_none() =>
            {
                subcmd = Some(arg);
            }
            other if !other.starts_with('-') => positional.push(other.to_owned()),
            other => return Err(format!("host 不认识 {other}\n{HELP}")),
        }
    }

    let action = match subcmd.as_deref().unwrap_or("ls") {
        "ls" | "list" => HostAction::List,
        "discover" => HostAction::Discover,
        "add" => {
            let target = positional
                .into_iter()
                .next()
                .ok_or_else(|| format!("host add 需要配对串或服务 URL\n{HELP}"))?;
            HostAction::Add {
                target,
                name: alias_name,
            }
        }
        "use" => {
            let target = positional
                .into_iter()
                .next()
                .ok_or_else(|| format!("host use 需要主机名或 ID\n{HELP}"))?;
            HostAction::Use(target)
        }
        "probe" => HostAction::Probe(positional.into_iter().next()),
        "rm" | "remove" => {
            let target = positional
                .into_iter()
                .next()
                .ok_or_else(|| format!("host rm 需要主机名或 ID\n{HELP}"))?;
            HostAction::Remove(target)
        }
        _ => HostAction::List,
    };

    Ok(Command::Host { home, base, action })
}

fn next_group_arg(
    args: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<String, String> {
    args.next()
        .ok_or_else(|| format!("{flag} 缺少参数值\n{HELP}"))
}

fn require_group_pos(positional: &[String], idx: usize, name: &str) -> Result<String, String> {
    positional
        .get(idx)
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .ok_or_else(|| format!("group 子命令缺少参数 <{name}>\n{HELP}"))
}

fn parse_group(
    args: &mut impl Iterator<Item = String>,
    leading_home: Option<PathBuf>,
) -> Result<Command, String> {
    let mut home = leading_home;
    let mut base = default_local_base();
    let mut subcmd: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut public = false;
    let mut json = false;
    let mut topic: Option<String> = None;
    let mut message = String::new();
    let mut role: Option<String> = None;
    let mut mentions: Vec<String> = Vec::new();
    let mut description: Option<String> = None;
    let mut capability: Option<String> = None;
    let mut target_node_id: Option<String> = None;
    let mut lease_secs: Option<i64> = None;
    let mut artifact_path: Option<PathBuf> = None;
    let mut note: Option<String> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--home" => {
                let value = next_group_arg(args, &arg)?;
                if !value.trim().is_empty() {
                    home = Some(PathBuf::from(value.trim()));
                }
            }
            "--base" => {
                base = next_group_arg(args, &arg)?.trim_end_matches('/').to_owned();
            }
            "--public" => public = true,
            "--json" => json = true,
            "--topic" => topic = Some(next_group_arg(args, &arg)?),
            "--message" | "-m" => message = next_group_arg(args, &arg)?,
            "--role" => role = Some(next_group_arg(args, &arg)?),
            "--mention" => {
                let value = next_group_arg(args, &arg)?;
                for item in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    mentions.push(item.to_owned());
                }
            }
            "--desc" | "--description" => description = Some(next_group_arg(args, &arg)?),
            "--cap" | "--capability" => capability = Some(next_group_arg(args, &arg)?),
            "--target" => target_node_id = Some(next_group_arg(args, &arg)?),
            "--lease" => {
                let raw = next_group_arg(args, &arg)?;
                let parsed = raw
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| format!("--lease 必须是整数秒：{raw}"))?;
                lease_secs = Some(parsed);
            }
            "--artifact" => {
                let value = next_group_arg(args, &arg)?;
                artifact_path = Some(PathBuf::from(value.trim()));
            }
            "--note" => note = Some(next_group_arg(args, &arg)?),
            value if subcmd.is_none() && !value.starts_with('-') => {
                subcmd = Some(value.to_owned());
            }
            value if !value.starts_with('-') => {
                positional.push(value.to_owned());
            }
            other => return Err(format!("未知参数：{other}\n{HELP}")),
        }
    }

    let action = match subcmd.as_deref() {
        None | Some("ls" | "list") => GroupAction::List { public, json },
        Some("create") => GroupAction::Create {
            name: require_group_pos(&positional, 0, "name")?,
            topic,
            public,
            json,
        },
        Some("join") => GroupAction::Join {
            group_id: require_group_pos(&positional, 0, "group_id")?,
            message,
            json,
        },
        Some("requests") => GroupAction::Requests {
            group_id: require_group_pos(&positional, 0, "group_id")?,
            json,
        },
        Some("approve") => GroupAction::Approve {
            group_id: require_group_pos(&positional, 0, "group_id")?,
            request_id: require_group_pos(&positional, 1, "request_id")?,
            role,
            json,
        },
        Some("reject") => GroupAction::Reject {
            group_id: require_group_pos(&positional, 0, "group_id")?,
            request_id: require_group_pos(&positional, 1, "request_id")?,
            json,
        },
        Some("members") => GroupAction::Members {
            group_id: require_group_pos(&positional, 0, "group_id")?,
            json,
        },
        Some("sync") => GroupAction::Sync {
            group_id: require_group_pos(&positional, 0, "group_id")?,
            json,
        },
        Some("post") => {
            let group_id = require_group_pos(&positional, 0, "group_id")?;
            let body = positional[1..].join(" ").trim().to_owned();
            if body.is_empty() {
                return Err(format!("group post 需要消息正文 <body>\n{HELP}"));
            }
            GroupAction::Post {
                group_id,
                body,
                mentions,
                json,
            }
        }
        Some("tasks") => GroupAction::Tasks {
            group_id: require_group_pos(&positional, 0, "group_id")?,
            json,
        },
        Some("task-create") => GroupAction::TaskCreate {
            group_id: require_group_pos(&positional, 0, "group_id")?,
            title: require_group_pos(&positional, 1, "title")?,
            description,
            capability,
            target_node_id,
            json,
        },
        Some("task-claim") => GroupAction::TaskClaim {
            group_id: require_group_pos(&positional, 0, "group_id")?,
            task_id: require_group_pos(&positional, 1, "task_id")?,
            lease_secs,
            json,
        },
        Some("task-submit") => {
            let group_id = require_group_pos(&positional, 0, "group_id")?;
            let task_id = require_group_pos(&positional, 1, "task_id")?;
            let summary = positional[2..].join(" ").trim().to_owned();
            if summary.is_empty() {
                return Err(format!("group task-submit 需要 <summary>\n{HELP}"));
            }
            GroupAction::TaskSubmit {
                group_id,
                task_id,
                summary,
                artifact_path,
                json,
            }
        }
        Some("task-review") => {
            let group_id = require_group_pos(&positional, 0, "group_id")?;
            let task_id = require_group_pos(&positional, 1, "task_id")?;
            let verdict = require_group_pos(&positional, 2, "accept|reject")?;
            let accept = match verdict.trim().to_ascii_lowercase().as_str() {
                "accept" | "approve" | "yes" => true,
                "reject" | "deny" | "no" => false,
                other => {
                    return Err(format!(
                        "group task-review 判决必须是 accept 或 reject（收到 `{other}`）"
                    ));
                }
            };
            GroupAction::TaskReview {
                group_id,
                task_id,
                accept,
                note,
                json,
            }
        }
        Some(other) => return Err(format!("未知 group 子命令 `{other}`\n{HELP}")),
    };

    Ok(Command::Group { home, base, action })
}

fn parse_mesh(
    args: &mut impl Iterator<Item = String>,
    leading_home: Option<PathBuf>,
) -> Result<Command, String> {
    let mut home = leading_home;
    let mut base = default_local_base();
    let mut subcmd: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut json = false;
    let mut hub_url: Option<String> = None;
    let mut password: Option<String> = None;
    let mut device_name: Option<String> = None;
    let mut access_key: Option<String> = None;
    let mut scopes: Vec<String> = Vec::new();
    let mut ttl_secs: Option<u64> = None;
    let mut same_owner = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--home" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    home = Some(PathBuf::from(value.trim()));
                }
            }
            "--base" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                base = value.trim_end_matches('/').to_owned();
            }
            "--json" => json = true,
            "--hub" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少 Hub URL\n{HELP}"))?;
                if !value.trim().is_empty() {
                    hub_url = Some(value.trim().to_owned());
                }
            }
            "--password" | "-p" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少密码\n{HELP}"))?;
                password = Some(value);
            }
            "--device-name" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少设备名\n{HELP}"))?;
                if !value.trim().is_empty() {
                    device_name = Some(value.trim().to_owned());
                }
            }
            "--access-key" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少接入密钥\n{HELP}"))?;
                if !value.trim().is_empty() {
                    access_key = Some(value.trim().to_owned());
                }
            }
            "--owner" | "--same-owner" => same_owner = true,
            "--scope" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少授权范围\n{HELP}"))?;
                for part in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    scopes.push(part.to_owned());
                }
            }
            "--ttl" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少秒数\n{HELP}"))?;
                let parsed = value
                    .trim()
                    .parse::<u64>()
                    .map_err(|_| format!("--ttl 秒数无效：{value}"))?;
                ttl_secs = Some(parsed);
            }
            "status" | "up" | "connect" | "register" | "login" | "logout" | "nodes" | "ls"
            | "ping" | "pair" | "grants" | "tunnel"
                if subcmd.is_none() =>
            {
                subcmd = Some(arg);
            }
            other if !other.starts_with('-') => positional.push(other.to_owned()),
            other => return Err(format!("mesh 不认识 {other}\n{HELP}")),
        }
    }

    let action = match subcmd.as_deref().unwrap_or("status") {
        "status" => MeshAction::Status { json },
        "up" | "connect" => MeshAction::Connect {
            hub_url,
            device_name,
            access_key,
            json,
        },
        "register" => {
            let handle = positional
                .into_iter()
                .next()
                .ok_or_else(|| format!("mesh register 需要账号名：astmora mesh register <账号> [--password <密码>]\n{HELP}"))?;
            MeshAction::Register {
                hub_url,
                handle,
                password,
                device_name,
                json,
            }
        }
        "login" => {
            let handle = positional
                .into_iter()
                .next()
                .ok_or_else(|| format!("mesh login 需要账号名：astmora mesh login <账号> [--password <密码>]\n{HELP}"))?;
            MeshAction::Login {
                hub_url,
                handle,
                password,
                device_name,
                json,
            }
        }
        "logout" => MeshAction::Logout,
        "nodes" | "ls" => MeshAction::Nodes { json },
        "ping" => {
            let target = positional
                .into_iter()
                .next()
                .ok_or_else(|| format!("mesh ping 需要节点名或 Node ID\n{HELP}"))?;
            MeshAction::Ping { target, json }
        }
        "pair" => {
            let mut it = positional.into_iter();
            match it.next().as_deref() {
                None | Some("create") => MeshAction::Pair(MeshPairAction::Create {
                    scopes,
                    ttl_secs,
                    same_owner,
                    json,
                }),
                Some("redeem") => {
                    let code_or_uri = it.next().ok_or_else(|| {
                        format!("mesh pair redeem 需要配对码或 astmora://mesh-pair?... 链接\n{HELP}")
                    })?;
                    MeshAction::Pair(MeshPairAction::Redeem { code_or_uri, json })
                }
                Some(raw) if raw.starts_with(astmora_mesh::proto::MESH_PAIR_SCHEME) => {
                    MeshAction::Pair(MeshPairAction::Redeem {
                        code_or_uri: raw.to_owned(),
                        json,
                    })
                }
                Some(other) => {
                    return Err(format!("mesh pair 不认识 {other}（可用 create / redeem）\n{HELP}"));
                }
            }
        }
        "grants" => {
            let mut it = positional.into_iter();
            match it.next().as_deref() {
                None | Some("ls" | "list") => MeshAction::Grants(MeshGrantsAction::List { json }),
                Some("revoke") => {
                    let grant_id = it
                        .next()
                        .ok_or_else(|| format!("mesh grants revoke 需要授权 ID\n{HELP}"))?;
                    MeshAction::Grants(MeshGrantsAction::Revoke(grant_id))
                }
                Some(other) => {
                    return Err(format!("mesh grants 不认识 {other}（可用 list / revoke）\n{HELP}"));
                }
            }
        }
        "tunnel" => {
            let mut it = positional.into_iter();
            match it.next().as_deref() {
                Some("open") => {
                    let target = it
                        .next()
                        .ok_or_else(|| format!("mesh tunnel open 需要节点名或 Node ID\n{HELP}"))?;
                    MeshAction::Tunnel(MeshTunnelAction::Open { target, json })
                }
                Some("close") => {
                    let target = it
                        .next()
                        .ok_or_else(|| format!("mesh tunnel close 需要节点名或 Node ID\n{HELP}"))?;
                    MeshAction::Tunnel(MeshTunnelAction::Close { target, json })
                }
                Some(target) => MeshAction::Tunnel(MeshTunnelAction::Open {
                    target: target.to_owned(),
                    json,
                }),
                None => {
                    return Err(format!("mesh tunnel 需要 open/close 和节点名\n{HELP}"));
                }
            }
        }
        _ => MeshAction::Status { json },
    };

    Ok(Command::Mesh { home, base, action })
}

fn parse_web(args: &mut impl Iterator<Item = String>) -> Result<Command, String> {
    let mut base = default_local_base();
    let mut subcmd: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut allow_lan: Option<bool> = None;
    let mut require_token: Option<bool> = None;
    let mut access_token: Option<String> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "status" | "on" | "off" | "toggle" if subcmd.is_none() => {
                subcmd = Some(arg);
            }
            "--base" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                base = value.trim_end_matches('/').to_owned();
            }
            "--port" | "-p" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少端口\n{HELP}"))?;
                let parsed = value
                    .trim()
                    .parse::<u16>()
                    .map_err(|_| format!("--port 端口无效：{value}"))?;
                if parsed == 0 {
                    return Err("--port 必须为 1–65535".into());
                }
                port = Some(parsed);
            }
            "--lan" => allow_lan = Some(true),
            "--local" => allow_lan = Some(false),
            "--no-token" => {
                require_token = Some(false);
                access_token = Some(String::new());
            }
            "--token" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少口令\n{HELP}"))?;
                require_token = Some(true);
                access_token = Some(value.trim().to_owned());
            }
            other => return Err(format!("web 不认识 {other}\n{HELP}")),
        }
    }

    let action = match subcmd.as_deref().unwrap_or("status") {
        "status" => WebAction::Status,
        "toggle" => WebAction::Toggle,
        "off" => WebAction::Off,
        "on" => WebAction::On {
            port,
            allow_lan,
            require_token,
            access_token,
        },
        _ => WebAction::Status,
    };

    Ok(Command::Web { base, action })
}

fn parse_send(args: &mut impl Iterator<Item = String>) -> Result<Command, String> {
    let mut base = default_base();
    let mut agent = None;
    let mut message = None;
    let mut session = None;
    while let Some(arg) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
        match arg.as_str() {
            "--base" => base = value.trim_end_matches('/').to_owned(),
            "--agent" => agent = Some(value),
            "--message" => message = Some(value),
            "--session" => session = Some(value),
            other => return Err(format!("send 不认识 {other}\n{HELP}")),
        }
    }
    let agent = agent.ok_or_else(|| format!("send 需要 --agent\n{HELP}"))?;
    let message = message.ok_or_else(|| format!("send 需要 --message\n{HELP}"))?;
    if agent.trim().is_empty() || message.trim().is_empty() {
        return Err(format!("--agent 和 --message 不能是空的\n{HELP}"));
    }
    Ok(Command::Send {
        base,
        agent,
        message,
        session,
    })
}

fn default_chat() -> Command {
    let mode = default_mode();
    let base = match mode {
        ConnectionMode::Local => default_local_base(),
        ConnectionMode::Server => default_server_base(),
    };
    Command::Chat {
        base,
        mode,
        host: None,
        home: None,
        agent: None,
        session: None,
        cwd: None,
        read_only: false,
    }
}

pub(crate) fn default_local_base() -> String {
    std::env::var("ASTMORA_LOCAL_BASE")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .unwrap_or_else(|| DEFAULT_LOCAL_BASE.to_owned())
}

pub(crate) fn default_server_base() -> String {
    resolve_base(
        std::env::var("ASTMORA_BASE").ok().as_deref(),
        saved_base().as_deref(),
    )
}

fn default_base() -> String {
    default_server_base()
}

pub(crate) fn default_mode() -> ConnectionMode {
    if let Ok(env_mode) = std::env::var("ASTMORA_MODE") {
        let trimmed = env_mode.trim();
        if trimmed.eq_ignore_ascii_case("local") || trimmed.eq_ignore_ascii_case("host") {
            return ConnectionMode::Local;
        }
        if trimmed.eq_ignore_ascii_case("server") || trimmed.eq_ignore_ascii_case("join") {
            return ConnectionMode::Server;
        }
    }
    if let Some(saved) = saved_mode() {
        let trimmed = saved.trim();
        if trimmed.eq_ignore_ascii_case("local") || trimmed.eq_ignore_ascii_case("host") {
            return ConnectionMode::Local;
        }
        if trimmed.eq_ignore_ascii_case("server") || trimmed.eq_ignore_ascii_case("join") {
            return ConnectionMode::Server;
        }
    }
    if std::env::var("ASTMORA_BASE")
        .ok()
        .is_some_and(|v| v.trim().starts_with("http://") || v.trim().starts_with("https://"))
        || saved_base()
            .is_some_and(|v| v.trim().starts_with("http://") || v.trim().starts_with("https://"))
    {
        return ConnectionMode::Server;
    }
    ConnectionMode::Local
}

fn saved_mode() -> Option<String> {
    if cfg!(test) {
        return None;
    }
    let path = config_dir().ok()?.join("mode.txt");
    fs::read_to_string(path).ok()
}

pub(crate) fn save_mode(mode: ConnectionMode) -> Result<(), String> {
    let dir = config_dir()?;
    fs::create_dir_all(&dir).map_err(|e| format!("建配置目录失败：{e}"))?;
    fs::write(dir.join("mode.txt"), mode.as_str()).map_err(|e| format!("保存模式失败：{e}"))
}

pub(crate) fn save_server_base(base: &str) -> Result<(), String> {
    let dir = config_dir()?;
    fs::create_dir_all(&dir).map_err(|e| format!("建配置目录失败：{e}"))?;
    fs::write(dir.join("base.txt"), base.trim_end_matches('/'))
        .map_err(|e| format!("保存服务地址失败：{e}"))
}

fn saved_base() -> Option<String> {
    if cfg!(test) {
        return None;
    }
    let path = config_dir().ok()?.join("base.txt");
    fs::read_to_string(path).ok()
}

pub(crate) fn resolve_base(env_value: Option<&str>, saved: Option<&str>) -> String {
    for candidate in [env_value, saved].into_iter().flatten() {
        let text = candidate
            .trim()
            .trim_start_matches('\u{feff}')
            .trim()
            .trim_end_matches('/');
        if text.starts_with("http://") || text.starts_with("https://") {
            return text.to_owned();
        }
    }
    "http://127.0.0.1:8100".to_owned()
}

fn parse_chat(
    args: &mut impl Iterator<Item = String>,
    leading_home: Option<PathBuf>,
    allow_positional_host: bool,
) -> Result<Command, String> {
    let mut mode = default_mode();
    let mut explicit_mode = false;
    let mut explicit_base: Option<String> = None;
    let mut host = None;
    let mut home = leading_home;
    let mut agent = None;
    let mut session = None;
    let mut cwd = None;
    let mut read_only = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--local" => {
                mode = ConnectionMode::Local;
                explicit_mode = true;
            }
            "--server" => {
                mode = ConnectionMode::Server;
                explicit_mode = true;
            }
            "--read-only" => read_only = true,
            "--host" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少主机名或 ID\n{HELP}"))?;
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    host = Some(trimmed.to_owned());
                    if !explicit_mode {
                        mode = ConnectionMode::Server;
                    }
                }
            }
            "--home" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    home = Some(PathBuf::from(value.trim()));
                }
            }
            "--base" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                explicit_base = Some(value.trim_end_matches('/').to_owned());
                if !explicit_mode {
                    mode = ConnectionMode::Server;
                }
            }
            "--agent" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                let value = value.trim();
                if !value.is_empty() {
                    agent = Some(value.to_owned());
                }
            }
            "--session" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                session = Some(value);
            }
            "--cwd" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                if !value.trim().is_empty() {
                    cwd = Some(PathBuf::from(value));
                }
            }
            other if allow_positional_host && !other.starts_with('-') && host.is_none() => {
                let trimmed = other.trim();
                if !trimmed.is_empty() {
                    host = Some(trimmed.to_owned());
                    if !explicit_mode {
                        mode = ConnectionMode::Server;
                    }
                }
            }
            other => return Err(format!("chat 不认识 {other}\n{HELP}")),
        }
    }
    let base = explicit_base.unwrap_or_else(|| match mode {
        ConnectionMode::Local => default_local_base(),
        ConnectionMode::Server => default_server_base(),
    });
    Ok(Command::Chat {
        base,
        mode,
        host,
        home,
        agent,
        session,
        cwd,
        read_only,
    })
}

fn parse_join(
    args: &mut impl Iterator<Item = String>,
    leading_home: Option<PathBuf>,
) -> Result<Command, String> {
    let mut home = leading_home;
    let mut target = None;
    let mut name = None;
    let mut cwd = None;
    let mut read_only = false;
    let mut sandbox = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--home" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    home = Some(PathBuf::from(value.trim()));
                }
            }
            "--name" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                if !value.trim().is_empty() {
                    name = Some(value.trim().to_owned());
                }
            }
            "--cwd" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    cwd = Some(PathBuf::from(value));
                }
            }
            "--read-only" => read_only = true,
            "--sandbox" => sandbox = true,
            flag if flag.starts_with('-') => return Err(format!("join 不认识 {flag}\n{HELP}")),
            positional => {
                if target.is_some() {
                    return Err(format!("join 多余参数 {positional}\n{HELP}"));
                }
                if !positional.trim().is_empty() {
                    target = Some(positional.trim().to_owned());
                }
            }
        }
    }
    Ok(Command::Join {
        home,
        target,
        name,
        cwd,
        read_only,
        sandbox,
    })
}

fn parse_mode(
    args: &mut impl Iterator<Item = String>,
    leading_home: Option<PathBuf>,
) -> Result<Command, String> {
    let mut home = leading_home;
    let mut mode = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--home" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    home = Some(PathBuf::from(value.trim()));
                }
            }
            "host" | "local" | "主机" => {
                if mode.is_some() {
                    return Err(format!("mode 参数重复：{arg}\n{HELP}"));
                }
                mode = Some(ConnectionMode::Local);
            }
            "join" | "server" | "remote" | "接入" => {
                if mode.is_some() {
                    return Err(format!("mode 参数重复：{arg}\n{HELP}"));
                }
                mode = Some(ConnectionMode::Server);
            }
            "status" => {
                mode = None;
            }
            other => return Err(format!("mode 不认识 {other}（请使用 host 或 join）\n{HELP}")),
        }
    }
    Ok(Command::Mode { home, mode })
}

fn parse_node(
    args: &mut impl Iterator<Item = String>,
    leading_home: Option<PathBuf>,
) -> Result<Command, String> {
    let mut home = leading_home;
    let mut base = default_server_base();
    let mut cwd = None;
    let mut read_only = false;
    let mut sandbox = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--home" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少目录\n{HELP}"))?;
                if !value.trim().is_empty() {
                    home = Some(PathBuf::from(value.trim()));
                }
            }
            "--read-only" => read_only = true,
            "--sandbox" => sandbox = true,
            "--base" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                base = value.trim_end_matches('/').to_owned();
            }
            "--cwd" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{arg} 缺少取值\n{HELP}"))?;
                if !value.trim().is_empty() {
                    cwd = Some(PathBuf::from(value));
                }
            }
            other => return Err(format!("node 不认识 {other}\n{HELP}")),
        }
    }
    Ok(Command::Node {
        home,
        base,
        cwd,
        read_only,
        sandbox,
    })
}

fn parse_shell(args: &mut impl Iterator<Item = String>) -> Result<Command, String> {
    let mut cwd = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--cwd" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("--cwd 缺少目录\n{HELP}"))?;
                if value.trim().is_empty() {
                    return Err(format!("--cwd 不能是空的\n{HELP}"));
                }
                cwd = Some(PathBuf::from(value));
            }
            other => return Err(format!("sh 不认识 {other}\n{HELP}")),
        }
    }
    Ok(Command::Shell { cwd })
}

/// Internal stdio-to-Streamable-HTTP MCP bridge for ACP agents that do not advertise
/// `mcpCapabilities.http = true` (reads JSON-RPC lines from stdin and writes HTTP responses to stdout).
pub async fn run_mcp_stdio_bridge(url: &str) -> Result<(), String> {
    use std::io::Write;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(330))
        .build()
        .map_err(|e| format!("build http client: {e}"))?;
    let token = std::env::var("ASTMORA_MCP_BRIDGE_TOKEN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = std::io::stdout();
    while let Some(line) = lines
        .next_line()
        .await
        .map_err(|e| format!("read stdin: {e}"))?
    {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut req = client
            .post(url)
            .header("content-type", "application/json")
            .body(trimmed.to_owned());
        if let Some(tok) = token.as_deref() {
            req = req.bearer_auth(tok);
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(err) => {
                let id = serde_json::from_str::<Value>(trimmed)
                    .ok()
                    .and_then(|v| v.get("id").cloned());
                if let Some(req_id) = id {
                    let err_json = json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": { "code": -32000, "message": format!("mcp bridge post failed: {err}") }
                    });
                    let _ = writeln!(stdout, "{err_json}");
                    let _ = stdout.flush();
                }
                continue;
            }
        };
        if resp.status().as_u16() == 202 {
            continue;
        }
        let text = resp.text().await.unwrap_or_default();
        let clean = text.trim();
        if !clean.is_empty() {
            let one_line = match serde_json::from_str::<Value>(clean) {
                Ok(v) => v.to_string(),
                Err(_) => clean.replace(['\r', '\n'], " "),
            };
            let _ = writeln!(stdout, "{one_line}");
            let _ = stdout.flush();
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn socket_url(base: &str) -> Result<String, String> {
    socket_url_with_token(base, None)
}

pub fn socket_url_with_token(base: &str, token: Option<&str>) -> Result<String, String> {
    let base = base.trim_end_matches('/');
    let ws = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}/ws")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}/ws")
    } else {
        return Err("--base 要以 http:// 或 https:// 开头".to_owned());
    };
    if let Some(tok) = token.map(str::trim).filter(|t| !t.is_empty()) {
        Ok(format!("{ws}?token={tok}"))
    } else {
        Ok(ws)
    }
}

/// Follow the next finished turn of `agent` after this send is accepted.
pub(crate) struct ReplyWatch {
    pub(crate) agent: String,
    pub(crate) accepted: bool,
    pub(crate) started: bool,
}

pub(crate) fn push_reply(watch: &mut ReplyWatch, value: &Value) -> Option<Result<String, String>> {
    match value.get("type").and_then(Value::as_str) {
        Some("hello.rejected") => {
            let reason = value
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("连接被拒绝");
            return Some(Err(reason.to_owned()));
        }
        Some("session") => {}
        _ => return None,
    }
    let message = value.get("message")?;
    let kind = message.get("type").and_then(Value::as_str)?;
    let payload = message.get("payload");
    if kind == "send_agent_message_response" {
        let same_agent = payload
            .and_then(|item| item.get("agentId"))
            .and_then(Value::as_str)
            == Some(watch.agent.as_str());
        if !same_agent {
            return None;
        }
        let accepted = payload
            .and_then(|item| item.get("accepted"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !accepted {
            let error = payload
                .and_then(|item| item.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("没有发出去");
            return Some(Err(error.to_owned()));
        }
        watch.accepted = true;
        return None;
    }
    if kind != "agent_stream" {
        return None;
    }
    let payload = payload?;
    if payload.get("agentId").and_then(Value::as_str) != Some(watch.agent.as_str()) {
        return None;
    }
    let event = payload.get("event")?;
    match event.get("type").and_then(Value::as_str) {
        Some("turn_started") if watch.accepted => watch.started = true,
        Some("turn_completed") if watch.started => {
            return Some(Ok(event
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()));
        }
        Some("turn_failed") if watch.started => {
            return Some(Err(event
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("没有写完")
                .to_owned()));
        }
        Some("turn_canceled") if watch.started => {
            return Some(Err("这次发送被停下了".to_owned()));
        }
        _ => {}
    }
    None
}

pub async fn send(command: &Command) -> Result<(), String> {
    let Command::Send {
        base,
        agent,
        message,
        session,
    } = command
    else {
        return Err("不是 send 命令".into());
    };
    let device_token = crate::hosts::token_for_base(&crate::daemon_ctl::resolve_home(None), base);
    let (mut socket, _, node_host) =
        open_socket(base, device_token.as_deref(), None, false).await?;
    let workspace = node_host.workspace();
    let mut request = serde_json::json!({
        "type": "send_agent_message_request",
        "requestId": "send-1",
        "agentId": agent,
        "text": message,
    });
    if let Some(session) = session {
        request["session"] = Value::String(session.clone());
    }
    let frame = serde_json::json!({"type": "session", "message": request});
    socket
        .send(Message::Text(frame.to_string()))
        .await
        .map_err(|error| format!("发送失败：{error}"))?;

    let mut watch = ReplyWatch {
        agent: agent.clone(),
        accepted: false,
        started: false,
    };
    while let Some(incoming) = socket.next().await {
        let incoming = incoming.map_err(|error| format!("读回复失败：{error}"))?;
        let Message::Text(text) = incoming else {
            continue;
        };
        let value: Value =
            serde_json::from_str(&text).map_err(|error| format!("回复不是 JSON：{error}"))?;
        if let Some(reason) = rejected_reason(&value) {
            return Err(reason);
        }
        if let Some(workspace) = workspace.as_deref() {
            if answer_device_command(&mut socket, workspace, &value).await? {
                continue;
            }
        }
        if let Some(result) = push_reply(&mut watch, &value) {
            let content = result?;
            println!("{content}");
            return Ok(());
        }
    }
    Err("回复中途断开，没有结束".into())
}

async fn open_socket(
    base: &str,
    device_token: Option<&str>,
    cwd: Option<&Path>,
    read_only: bool,
) -> Result<(Socket, String, astmora_hands::NodeHost), String> {
    let url = socket_url_with_token(base, device_token)?;
    let (mut socket, _) = tokio_tungstenite::connect_async(&url)
        .await
        .map_err(|error| format!("连不上 {base}：{error}"))?;
    let (client_id, name) = ensure_device(&device_path()?)?;
    let node_host = astmora_hands::NodeHost::new_full_disk(cwd.map(Path::to_path_buf), read_only);
    let hello = node_host.hello_frame(&client_id, "cli", &name);
    socket
        .send(Message::Text(hello.to_string()))
        .await
        .map_err(|error| format!("问候没有发出去：{error}"))?;
    Ok((socket, name, node_host))
}

pub async fn run_node(command: &Command) -> Result<(), String> {
    let Command::Node {
        home,
        base,
        cwd,
        read_only,
        sandbox,
    } = command
    else {
        return Err("不是 node 命令".into());
    };
    let resolved_home = crate::daemon_ctl::resolve_home(home.as_deref());
    let identity = astmora_mesh::identity::load_or_create(home.as_deref())
        .map_err(|e| format!("初始化设备身份失败：{e}"))?;
    let client_id = identity.stable_device_id();
    let host = if *sandbox {
        let workspace = astmora_hands::resolve_workspace(cwd.as_deref());
        astmora_hands::NodeHost::new(workspace, *read_only)
    } else {
        astmora_hands::NodeHost::new_full_disk(cwd.clone(), *read_only)
    };
    let clean_base = base.trim_end_matches('/').to_owned();
    let store = crate::hosts::load_host_store(&resolved_home);
    let matched_host = store.hosts.iter().find(|entry| {
        entry
            .last_working_url
            .as_deref()
            .is_some_and(|u| u.trim_end_matches('/') == clean_base)
            || entry
                .endpoints
                .iter()
                .any(|ep| ep.url.trim_end_matches('/') == clean_base)
    });
    let mut candidate_urls = vec![clean_base.clone()];
    let device_token = if let Some(entry) = matched_host {
        for ep in &entry.endpoints {
            let clean = ep.url.trim_end_matches('/').to_owned();
            if !clean.is_empty() && !candidate_urls.contains(&clean) {
                candidate_urls.push(clean);
            }
        }
        entry
            .device_token
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
    } else {
        crate::hosts::token_for_base(&resolved_home, &clean_base)
    };
    let local_acps: Vec<String> = host
        .local_acp_agents()
        .into_iter()
        .filter(|a| a.available)
        .map(|a| a.id)
        .collect();
    let scope_desc = if *sandbox {
        format!(
            "单目录沙盒 ({})",
            host.workspace()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "未挂载".into())
        )
    } else if *read_only {
        format!(
            "全盘只读 (默认目录: {})",
            host.workspace()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "-".into())
        )
    } else {
        format!(
            "全盘读写 (默认目录: {})",
            host.workspace()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "-".into())
        )
    };
    println!(
        "Astmora Node 启动中 → 中心服务: {clean_base}\n  设备: {} ({})\n  候选路由: {} 条（Token 鉴权: {}）\n  磁盘权限: {scope_desc}\n  本机 ACP: {}",
        identity.name,
        client_id,
        candidate_urls.len(),
        if device_token.is_some() { "已携带" } else { "未配对" },
        if local_acps.is_empty() {
            "无".into()
        } else {
            local_acps.join(", ")
        },
    );
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = stop_tx.send(true);
    });
    astmora_hands::run_headless_node_with_options(
        candidate_urls,
        device_token,
        client_id,
        "cli".into(),
        identity.name,
        host,
        stop_rx,
    )
    .await;
    Ok(())
}

/// 确保本地服务在监听，返回端口是否可用。`allow_spawn` 为 false 时只做探测，
/// 不再自起 serve 进程（重连循环里避免反复拉起起不来的进程，越积越多）。
pub(crate) async fn ensure_local_server_if_needed(base: &str, allow_spawn: bool) -> bool {
    ensure_local_server_if_needed_with_home(base, None, allow_spawn).await
}

pub(crate) async fn ensure_local_server_if_needed_with_home(
    base: &str,
    home: Option<&Path>,
    allow_spawn: bool,
) -> bool {
    let stripped = base
        .strip_prefix("http://")
        .or_else(|| base.strip_prefix("https://"))
        .unwrap_or(base);
    let host_port = stripped.split('/').next().unwrap_or("127.0.0.1:8000");
    if tokio::net::TcpStream::connect(host_port).await.is_ok() {
        return true;
    }
    if !allow_spawn {
        return false;
    }
    // Single-binary embedded boot: self-spawn `current_exe() serve --bind <host_port> --quiet`
    // first, falling back to a sibling `astmora-server` binary if present.
    let bin_name = if cfg!(windows) {
        "astmora-server.exe"
    } else {
        "astmora-server"
    };
    let mut serve_args = vec!["serve".to_owned()];
    if let Some(h) = home {
        serve_args.push("--home".to_owned());
        serve_args.push(h.display().to_string());
    }
    serve_args.push("--bind".to_owned());
    serve_args.push(host_port.to_owned());
    serve_args.push("--quiet".to_owned());
    let mut candidates: Vec<(PathBuf, Vec<String>)> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        candidates.push((exe.clone(), serve_args));
        if let Some(dir) = exe.parent() {
            candidates.push((dir.join(bin_name), Vec::new()));
        }
    }
    candidates.push((PathBuf::from(bin_name), Vec::new()));
    let data_dir = config_dir()
        .map(|d| d.join("local-data"))
        .unwrap_or_else(|_| PathBuf::from(".data"));
    let _ = fs::create_dir_all(&data_dir);
    let ws_root = std::env::current_dir().unwrap_or_else(|_| data_dir.clone());
    for (bin, extra_args) in candidates {
        let mut cmd = std::process::Command::new(&bin);
        cmd.args(&extra_args)
            .env("ASTMORA_NEXT_BIND", host_port)
            .env("ASTMORA_NEXT_DATA_DIR", &data_dir)
            .env("ASTMORA_NEXT_WORKSPACE_ROOT", &ws_root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        if let Ok(_child) = cmd.spawn() {
            for _ in 0..30 {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                if tokio::net::TcpStream::connect(host_port).await.is_ok() {
                    return true;
                }
            }
            break;
        }
    }
    eprintln!("本地服务没能自己起来：可手动运行 `astmora serve --bind {host_port}` 看具体报错");
    false
}

pub async fn run_web(base: &str, action: &WebAction) -> Result<(), String> {
    let summary = execute_web_action(base, action).await?;
    println!("{summary}");
    Ok(())
}

async fn fetch_web_access(
    client: &reqwest::Client,
    url: &str,
    base: &str,
) -> Result<astmora_server::web_access::ServerWebAccessView, String> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("连不上本地服务 {base}（请确认 `astmora serve` 正在运行）：{e}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("查询 Web 访问状态失败（HTTP {status}）：{text}"));
    }
    serde_json::from_str::<astmora_server::web_access::ServerWebAccessView>(&text)
        .map_err(|e| format!("解析 Web 访问状态失败：{e}"))
}

async fn put_web_access(
    client: &reqwest::Client,
    url: &str,
    base: &str,
    input: &astmora_server::web_access::SetServerWebAccessInput,
) -> Result<astmora_server::web_access::ServerWebAccessView, String> {
    let resp = client
        .put(url)
        .json(input)
        .send()
        .await
        .map_err(|e| format!("连不上本地服务 {base}：{e}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        if let Ok(val) = serde_json::from_str::<Value>(&text) {
            if let Some(msg) = val.get("error").and_then(Value::as_str) {
                return Err(msg.to_owned());
            }
        }
        return Err(format!("更新 Web 访问失败（HTTP {status}）：{text}"));
    }
    serde_json::from_str::<astmora_server::web_access::ServerWebAccessView>(&text)
        .map_err(|e| format!("解析 Web 访问响应失败：{e}"))
}

pub(crate) async fn execute_web_action(base: &str, action: &WebAction) -> Result<String, String> {
    let url = format!("{}/api/web-access", base.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))?;

    let view = match action {
        WebAction::Status => fetch_web_access(&client, &url, base).await?,
        WebAction::Toggle => {
            let current = fetch_web_access(&client, &url, base).await?;
            let input = astmora_server::web_access::SetServerWebAccessInput {
                enabled: !current.running,
                ..Default::default()
            };
            put_web_access(&client, &url, base, &input).await?
        }
        WebAction::Off => {
            let input = astmora_server::web_access::SetServerWebAccessInput {
                enabled: false,
                ..Default::default()
            };
            put_web_access(&client, &url, base, &input).await?
        }
        WebAction::On {
            port,
            allow_lan,
            require_token,
            access_token,
        } => {
            let input = astmora_server::web_access::SetServerWebAccessInput {
                enabled: true,
                port: *port,
                allow_lan: *allow_lan,
                require_token: *require_token,
                access_token: access_token.clone(),
                session_ttl_secs: None,
                regenerate_token: false,
            };
            put_web_access(&client, &url, base, &input).await?
        }
    };

    Ok(format_web_access_view(&view))
}

fn format_web_access_view(view: &astmora_server::web_access::ServerWebAccessView) -> String {
    if !view.running {
        return format!(
            "Web 访问：已关闭（默认端口 {}，范围 {}）。运行 `/web on` 或 `astmora web on` 可开启。",
            view.port,
            if view.allow_lan {
                "局域网 0.0.0.0"
            } else {
                "仅本机 127.0.0.1"
            }
        );
    }
    let mut lines = vec![format!(
        "Web 访问：已开启（监听 {}，内嵌前端文件 {} 个）",
        view.bind_address, view.embedded_assets_count
    )];
    if view.require_token && !view.access_token.is_empty() {
        lines.push(format!("访问口令：{}", view.access_token));
    }
    for u in &view.urls {
        if view.require_token && !view.access_token.is_empty() {
            lines.push(format!("  - {u}/?token={}", view.access_token));
        } else {
            lines.push(format!("  - {u}"));
        }
    }
    lines.join("\n")
}

pub async fn shell_session(cwd: Option<&Path>) -> Result<(), String> {
    let cwd = cwd.map(Path::to_path_buf);
    tokio::task::spawn_blocking(move || crate::shell::run(cwd.as_deref()))
        .await
        .map_err(|error| format!("壳子没有跑起来：{error}"))?
}

pub(crate) enum Line {
    Say(String),
    Stop,
    Shell,
    Agents,
    SwitchAgent(String),
    Session(Option<String>),
    Acp {
        agent: Option<String>,
        mode: Option<String>,
        model: Option<String>,
    },
    Device(Option<String>),
    Mode {
        target: Option<String>,
        url: Option<String>,
    },
    Web(WebAction),
    Pair,
    Host(Option<String>),
    Clear,
    Reload,
    Expand,
    Sidebar,
    Copy { code_only: bool },
    Mouse,
    Palette,
    Help,
    Quit,
}

pub(crate) fn chat_line(input: &str) -> Option<Line> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    match text {
        "/quit" | "/exit" | "/q" => Some(Line::Quit),
        "/stop" => Some(Line::Stop),
        "/sh" | "/shell" => Some(Line::Shell),
        "/agent" | "/agents" => Some(Line::Agents),
        "/help" | "/?" => Some(Line::Help),
        "/clear" | "/cls" => Some(Line::Clear),
        "/reload" | "/refresh" => Some(Line::Reload),
        "/expand" | "/fold" => Some(Line::Expand),
        "/sidebar" => Some(Line::Sidebar),
        "/mouse" => Some(Line::Mouse),
        "/palette" | "/cmd" | "/commands" => Some(Line::Palette),
        "/copy" => Some(Line::Copy { code_only: false }),
        "/copy code" => Some(Line::Copy { code_only: true }),
        "/session" | "/main" => Some(Line::Session(None)),
        "/acp" => Some(Line::Acp {
            agent: None,
            mode: None,
            model: None,
        }),
        "/device" | "/devices" => Some(Line::Device(None)),
        "/mode" => Some(Line::Mode {
            target: None,
            url: None,
        }),
        "/web" => Some(Line::Web(WebAction::Status)),
        "/pair" => Some(Line::Pair),
        "/host" | "/hosts" => Some(Line::Host(None)),
        other if other.starts_with("//") => Some(Line::Say(other[1..].to_owned())),
        other => {
            if let Some(rest) = other.strip_prefix("/host ") {
                let target = rest.trim();
                return Some(Line::Host(if target.is_empty() {
                    None
                } else {
                    Some(target.to_owned())
                }));
            }
            if let Some(rest) = other.strip_prefix("/web ") {
                return Some(Line::Web(parse_slash_web(rest)));
            }
            if let Some(rest) = other.strip_prefix("/device ") {
                let target = rest.trim();
                return Some(Line::Device(if target.is_empty() {
                    None
                } else {
                    Some(target.to_owned())
                }));
            }
            if let Some(rest) = other.strip_prefix("/mode ") {
                let mut parts = rest.split_whitespace();
                let target = parts.next().map(|s| s.to_ascii_lowercase());
                let url = parts.next().map(|s| s.trim_end_matches('/').to_owned());
                return Some(Line::Mode { target, url });
            }
            if let Some(rest) = other.strip_prefix("/acp ") {
                let mut parts = rest.split_whitespace();
                let agent = parts.next().map(str::to_owned);
                let mode = parts.next().map(str::to_owned);
                let model = parts.next().map(str::to_owned);
                return Some(Line::Acp { agent, mode, model });
            }
            if let Some(rest) = other.strip_prefix("/agent ") {
                let id = rest.trim();
                return Some(if id.is_empty() {
                    Line::Agents
                } else {
                    Line::SwitchAgent(id.to_owned())
                });
            }
            if let Some(rest) = other.strip_prefix("/session ") {
                let id = rest.trim();
                return Some(Line::Session(if id.is_empty() {
                    None
                } else {
                    Some(id.to_owned())
                }));
            }
            if let Some(rest) = other.strip_prefix("/copy ") {
                if rest.trim() == "code" {
                    return Some(Line::Copy { code_only: true });
                }
            }
            Some(Line::Say(other.to_owned()))
        }
    }
}

fn parse_slash_web(rest: &str) -> WebAction {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    match tokens.first().copied() {
        None | Some("status") => WebAction::Status,
        Some("off" | "close" | "stop") => WebAction::Off,
        Some("toggle") => WebAction::Toggle,
        Some("on" | "open" | "start") => {
            let mut port = None;
            let mut allow_lan = None;
            let mut require_token = None;
            let mut access_token = None;
            for tok in tokens.iter().skip(1) {
                if *tok == "local" {
                    allow_lan = Some(false);
                } else if *tok == "lan" {
                    allow_lan = Some(true);
                } else if *tok == "no-token" {
                    require_token = Some(false);
                    access_token = Some(String::new());
                } else if let Some(secret) = tok.strip_prefix("token=") {
                    require_token = Some(true);
                    access_token = Some(secret.to_owned());
                } else if let Ok(p) = tok.parse::<u16>() {
                    if p > 0 {
                        port = Some(p);
                    }
                }
            }
            WebAction::On {
                port,
                allow_lan,
                require_token,
                access_token,
            }
        }
        _ => WebAction::Status,
    }
}

fn stay_registered(error: &str, workspace: Option<&Path>) -> bool {
    workspace.is_some() && (error == "没有选人" || error == "没有智能体")
}

async fn answer_device_command(
    socket: &mut Socket,
    workspace: &Path,
    value: &Value,
) -> Result<bool, String> {
    let Some(frame) = astmora_hands::hands::device_command_reply(workspace, false, value).await
    else {
        return Ok(false);
    };
    socket
        .send(Message::Text(frame.to_string()))
        .await
        .map_err(|error| format!("结果没有送回：{error}"))?;
    Ok(true)
}

async fn stay_online(socket: &mut Socket, workspace: &Path) -> Result<(), String> {
    println!("没有打开对话。当前目录继续连着：{}", workspace.display());
    let _ = std::io::Write::flush(&mut std::io::stdout());
    while let Some(message) = socket.next().await {
        let message = message.map_err(|error| format!("连接中断：{error}"))?;
        match message {
            Message::Text(text) => {
                let Ok(value) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                let _ = answer_device_command(socket, workspace, &value).await?;
            }
            Message::Ping(payload) => {
                socket
                    .send(Message::Pong(payload))
                    .await
                    .map_err(|error| format!("连接中断：{error}"))?;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    Err("连接中途断开".into())
}

fn retryable(error: &str) -> bool {
    error == "连接中途断开"
        || error.starts_with("连接中断")
        || error.starts_with("连不上 ")
        || error.starts_with("问候没有发出去")
        || error.starts_with("读回复失败")
        || error.starts_with("发送失败")
        || error == "回复中途断开，没有结束"
}

pub async fn chat(command: &Command) -> Result<(), String> {
    let Command::Chat {
        base,
        mode,
        host,
        home,
        agent,
        session,
        cwd,
        read_only,
    } = command
    else {
        return Err("不是 chat 命令".into());
    };
    let resolved_home = crate::daemon_ctl::resolve_home(home.as_deref());
    let mut active_mode = *mode;
    let mut active_base = base.clone();
    let mut active_host = host.clone();
    // 自举失败的 base：重连循环里不再反复拉起 serve，避免隐藏进程越积越多
    let mut self_boot_failed_base: Option<String> = None;
    loop {
        let mut device_token: Option<String> = None;
        if active_mode == ConnectionMode::Local {
            let allow_spawn = self_boot_failed_base.as_deref() != Some(active_base.as_str());
            if ensure_local_server_if_needed(&active_base, allow_spawn).await {
                self_boot_failed_base = None;
            } else {
                self_boot_failed_base = Some(active_base.clone());
            }
        } else {
            let store = crate::hosts::load_host_store(&resolved_home);
            let target_host = active_host
                .as_deref()
                .and_then(|q| crate::hosts::find_host(&store, q))
                .or_else(|| {
                    store
                        .active_host
                        .as_deref()
                        .and_then(|a| crate::hosts::find_host(&store, a))
                });
            if let Some(saved) = target_host {
                if saved.is_mesh() {
                    let node_id = saved
                        .node_id
                        .as_deref()
                        .ok_or_else(|| format!("Mesh 主机 {} 缺少 node_id", saved.name))?;
                    let local_base = default_local_base();
                    crate::mesh_ctl::ensure_local_mesh_daemon(&resolved_home, &local_base).await?;
                    let tunnel = crate::mesh_ctl::open_mesh_tunnel(&local_base, node_id).await?;
                    active_base = tunnel.local_url;
                    device_token = None;
                } else {
                    device_token = saved.device_token.clone();
                    if active_host.is_some() || active_base == "http://127.0.0.1:8100" {
                        if let Ok(best) = crate::hosts::resolve_best_endpoint(
                            &saved.endpoints,
                            saved.last_working_url.as_deref(),
                        )
                        .await
                        {
                            active_base = best.url.clone();
                            let home_clone = resolved_home.clone();
                            let host_id = saved.id.clone();
                            let working_url = best.url;
                            tokio::spawn(async move {
                                crate::hosts::refresh_host_endpoints(
                                    &home_clone,
                                    &host_id,
                                    &working_url,
                                )
                                .await;
                            });
                        }
                    }
                }
            } else if let Some(q) = active_host.as_deref() {
                let local_base = default_local_base();
                if crate::mesh_ctl::ensure_local_mesh_daemon(&resolved_home, &local_base)
                    .await
                    .is_ok()
                {
                    if let Ok(Some(node)) =
                        crate::mesh_ctl::resolve_mesh_node(&local_base, q).await
                    {
                        let tunnel =
                            crate::mesh_ctl::open_mesh_tunnel(&local_base, &node.node_id).await?;
                        active_base = tunnel.local_url;
                        device_token = None;
                    }
                }
            }
        }
        if device_token.is_none() {
            device_token = crate::hosts::token_for_base(&resolved_home, &active_base);
        }
        let current_cmd = Command::Chat {
            base: active_base.clone(),
            mode: active_mode,
            host: active_host.clone(),
            home: Some(resolved_home.clone()),
            agent: agent.clone(),
            session: session.clone(),
            cwd: cwd.clone(),
            read_only: *read_only,
        };
        match talk(&current_cmd, device_token.as_deref()).await {
            Ok(crate::tui::TuiExit::Quit) => return Ok(()),
            Ok(crate::tui::TuiExit::SwitchMode { mode, base }) => {
                active_mode = mode;
                active_base = base;
                active_host = None;
            }
            Ok(crate::tui::TuiExit::SwitchHost(target)) => {
                active_mode = ConnectionMode::Server;
                active_host = Some(target);
            }
            Err(error) if retryable(&error) => {
                eprintln!("连接断了（{error}），2 秒后重连");
                let _ = std::io::Write::flush(&mut std::io::stderr());
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
            Err(error) => return Err(error),
        }
    }
}

async fn talk(
    command: &Command,
    device_token: Option<&str>,
) -> Result<crate::tui::TuiExit, String> {
    let Command::Chat {
        base,
        mode,
        host: _,
        home: _,
        agent,
        session,
        cwd,
        read_only,
    } = command
    else {
        return Err("不是 chat 命令".into());
    };
    let (mut socket, device, node_host) =
        open_socket(base, device_token, cwd.as_deref(), *read_only).await?;
    let workspace = node_host.workspace();
    if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        return crate::tui::run(
            socket,
            device,
            base,
            *mode,
            agent.clone(),
            session.clone(),
            node_host,
        )
        .await;
    }
    println!("已连上 {base}（{}）", mode.label());
    println!("这台设备是 {device}");
    let mut buffered = VecDeque::new();
    let mut chosen = match agent.clone() {
        Some(id) => id,
        None => match choose_agent(&mut socket, workspace.as_deref(), &mut buffered).await {
            Ok(id) => id,
            Err(error) if stay_registered(&error, workspace.as_deref()) => {
                stay_online(&mut socket, workspace.as_deref().unwrap()).await?;
                return Ok(crate::tui::TuiExit::Quit);
            }
            Err(error) => return Err(error),
        },
    };
    let mut session = session.clone();
    println!("正在和 {chosen} 说话。/help 看命令。");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut turn = 0u64;
    loop {
        print!("{chosen}> ");
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let input = loop {
            tokio::select! {
                line = lines.next_line() => break line,
                incoming = socket.next() => {
                    let Some(incoming) = incoming else {
                        return Err("连接中途断开".into());
                    };
                    take_side(&mut socket, workspace.as_deref(), incoming, &mut buffered).await?;
                }
            }
        };
        let Some(input) = input.map_err(|error| format!("没有读到输入：{error}"))? else {
            println!();
            if let Some(workspace) = workspace.as_deref() {
                stay_online(&mut socket, workspace).await?;
            }
            return Ok(crate::tui::TuiExit::Quit);
        };
        let Some(line) = chat_line(&input) else {
            continue;
        };
        match line {
            Line::Quit => return Ok(crate::tui::TuiExit::Quit),
            Line::Help => println!(
                "/agent 换人    /session 切换会话    /device [server|local|<id>] 切执行机器    /acp [api|claude|codex] [模式] [模型]    /mode [local|server]    /stop 停下    /quit 离开    /sh 打开本机壳子"
            ),
            Line::Device(target) => {
                turn += 1;
                if let Some(dev) = target {
                    let mut req = json!({
                        "type": "set_session_target_request",
                        "requestId": format!("target-{turn}"),
                        "agentId": chosen,
                        "targetDevice": dev,
                    });
                    if let Some(session) = &session {
                        req["session"] = Value::String(session.clone());
                    }
                    send_frame(&mut socket, req).await?;
                    loop {
                        let value =
                            next_frame(&mut socket, workspace.as_deref(), &mut buffered).await?;
                        if let Some((_, summary)) = format_target_response(&value) {
                            println!("{summary}");
                            break;
                        }
                    }
                } else {
                    send_frame(
                        &mut socket,
                        json!({
                            "type": "fetch_devices_request",
                            "requestId": format!("devices-{turn}"),
                        }),
                    )
                    .await?;
                    loop {
                        let value =
                            next_frame(&mut socket, workspace.as_deref(), &mut buffered).await?;
                        if let Some(summary) = format_devices_response(&value) {
                            println!("{summary}");
                            break;
                        }
                    }
                }
            }
            Line::Mode { target, url } => match target.as_deref() {
                Some("local") => {
                    let next_base = url.unwrap_or_else(default_local_base);
                    let _ = save_mode(ConnectionMode::Local);
                    return Ok(crate::tui::TuiExit::SwitchMode {
                        mode: ConnectionMode::Local,
                        base: next_base,
                    });
                }
                Some("server") => {
                    let next_base = url.unwrap_or_else(default_server_base);
                    let _ = save_mode(ConnectionMode::Server);
                    let _ = save_server_base(&next_base);
                    return Ok(crate::tui::TuiExit::SwitchMode {
                        mode: ConnectionMode::Server,
                        base: next_base,
                    });
                }
                _ => println!("当前模式：{}（{base}）", mode.label()),
            },
            Line::Web(action) => match execute_web_action(base, &action).await {
                Ok(msg) => println!("{msg}"),
                Err(err) => println!("{err}"),
            },
            Line::Pair => {
                if let Err(err) = crate::daemon_ctl::run_pair(base, PairAction::Create { json: false }).await {
                    println!("{err}");
                }
            }
            Line::Host(arg) => {
                let home = crate::daemon_ctl::resolve_home(None);
                match arg.as_deref() {
                    None | Some("ls" | "list") => {
                        let _ = crate::daemon_ctl::run_host(&home, base, HostAction::List).await;
                    }
                    Some("discover") => {
                        let _ = crate::daemon_ctl::run_host(&home, base, HostAction::Discover).await;
                    }
                    Some(target) => {
                        return Ok(crate::tui::TuiExit::SwitchHost(target.to_owned()));
                    }
                }
            }
            Line::Acp { agent, mode, model } => {
                turn += 1;
                let mut request = json!({
                    "type": "set_window_acp_request",
                    "requestId": format!("acp-{turn}"),
                    "agentId": chosen,
                });
                if let Some(session) = &session {
                    request["session"] = Value::String(session.clone());
                }
                if let Some(agent) = agent {
                    request["acpAgent"] = Value::String(agent);
                }
                if let Some(mode) = mode {
                    request["mode"] = Value::String(mode);
                }
                if let Some(model) = model {
                    request["model"] = Value::String(model);
                }
                send_frame(&mut socket, request).await?;
                loop {
                    let value =
                        next_frame(&mut socket, workspace.as_deref(), &mut buffered).await?;
                    if let Some(summary) = format_acp_response(&value) {
                        println!("{summary}");
                        break;
                    }
                }
            }
            Line::Clear => println!("────────"),
            Line::Reload => println!("当前行模式不支持刷新时间线"),
            Line::Expand | Line::Sidebar | Line::Copy { .. } | Line::Mouse | Line::Palette => {
                println!("该命令仅在交互式 TUI 中可用");
            }
            Line::Session(next_session) => {
                session = next_session;
                println!(
                    "已切换到会话：{}",
                    session.as_deref().unwrap_or("默认主会话")
                );
            }
            Line::SwitchAgent(id) => {
                chosen = id;
                session = None;
                println!("已切换到 {chosen}");
            }
            Line::Shell => {
                let shell = tokio::task::spawn_blocking(|| crate::shell::run(None));
                tokio::pin!(shell);
                loop {
                    tokio::select! {
                        finished = &mut shell => {
                            match finished {
                                Ok(Err(error)) => eprintln!("{error}"),
                                Err(error) => eprintln!("壳子没有跑起来：{error}"),
                                Ok(Ok(())) => {}
                            }
                            break;
                        }
                        incoming = socket.next() => {
                            let Some(incoming) = incoming else {
                                return Err("连接中途断开".into());
                            };
                            take_side(
                                &mut socket,
                                workspace.as_deref(),
                                incoming,
                                &mut buffered,
                            )
                            .await?;
                        }
                    }
                }
            }
            Line::Agents => {
                match fetch_agents(&mut socket, workspace.as_deref(), &mut buffered).await {
                    Ok(agents) => {
                        print_agents(&agents);
                        if let Some(id) = ask_agent(&mut lines, &agents).await? {
                            chosen = id;
                            session = None;
                        }
                    }
                    Err(error) => eprintln!("{error}"),
                }
            }
            Line::Stop => {
                send_frame(
                    &mut socket,
                    json!({
                        "type": "cancel_agent_request",
                        "requestId": format!("stop-{turn}"),
                        "agentId": chosen,
                        "session": session,
                    }),
                )
                .await?;
                println!("已要求停下");
            }
            Line::Say(text) => {
                turn += 1;
                let mut request = json!({
                    "type": "send_agent_message_request",
                    "requestId": format!("chat-{turn}"),
                    "agentId": chosen,
                    "text": text,
                });
                if let Some(session) = &session {
                    request["session"] = Value::String(session.clone());
                }
                send_frame(&mut socket, request).await?;
                let mut watch = ReplyWatch {
                    agent: chosen.clone(),
                    accepted: false,
                    started: false,
                };
                loop {
                    let value =
                        next_frame(&mut socket, workspace.as_deref(), &mut buffered).await?;
                    if let Some(note) = progress_line(&chosen, &value) {
                        println!("{note}");
                    }
                    if let Some(result) = push_reply(&mut watch, &value) {
                        println!("{}", result?);
                        break;
                    }
                }
            }
        }
    }
}

pub(crate) fn format_acp_response(value: &Value) -> Option<String> {
    let message = value.get("message")?;
    if message.get("type").and_then(Value::as_str) != Some("set_window_acp_response") {
        return None;
    }
    let payload = message.get("payload")?;
    if let Some(error) = payload
        .get("error")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(format!("ACP 切换失败：{error}"));
    }
    let session = payload
        .get("session")
        .and_then(Value::as_str)
        .unwrap_or("主会话");
    let acp_agent = payload
        .get("acpAgent")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let acp_mode = payload
        .get("acpMode")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let acp_model = payload
        .get("acpModel")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let current = match acp_agent {
        Some(agent) => {
            let mut extras = Vec::new();
            if let Some(mode) = acp_mode {
                extras.push(format!("权限={mode}"));
            }
            if let Some(model) = acp_model {
                extras.push(format!("模型={model}"));
            }
            if extras.is_empty() {
                format!("ACP · {agent}")
            } else {
                format!("ACP · {agent} ({})", extras.join(", "))
            }
        }
        None => "API".to_owned(),
    };
    let available: Vec<String> = payload
        .get("available")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.get("available").and_then(Value::as_bool) == Some(true))
                .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if available.is_empty() {
        Some(format!("当前窗口 {session} 引擎：{current}"))
    } else {
        Some(format!(
            "当前窗口 {session} 引擎：{current}（可用 ACP：{}；用法：/acp api | /acp claude | /acp codex [模式] [模型]）",
            available.join(", ")
        ))
    }
}

pub(crate) fn format_target_response(value: &Value) -> Option<(Option<Option<String>>, String)> {
    let message = value.get("message")?;
    if message.get("type").and_then(Value::as_str) != Some("set_session_target_response") {
        return None;
    }
    let payload = message.get("payload")?;
    if payload.get("ok").and_then(Value::as_bool) != Some(true) {
        let err = payload
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("切换执行设备失败");
        return Some((None, format!("执行设备切换失败：{err}")));
    }
    let session = payload
        .get("session")
        .and_then(Value::as_str)
        .unwrap_or("main");
    let target = payload
        .get("targetDevice")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let acps: Vec<String> = payload
        .get("availableAcpAgents")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|a| a.get("available").and_then(Value::as_bool) == Some(true))
                .filter_map(|a| a.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let label = target.as_deref().unwrap_or("服务器").to_owned();
    let suffix = if acps.is_empty() {
        "（仅 API）".to_owned()
    } else {
        format!("（可用 ACP：{}）", acps.join(", "))
    };
    Some((
        Some(target),
        format!("当前窗口 {session} 执行目标已切换为：{label}{suffix}"),
    ))
}

pub(crate) fn format_devices_response(value: &Value) -> Option<String> {
    let message = value.get("message")?;
    if message.get("type").and_then(Value::as_str) != Some("fetch_devices_response") {
        return None;
    }
    let payload = message.get("payload")?;
    let devices = payload.get("devices").and_then(Value::as_array)?;
    if devices.is_empty() {
        return Some("暂无已注册设备（用法：/device server | /device local | /device <id>）".into());
    }
    let mut lines = vec!["已注册设备（用法：/device server | /device local | /device <id>）：".to_owned()];
    for dev in devices {
        let id = dev.get("id").and_then(Value::as_str).unwrap_or("?");
        let name = dev.get("name").and_then(Value::as_str).unwrap_or(id);
        let online = dev.get("online").and_then(Value::as_bool).unwrap_or(false);
        let hands = dev.get("hands").and_then(Value::as_bool).unwrap_or(false);
        let ws = dev.get("workspace").and_then(Value::as_str).unwrap_or("");
        let acps: Vec<&str> = dev
            .get("acp_agents")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter(|a| a.get("available").and_then(Value::as_bool) == Some(true))
                    .filter_map(|a| a.get("id").and_then(Value::as_str))
                    .collect()
            })
            .unwrap_or_default();
        let status = if online { "在线" } else { "离线" };
        let mut caps = Vec::new();
        if hands {
            caps.push("Hands".to_owned());
        }
        if !acps.is_empty() {
            caps.push(format!("ACP:{}", acps.join(",")));
        }
        let caps_text = if caps.is_empty() {
            String::new()
        } else {
            format!(" [{}]", caps.join(" · "))
        };
        let ws_text = if ws.is_empty() {
            String::new()
        } else {
            format!(" ({ws})")
        };
        lines.push(format!("  - {name} ({id}) {status}{caps_text}{ws_text}"));
    }
    Some(lines.join("\n"))
}

async fn choose_agent(
    socket: &mut Socket,
    workspace: Option<&Path>,
    buffered: &mut VecDeque<Value>,
) -> Result<String, String> {
    let agents = fetch_agents(socket, workspace, buffered).await?;
    if agents.is_empty() {
        return Err("没有智能体".into());
    }
    print_agents(&agents);
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    ask_agent(&mut lines, &agents)
        .await?
        .ok_or_else(|| "没有选人".into())
}

async fn ask_agent(
    lines: &mut tokio::io::Lines<BufReader<tokio::io::Stdin>>,
    agents: &[(String, String, String)],
) -> Result<Option<String>, String> {
    print!("选一个编号或 id：");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let Some(input) = lines
        .next_line()
        .await
        .map_err(|error| format!("没有读到输入：{error}"))?
    else {
        return Ok(None);
    };
    let text = input.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if let Ok(number) = text.parse::<usize>() {
        if let Some(agent) = agents.get(number.wrapping_sub(1)) {
            return Ok(Some(agent.0.clone()));
        }
    }
    if let Some(agent) = agents.iter().find(|agent| agent.0 == text) {
        return Ok(Some(agent.0.clone()));
    }
    Err(format!("没有这个人：{text}"))
}

fn print_agents(agents: &[(String, String, String)]) {
    for (index, (id, name, status)) in agents.iter().enumerate() {
        let label = if name.is_empty() || name == id {
            id
        } else {
            name
        };
        println!("{:>2}  {label}  {status}  {id}", index + 1);
    }
}

async fn fetch_agents(
    socket: &mut Socket,
    workspace: Option<&Path>,
    buffered: &mut VecDeque<Value>,
) -> Result<Vec<(String, String, String)>, String> {
    send_frame(
        socket,
        json!({
            "type": "fetch_agents_request",
            "requestId": "agents",
        }),
    )
    .await?;
    loop {
        let value = next_frame(socket, workspace, buffered).await?;
        let Some(message) = value.get("message") else {
            continue;
        };
        if message.get("type").and_then(Value::as_str) != Some("fetch_agents_response") {
            continue;
        }
        let payload = message.get("payload").cloned().unwrap_or(Value::Null);
        if let Some(error) = payload.get("error").and_then(Value::as_str) {
            if !error.is_empty() {
                return Err(error.to_owned());
            }
        }
        let entries = payload
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        return Ok(entries
            .iter()
            .filter_map(|entry| {
                let id = entry.get("id")?.as_str()?.to_owned();
                let name = entry
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let status = entry
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                Some((id, name, status))
            })
            .collect());
    }
}

pub(crate) async fn send_frame(socket: &mut Socket, message: Value) -> Result<(), String> {
    let frame = json!({"type": "session", "message": message});
    socket
        .send(Message::Text(frame.to_string()))
        .await
        .map_err(|error| format!("发送失败：{error}"))
}

fn rejected_reason(value: &Value) -> Option<String> {
    if value.get("type").and_then(Value::as_str) != Some("hello.rejected") {
        return None;
    }
    Some(
        value
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("连接被拒绝")
            .to_owned(),
    )
}

async fn take_side(
    socket: &mut Socket,
    workspace: Option<&Path>,
    incoming: Result<Message, tokio_tungstenite::tungstenite::Error>,
    buffered: &mut VecDeque<Value>,
) -> Result<(), String> {
    let incoming = incoming.map_err(|error| format!("读回复失败：{error}"))?;
    let Message::Text(text) = incoming else {
        return Ok(());
    };
    let value: Value =
        serde_json::from_str(&text).map_err(|error| format!("回复不是 JSON：{error}"))?;
    if let Some(reason) = rejected_reason(&value) {
        return Err(reason);
    }
    if let Some(workspace) = workspace {
        if answer_device_command(socket, workspace, &value).await? {
            return Ok(());
        }
    }
    if value.get("type").and_then(Value::as_str) == Some("session") {
        buffered.push_back(value);
    }
    Ok(())
}

async fn next_frame(
    socket: &mut Socket,
    workspace: Option<&Path>,
    buffered: &mut VecDeque<Value>,
) -> Result<Value, String> {
    if let Some(value) = buffered.pop_front() {
        return Ok(value);
    }
    while let Some(incoming) = socket.next().await {
        let incoming = incoming.map_err(|error| format!("读回复失败：{error}"))?;
        let Message::Text(text) = incoming else {
            continue;
        };
        let value: Value =
            serde_json::from_str(&text).map_err(|error| format!("回复不是 JSON：{error}"))?;
        if let Some(reason) = rejected_reason(&value) {
            return Err(reason);
        }
        if let Some(workspace) = workspace {
            if answer_device_command(socket, workspace, &value).await? {
                continue;
            }
        }
        if value.get("type").and_then(Value::as_str) == Some("session") {
            return Ok(value);
        }
    }
    Err("连接中途断开".into())
}

pub(crate) fn session_frame(text: &str) -> Result<Option<Value>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("回复不是 JSON：{error}"))?;
    if value.get("type").and_then(Value::as_str) == Some("hello.rejected") {
        let reason = value
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("连接被拒绝");
        return Err(reason.to_owned());
    }
    if value.get("type").and_then(Value::as_str) == Some("session") {
        return Ok(Some(value));
    }
    Ok(None)
}

pub(crate) type AgentEntry = (String, String, String);

pub(crate) fn agents_in(value: &Value) -> Option<Result<Vec<AgentEntry>, String>> {
    let message = value.get("message")?;
    if message.get("type").and_then(Value::as_str) != Some("fetch_agents_response") {
        return None;
    }
    let payload = message.get("payload").cloned().unwrap_or(Value::Null);
    if let Some(error) = payload.get("error").and_then(Value::as_str) {
        if !error.is_empty() {
            return Some(Err(error.to_owned()));
        }
    }
    let entries = payload
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Some(Ok(entries
        .iter()
        .filter_map(|entry| {
            let id = entry.get("id")?.as_str()?.to_owned();
            let raw_name = entry
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let device_name = entry
                .get("device_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let name = match device_name {
                Some(dev) if id != "intelligence-hub" && !raw_name.is_empty() => {
                    let suffix = format!(" - {dev}");
                    if raw_name.ends_with(&suffix) {
                        raw_name.to_owned()
                    } else {
                        format!("{raw_name}{suffix}")
                    }
                }
                _ => raw_name.to_owned(),
            };
            let status = entry
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            Some((id, name, status))
        })
        .collect()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepState {
    Running,
    Done,
    Failed,
}

pub(crate) enum TurnStep {
    Thinking {
        round: u64,
        text: String,
    },
    Tool {
        id: String,
        label: String,
        summary: Option<String>,
        state: StepState,
        arguments: Option<String>,
        diff: Option<DiffBlock>,
        output: Option<String>,
    },
    Compaction {
        text: String,
    },
    Notification {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ToolPresentation {
    pub(crate) label: String,
    pub(crate) summary: Option<String>,
    pub(crate) diff: Option<DiffBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiffBlock {
    pub(crate) path: String,
    pub(crate) additions: usize,
    pub(crate) deletions: usize,
    pub(crate) rows: Vec<DiffRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DiffRow {
    Delete(String),
    Add(String),
    Context(String),
    Hidden(String),
}

pub(crate) fn step_mark(state: StepState) -> &'static str {
    match state {
        StepState::Running => "○",
        StepState::Done => "✓",
        StepState::Failed => "✗",
    }
}

/// One visible step from the chat stream. Thinking fragments stay out of the
/// line client so a long thought does not print a row every few hundred milliseconds.
pub(crate) fn progress_line(agent: &str, value: &Value) -> Option<String> {
    match turn_step(agent, value)? {
        TurnStep::Thinking { text, .. } if text.is_empty() => Some("○ Thinking".into()),
        TurnStep::Thinking { .. } => None,
        TurnStep::Tool { label, state, .. } => Some(format!("{} {label}", step_mark(state))),
        TurnStep::Compaction { .. } | TurnStep::Notification { .. } => None,
    }
}

/// Check whether an `agent_stream` frame belongs to `session`.
///
/// When either the client's `session` or the frame's `payload.session` is
/// absent/empty, the frame is accepted so legacy/default stream frames flow.
pub(crate) fn stream_matches_session(session: Option<&str>, value: &Value) -> bool {
    let Some(expected) = session.filter(|s| !s.is_empty()) else {
        return true;
    };
    let found = value
        .get("message")
        .and_then(|m| m.get("payload"))
        .and_then(|p| p.get("session"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    match found {
        Some(actual) => actual == expected,
        None => true,
    }
}

/// Extract the active session id from a `turn_started` stream event for `agent`.
pub(crate) fn stream_started_session(agent: &str, value: &Value) -> Option<String> {
    let message = value.get("message")?;
    if message.get("type").and_then(Value::as_str) != Some("agent_stream") {
        return None;
    }
    let payload = message.get("payload")?;
    if payload.get("agentId").and_then(Value::as_str) != Some(agent) {
        return None;
    }
    let event = payload.get("event")?;
    if event.get("type").and_then(Value::as_str) != Some("turn_started") {
        return None;
    }
    event
        .get("session")
        .and_then(Value::as_str)
        .or_else(|| payload.get("session").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(crate) fn answer_delta(agent: &str, value: &Value) -> Option<(u64, String)> {
    let message = value.get("message")?;
    if message.get("type").and_then(Value::as_str) != Some("agent_stream") {
        return None;
    }
    let payload = message.get("payload")?;
    if payload.get("agentId").and_then(Value::as_str) != Some(agent) {
        return None;
    }
    let event = payload.get("event")?;
    if event.get("type").and_then(Value::as_str) != Some("answer_delta") {
        return None;
    }
    Some((
        event.get("round").and_then(Value::as_u64).unwrap_or(0),
        event
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    ))
}

pub(crate) fn turn_step(agent: &str, value: &Value) -> Option<TurnStep> {
    let message = value.get("message")?;
    if message.get("type").and_then(Value::as_str) != Some("agent_stream") {
        return None;
    }
    let payload = message.get("payload")?;
    if payload.get("agentId").and_then(Value::as_str) != Some(agent) {
        return None;
    }
    let event = payload.get("event")?;
    if event.get("type").and_then(Value::as_str) != Some("timeline") {
        return None;
    }
    let item = event.get("item")?;
    match item.get("type").and_then(Value::as_str)? {
        "reasoning" => Some(TurnStep::Thinking {
            round: item.get("round").and_then(Value::as_u64).unwrap_or(0),
            text: item
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        }),
        "tool_call" => {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            let detail = item.get("detail").and_then(Value::as_str).unwrap_or("");
            let state = match item.get("status").and_then(Value::as_str).unwrap_or("") {
                "running" => StepState::Running,
                "failed" => StepState::Failed,
                _ => StepState::Done,
            };
            let arguments = item.get("arguments").and_then(argument_text);
            let argument_value = item.get("arguments").and_then(argument_json);
            let presentation = tool_presentation(name, detail, argument_value.as_ref());
            let output = item
                .get("output")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_owned);
            let id = item
                .get("callId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{name}:{detail}"));
            Some(TurnStep::Tool {
                id,
                label: presentation.label,
                summary: presentation.summary,
                state,
                arguments,
                diff: presentation.diff,
                output,
            })
        }
        "compaction" => Some(TurnStep::Compaction {
            text: text_field(item),
        }),
        "notification" => Some(TurnStep::Notification {
            message: item
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        }),
        _ => None,
    }
}

pub(crate) enum HistoryItem {
    User {
        text: String,
        device: Option<String>,
        at: Option<String>,
    },
    Assistant {
        text: String,
        at: Option<String>,
    },
    Tool {
        id: String,
        label: String,
        summary: Option<String>,
        state: StepState,
        arguments: Option<String>,
        diff: Option<DiffBlock>,
        output: Option<String>,
        at: Option<String>,
    },
    Compaction {
        text: String,
        at: Option<String>,
    },
}

pub(crate) fn timeline_session(value: &Value) -> Option<String> {
    let message = value.get("message")?;
    if message.get("type").and_then(Value::as_str) != Some("fetch_agent_timeline_response") {
        return None;
    }
    message
        .get("payload")?
        .get("session")
        .and_then(Value::as_str)
        .filter(|session| !session.is_empty())
        .map(str::to_owned)
}

pub(crate) fn timeline_entries(
    value: &Value,
    agent: &str,
) -> Option<Result<Vec<HistoryItem>, String>> {
    let message = value.get("message")?;
    if message.get("type").and_then(Value::as_str) != Some("fetch_agent_timeline_response") {
        return None;
    }
    let payload = message.get("payload")?;
    if payload.get("agentId").and_then(Value::as_str) != Some(agent) {
        return None;
    }
    if let Some(error) = payload.get("error").and_then(Value::as_str) {
        if !error.is_empty() {
            return Some(Err(error.to_owned()));
        }
    }
    let entries = payload.get("entries")?.as_array()?;
    Some(Ok(entries
        .iter()
        .filter_map(|entry| {
            let kind = entry.get("type").and_then(Value::as_str)?;
            match kind {
                "user_message" => Some(HistoryItem::User {
                    text: text_field(entry),
                    device: entry
                        .get("device_name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned),
                    at: at_field(entry),
                }),
                "assistant_message" => Some(HistoryItem::Assistant {
                    text: text_field(entry),
                    at: at_field(entry),
                }),
                "tool_call" => {
                    let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
                    let detail = entry.get("detail").and_then(Value::as_str).unwrap_or("");
                    let state = match entry.get("status").and_then(Value::as_str).unwrap_or("") {
                        "failed" => StepState::Failed,
                        _ => StepState::Done,
                    };
                    let argument_value = entry.get("arguments").and_then(argument_json);
                    let presentation = tool_presentation(name, detail, argument_value.as_ref());
                    Some(HistoryItem::Tool {
                        id: entry
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("history")
                            .to_owned(),
                        label: presentation.label,
                        summary: presentation.summary,
                        state,
                        arguments: entry.get("arguments").and_then(argument_text),
                        diff: presentation.diff,
                        output: entry
                            .get("output")
                            .and_then(Value::as_str)
                            .filter(|text| !text.is_empty())
                            .map(str::to_owned),
                        at: at_field(entry),
                    })
                }
                "compaction" => Some(HistoryItem::Compaction {
                    text: text_field(entry),
                    at: at_field(entry),
                }),
                _ => None,
            }
        })
        .collect()))
}

fn at_field(value: &Value) -> Option<String> {
    value
        .get("at")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn text_field(value: &Value) -> String {
    value
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn argument_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) if text.trim().is_empty() => None,
        Value::String(text) => Some(text.clone()),
        other => serde_json::to_string(other)
            .ok()
            .filter(|text| !text.is_empty()),
    }
}

fn argument_json(value: &Value) -> Option<Value> {
    match value {
        Value::Null => None,
        Value::String(text) => serde_json::from_str(text).ok(),
        Value::Object(_) => Some(value.clone()),
        _ => None,
    }
}

fn tool_presentation(name: &str, detail: &str, arguments: Option<&Value>) -> ToolPresentation {
    let arguments = arguments.unwrap_or(&Value::Null);
    let mut summary = tool_summary(name, detail, arguments);
    let base_label = tool_label(name);
    // Some TUI hosts keep the command in the process title. For local shells that
    // title is the useful part; the output follows as an indented block.
    let label = if matches!(name, "bash" | "shell" | "system_terminal" | "system_run") {
        match summary.take() {
            Some(command) => format!("{base_label} {command}"),
            None => base_label,
        }
    } else {
        base_label
    };
    let diff = tool_diff(name, arguments);
    ToolPresentation {
        label,
        summary,
        diff,
    }
}

fn tool_summary(name: &str, detail: &str, arguments: &Value) -> Option<String> {
    if name == "system_run" && !detail.trim().is_empty() {
        return Some(detail.trim().to_owned());
    }
    let key = match name {
        "bash" | "shell" | "system_terminal" => "command",
        "search" | "system_search_files" => "pattern",
        _ => "path",
    };
    let value = arguments
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    value
        .map(str::to_owned)
        .or_else(|| (!detail.trim().is_empty()).then(|| detail.trim().to_owned()))
}

fn tool_label(name: &str) -> String {
    match name {
        "bash" => "Bash",
        "shell" | "system_terminal" => "Shell",
        "system_run" => "Run",
        "read" | "read_temp" | "system_read_file" | "system_read_temp" => "Read",
        "write" | "system_write_file" => "Write",
        "edit" | "system_edit_file" => "Edit",
        "list" | "system_list_files" => "List",
        "search" | "system_search_files" => "Search",
        "schedule" | "system_schedule" => "Schedule",
        "inbox" | "system_inbox" | "system_send_message" | "system_post_session" => "Message",
        "session_read" | "system_read_session" => "Sessions",
        "session_compress" | "system_compress_session" => "Compress",
        "window_clean" | "system_clean_window" | "system_list_records" | "system_apply_clean" => {
            "Clean"
        }
        "window_open" | "system_open_window" => "Open",
        "window_done" | "system_set_window" => "Done",
        "window_close" | "system_close_window" => "Close",
        "run_skill" => "SkillRun",
        "read_skill" => "Skill",
        "system_manage_context" => "Context",
        "system_agent_update" => "Agent",
        "" => "Tool",
        other => other,
    }
    .to_owned()
}

fn tool_diff(name: &str, arguments: &Value) -> Option<DiffBlock> {
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())?;
    let (old, new) = match name {
        "edit" | "system_edit_file" => (
            arguments
                .get("old_text")
                .or_else(|| arguments.get("oldText"))
                .or_else(|| arguments.get("old_string"))?
                .as_str()?,
            arguments
                .get("new_text")
                .or_else(|| arguments.get("newText"))
                .or_else(|| arguments.get("new_string"))?
                .as_str()?,
        ),
        "write" | "system_write_file" => ("", arguments.get("content")?.as_str()?),
        _ => return None,
    };
    Some(text_diff(path, old, new))
}

fn text_diff(path: &str, old: &str, new: &str) -> DiffBlock {
    let old_rows = split_diff_lines(old);
    let new_rows = split_diff_lines(new);
    let prefix = old_rows
        .iter()
        .zip(new_rows.iter())
        .take_while(|(old, new)| old == new)
        .count();
    let suffix = {
        let old_middle = old_rows.len() - prefix;
        let new_middle = new_rows.len() - prefix;
        old_middle.min(new_middle).min({
            let mut suffix = 0;
            while suffix < old_middle.min(new_middle)
                && old_rows[old_rows.len() - 1 - suffix] == new_rows[new_rows.len() - 1 - suffix]
            {
                suffix += 1;
            }
            suffix
        })
    };
    let old_middle_end = old_rows.len() - suffix;
    let new_middle_end = new_rows.len() - suffix;
    let deletions = old_middle_end - prefix;
    let additions = new_middle_end - prefix;
    let mut rows = old_rows[..prefix]
        .iter()
        .map(|text| DiffRow::Context(text.clone()))
        .collect::<Vec<_>>();
    rows.extend(
        old_rows[prefix..old_middle_end]
            .iter()
            .map(|text| DiffRow::Delete(text.clone())),
    );
    rows.extend(
        new_rows[prefix..new_middle_end]
            .iter()
            .map(|text| DiffRow::Add(text.clone())),
    );
    rows.extend(
        old_rows[old_middle_end..]
            .iter()
            .map(|text| DiffRow::Context(text.clone())),
    );
    const MAX_ROWS: usize = 80;
    if rows.len() > MAX_ROWS {
        let hidden = rows.len() - MAX_ROWS + 1;
        rows.truncate(MAX_ROWS - 1);
        rows.push(DiffRow::Hidden(format!("… {hidden} more lines")));
    }
    DiffBlock {
        path: path.to_owned(),
        additions,
        deletions,
        rows,
    }
}

fn split_diff_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.lines().map(str::to_owned).collect()
    }
}

pub(crate) fn device_path() -> Result<PathBuf, String> {
    let home = astmora_mesh::identity::resolve_astmora_home(None);
    Ok(astmora_mesh::identity::device_key_path(&home))
}

fn config_dir() -> Result<PathBuf, String> {
    if let Some(dir) = non_empty_env("XDG_CONFIG_HOME") {
        return Ok(PathBuf::from(dir).join("astmora"));
    }
    if let Some(dir) = non_empty_env("APPDATA") {
        return Ok(PathBuf::from(dir).join("astmora"));
    }
    let home = non_empty_env("HOME")
        .or_else(|| non_empty_env("USERPROFILE"))
        .ok_or("没有找到家目录，写不了设备身份")?;
    Ok(PathBuf::from(home).join(".config/astmora"))
}

fn non_empty_env(key: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(key).filter(|value| !value.is_empty())
}

pub(crate) fn ensure_device(path: &Path) -> Result<(String, String), String> {
    let identity = if !path.exists() && device_path().ok().is_some_and(|p| p == path) {
        astmora_mesh::identity::load_or_create(None)
    } else {
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        astmora_mesh::identity::load_or_create_at(dir)
    }
    .map_err(|e| format!("初始化设备身份失败：{e}"))?;
    Ok((identity.stable_device_id(), identity.name))
}

#[cfg(test)]
fn valid_id(id: &str) -> bool {
    (1..=80).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

pub(crate) fn host_label() -> String {
    let from_env = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default();
    let raw = if from_env.trim().is_empty() {
        fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default()
    } else {
        from_env
    };
    let name = raw.trim();
    if name.is_empty() || name.chars().any(char::is_control) || name.chars().count() > 40 {
        "命令行".to_owned()
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_flags_parse_as_a_successful_command() {
        for flag in ["-h", "--help", "help"] {
            assert_eq!(
                parse(["astmora", flag]).unwrap(),
                Command::Help,
                "{flag} should be a successful help request, not a parse error"
            );
        }
        assert!(HELP.contains("用法"));
        assert!(HELP.contains("astmora --version"));
    }

    #[test]
    fn a_saved_address_is_the_default_base() {
        assert_eq!(
            resolve_base(None, Some("http://192.168.1.110:8000/")),
            "http://192.168.1.110:8000"
        );
        assert_eq!(
            resolve_base(Some("http://10.0.0.8:8000"), Some("http://ignored")),
            "http://10.0.0.8:8000"
        );
        assert_eq!(resolve_base(Some("nope"), None), "http://127.0.0.1:8100");
    }

    #[test]
    fn astmora_with_no_args_opens_chat() {
        let command = parse(["astmora"]).unwrap();
        assert_eq!(
            command,
            Command::Chat {
                base: default_local_base(),
                mode: ConnectionMode::Local,
                host: None,
                home: None,
                agent: None,
                session: None,
                cwd: None,
                read_only: false,
            }
        );
        let command = parse(["/home/alex/.local/bin/astmora"]).unwrap();
        assert_eq!(command, parse(["astmora"]).unwrap());
    }

    #[test]
    fn unified_binary_parses_serve_gateway_web_and_slash_web() {
        assert_eq!(
            parse(["astmora", "serve", "--bind", "0.0.0.0:8000", "--web", "--web-port", "3000", "--web-local"]).unwrap(),
            Command::Serve {
                home: None,
                bind: Some("0.0.0.0:8000".into()),
                workspace: None,
                data_dir: None,
                web_override: Some(astmora_server::web_access::ServerWebAccessConfig {
                    enabled: true,
                    port: 3000,
                    allow_lan: false,
                    require_token: false,
                    access_token: String::new(),
                    session_ttl_secs: 0,
                }),
                quiet: false,
            }
        );
        assert_eq!(
            parse(["astmora", "daemon", "start", "--home", "/tmp/ah", "--bind", "127.0.0.1:8009"]).unwrap(),
            Command::Daemon {
                home: Some(PathBuf::from("/tmp/ah")),
                base: default_local_base(),
                action: DaemonAction::Start {
                    bind: Some("127.0.0.1:8009".into()),
                    workspace: None,
                    data_dir: None,
                    web_override: None,
                },
            }
        );
        assert_eq!(
            parse(["astmora", "pair", "revoke", "dev_123"]).unwrap(),
            Command::Pair {
                base: default_local_base(),
                action: PairAction::Revoke("dev_123".into()),
            }
        );
        assert_eq!(
            parse(["astmora", "host", "add", "http://10.0.0.4:8000", "--name", "home"]).unwrap(),
            Command::Host {
                home: None,
                base: default_local_base(),
                action: HostAction::Add {
                    target: "http://10.0.0.4:8000".into(),
                    name: Some("home".into()),
                },
            }
        );
        assert_eq!(
            parse(["astmora", "web", "on", "--port", "3005", "--local", "--token", "abc"]).unwrap(),
            Command::Web {
                base: default_local_base(),
                action: WebAction::On {
                    port: Some(3005),
                    allow_lan: Some(false),
                    require_token: Some(true),
                    access_token: Some("abc".into()),
                },
            }
        );
        assert_eq!(
            parse(["astmora", "web", "off"]).unwrap(),
            Command::Web {
                base: default_local_base(),
                action: WebAction::Off,
            }
        );
        assert!(matches!(chat_line("/web"), Some(Line::Web(WebAction::Status))));
        assert!(matches!(chat_line("/pair"), Some(Line::Pair)));
        assert!(matches!(chat_line("/host"), Some(Line::Host(None))));
        assert!(matches!(chat_line("/host home-server"), Some(Line::Host(Some(ref h))) if h == "home-server"));
        assert!(matches!(chat_line("/web off"), Some(Line::Web(WebAction::Off))));
        assert!(matches!(
            chat_line("/web on 3008 local"),
            Some(Line::Web(WebAction::On {
                port: Some(3008),
                allow_lan: Some(false),
                ..
            }))
        ));
    }

    #[test]
    fn send_uses_the_websocket_url() {
        assert_eq!(
            socket_url("http://127.0.0.1:8000/").unwrap(),
            "ws://127.0.0.1:8000/ws"
        );
        assert_eq!(
            socket_url("https://example.test").unwrap(),
            "wss://example.test/ws"
        );
    }

    #[test]
    fn send_prints_the_next_completed_turn() {
        let mut watch = ReplyWatch {
            agent: "hub".into(),
            accepted: false,
            started: false,
        };
        let accepted = serde_json::json!({
            "type": "session",
            "message": {
                "type": "send_agent_message_response",
                "payload": { "requestId": "send-1", "agentId": "hub", "accepted": true, "error": null }
            }
        });
        assert!(push_reply(&mut watch, &accepted).is_none());
        let started = serde_json::json!({
            "type": "session",
            "message": {
                "type": "agent_stream",
                "payload": {
                    "agentId": "hub",
                    "event": { "type": "turn_started", "session": "user:hub" }
                }
            }
        });
        assert!(push_reply(&mut watch, &started).is_none());
        let finished = serde_json::json!({
            "type": "session",
            "message": {
                "type": "agent_stream",
                "payload": {
                    "agentId": "hub",
                    "event": { "type": "turn_completed", "content": "你好" }
                }
            }
        });
        assert_eq!(push_reply(&mut watch, &finished).unwrap().unwrap(), "你好");
        assert!(push_reply(&mut watch, &serde_json::json!({"type": "hello.ok"})).is_none());
        assert!(push_reply(&mut watch, &serde_json::json!({"type": "devices"})).is_none());
    }

    #[test]
    fn answer_deltas_are_read_for_the_same_agent() {
        let frame = serde_json::json!({
            "type": "session",
            "message": {
                "type": "agent_stream",
                "payload": {
                    "agentId": "hub",
                    "event": { "type": "answer_delta", "round": 2, "text": "流式" }
                }
            }
        });
        assert_eq!(
            super::answer_delta("hub", &frame),
            Some((2, "流式".to_owned()))
        );
        assert_eq!(super::answer_delta("other", &frame), None);
    }

    #[test]
    fn the_cli_keeps_one_device_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device.json");
        let first = super::ensure_device(&path).unwrap();
        let second = super::ensure_device(&path).unwrap();
        assert_eq!(first.0, second.0);
        assert!(valid_id(&first.0));
        assert!(!first.1.is_empty());
    }

    #[test]
    fn send_reads_its_flags() {
        let command = parse([
            "astmora",
            "send",
            "--agent",
            "product-manager",
            "--message",
            "你好",
            "--base",
            "http://127.0.0.1:8000/",
        ])
        .unwrap();
        assert_eq!(
            command,
            Command::Send {
                base: "http://127.0.0.1:8000".into(),
                agent: "product-manager".into(),
                message: "你好".into(),
                session: None,
            }
        );
    }

    #[test]
    fn chat_and_shell_read_their_flags() {
        assert_eq!(
            parse([
                "astmora",
                "chat",
                "--agent",
                "hub",
                "--base",
                "http://127.0.0.1:9/"
            ])
            .unwrap(),
            Command::Chat {
                base: "http://127.0.0.1:9".into(),
                mode: ConnectionMode::Server,
                host: None,
                home: None,
                agent: Some("hub".into()),
                session: None,
                cwd: None,
                read_only: false,
            }
        );
        assert_eq!(
            parse(["astmora", "--local", "--cwd", "/tmp", "--read-only"]).unwrap(),
            Command::Chat {
                base: default_local_base(),
                mode: ConnectionMode::Local,
                host: None,
                home: None,
                agent: None,
                session: None,
                cwd: Some(PathBuf::from("/tmp")),
                read_only: true,
            }
        );
        assert_eq!(
            parse(["astmora", "node", "--base", "https://center.test/", "--cwd", "/work"]).unwrap(),
            Command::Node {
                home: None,
                base: "https://center.test".into(),
                cwd: Some(PathBuf::from("/work")),
                read_only: false,
                sandbox: false,
            }
        );
        assert_eq!(
            parse([
                "astmora",
                "join",
                "astmora://pair?v=1&id=dm_1",
                "--name",
                "host-a",
                "--sandbox",
            ])
            .unwrap(),
            Command::Join {
                home: None,
                target: Some("astmora://pair?v=1&id=dm_1".into()),
                name: Some("host-a".into()),
                cwd: None,
                read_only: false,
                sandbox: true,
            }
        );
        assert_eq!(
            parse(["astmora", "mode", "host"]).unwrap(),
            Command::Mode {
                home: None,
                mode: Some(ConnectionMode::Local),
            }
        );
        assert_eq!(
            parse(["astmora", "mode", "join"]).unwrap(),
            Command::Mode {
                home: None,
                mode: Some(ConnectionMode::Server),
            }
        );
        assert_eq!(
            parse(["astmora", "mode"]).unwrap(),
            Command::Mode {
                home: None,
                mode: None,
            }
        );
        assert_eq!(
            parse(["astmora", "shell", "--cwd", "/tmp"]).unwrap(),
            Command::Shell {
                cwd: Some(PathBuf::from("/tmp")),
            }
        );
        assert!(parse(["astmora", "hands"])
            .unwrap_err()
            .contains("未知命令"));
    }

    #[test]
    fn mesh_and_attach_subcommands_parse_cleanly() {
        assert_eq!(
            parse(["astmora", "mesh"]).unwrap(),
            Command::Mesh {
                home: None,
                base: default_local_base(),
                action: MeshAction::Status { json: false },
            }
        );
        assert_eq!(
            parse([
                "astmora",
                "mesh",
                "login",
                "alice",
                "--password",
                "secret123",
                "--hub",
                "https://hub.example.com",
                "--json"
            ])
            .unwrap(),
            Command::Mesh {
                home: None,
                base: default_local_base(),
                action: MeshAction::Login {
                    hub_url: Some("https://hub.example.com".into()),
                    handle: "alice".into(),
                    password: Some("secret123".into()),
                    device_name: None,
                    json: true,
                },
            }
        );
        assert_eq!(
            parse(["astmora", "mesh", "register", "bob", "-p", "pw"]).unwrap(),
            Command::Mesh {
                home: None,
                base: default_local_base(),
                action: MeshAction::Register {
                    hub_url: None,
                    handle: "bob".into(),
                    password: Some("pw".into()),
                    device_name: None,
                    json: false,
                },
            }
        );
        assert_eq!(
            parse(["astmora", "mesh", "nodes", "--json"]).unwrap(),
            Command::Mesh {
                home: None,
                base: default_local_base(),
                action: MeshAction::Nodes { json: true },
            }
        );
        assert_eq!(
            parse(["astmora", "mesh", "ping", "studio-mac"]).unwrap(),
            Command::Mesh {
                home: None,
                base: default_local_base(),
                action: MeshAction::Ping {
                    target: "studio-mac".into(),
                    json: false,
                },
            }
        );
        assert_eq!(
            parse(["astmora", "mesh", "pair", "--scope", "workbench,xfer", "--ttl", "180"]).unwrap(),
            Command::Mesh {
                home: None,
                base: default_local_base(),
                action: MeshAction::Pair(MeshPairAction::Create {
                    scopes: vec!["workbench".into(), "xfer".into()],
                    ttl_secs: Some(180),
                    same_owner: false,
                    json: false,
                }),
            }
        );
        assert_eq!(
            parse([
                "astmora",
                "mesh",
                "up",
                "--hub",
                "https://hub.example.com",
                "--device-name",
                "mac-mini",
                "--access-key",
                "k_123"
            ])
            .unwrap(),
            Command::Mesh {
                home: None,
                base: default_local_base(),
                action: MeshAction::Connect {
                    hub_url: Some("https://hub.example.com".into()),
                    device_name: Some("mac-mini".into()),
                    access_key: Some("k_123".into()),
                    json: false,
                },
            }
        );
        assert_eq!(
            parse(["astmora", "mesh", "pair", "--owner"]).unwrap(),
            Command::Mesh {
                home: None,
                base: default_local_base(),
                action: MeshAction::Pair(MeshPairAction::Create {
                    scopes: Vec::new(),
                    ttl_secs: None,
                    same_owner: true,
                    json: false,
                }),
            }
        );
        assert_eq!(
            parse([
                "astmora",
                "mesh",
                "pair",
                "redeem",
                "astmora://mesh-pair?hub=http://h&node=n&code=c"
            ])
            .unwrap(),
            Command::Mesh {
                home: None,
                base: default_local_base(),
                action: MeshAction::Pair(MeshPairAction::Redeem {
                    code_or_uri: "astmora://mesh-pair?hub=http://h&node=n&code=c".into(),
                    json: false,
                }),
            }
        );
        assert_eq!(
            parse(["astmora", "mesh", "grants", "revoke", "g_123"]).unwrap(),
            Command::Mesh {
                home: None,
                base: default_local_base(),
                action: MeshAction::Grants(MeshGrantsAction::Revoke("g_123".into())),
            }
        );
        assert_eq!(
            parse(["astmora", "mesh", "tunnel", "open", "studio-mac"]).unwrap(),
            Command::Mesh {
                home: None,
                base: default_local_base(),
                action: MeshAction::Tunnel(MeshTunnelAction::Open {
                    target: "studio-mac".into(),
                    json: false,
                }),
            }
        );
        assert_eq!(
            parse(["astmora", "attach", "--host", "studio-mac"]).unwrap(),
            parse(["astmora", "attach", "studio-mac"]).unwrap(),
        );
    }

    #[test]
    fn group_subcommands_parse_cleanly() {
        assert_eq!(
            parse(["astmora", "group", "ls", "--public", "--json"]).unwrap(),
            Command::Group {
                home: None,
                base: default_local_base(),
                action: GroupAction::List {
                    public: true,
                    json: true,
                },
            }
        );
        assert_eq!(
            parse([
                "astmora",
                "group",
                "create",
                "dev-crew",
                "--topic",
                "Cross device agents",
                "--public"
            ])
            .unwrap(),
            Command::Group {
                home: None,
                base: default_local_base(),
                action: GroupAction::Create {
                    name: "dev-crew".into(),
                    topic: Some("Cross device agents".into()),
                    public: true,
                    json: false,
                },
            }
        );
        assert_eq!(
            parse(["astmora", "group", "join", "grp_1", "-m", "hi team"]).unwrap(),
            Command::Group {
                home: None,
                base: default_local_base(),
                action: GroupAction::Join {
                    group_id: "grp_1".into(),
                    message: "hi team".into(),
                    json: false,
                },
            }
        );
        assert_eq!(
            parse([
                "astmora",
                "group",
                "approve",
                "grp_1",
                "req_2",
                "--role",
                "admin"
            ])
            .unwrap(),
            Command::Group {
                home: None,
                base: default_local_base(),
                action: GroupAction::Approve {
                    group_id: "grp_1".into(),
                    request_id: "req_2".into(),
                    role: Some("admin".into()),
                    json: false,
                },
            }
        );
        assert_eq!(
            parse([
                "astmora",
                "group",
                "post",
                "grp_1",
                "please check",
                "--mention",
                "nodeA,nodeB"
            ])
            .unwrap(),
            Command::Group {
                home: None,
                base: default_local_base(),
                action: GroupAction::Post {
                    group_id: "grp_1".into(),
                    body: "please check".into(),
                    mentions: vec!["nodeA".into(), "nodeB".into()],
                    json: false,
                },
            }
        );
        assert_eq!(
            parse([
                "astmora",
                "group",
                "task-create",
                "grp_1",
                "Scan logs",
                "--cap",
                "gpu",
                "--target",
                "nodeB"
            ])
            .unwrap(),
            Command::Group {
                home: None,
                base: default_local_base(),
                action: GroupAction::TaskCreate {
                    group_id: "grp_1".into(),
                    title: "Scan logs".into(),
                    description: None,
                    capability: Some("gpu".into()),
                    target_node_id: Some("nodeB".into()),
                    json: false,
                },
            }
        );
        assert_eq!(
            parse([
                "astmora",
                "group",
                "task-claim",
                "grp_1",
                "tsk_1",
                "--lease",
                "120"
            ])
            .unwrap(),
            Command::Group {
                home: None,
                base: default_local_base(),
                action: GroupAction::TaskClaim {
                    group_id: "grp_1".into(),
                    task_id: "tsk_1".into(),
                    lease_secs: Some(120),
                    json: false,
                },
            }
        );
        assert_eq!(
            parse([
                "astmora",
                "group",
                "task-submit",
                "grp_1",
                "tsk_1",
                "All clean",
                "--artifact",
                "/tmp/out.txt"
            ])
            .unwrap(),
            Command::Group {
                home: None,
                base: default_local_base(),
                action: GroupAction::TaskSubmit {
                    group_id: "grp_1".into(),
                    task_id: "tsk_1".into(),
                    summary: "All clean".into(),
                    artifact_path: Some(PathBuf::from("/tmp/out.txt")),
                    json: false,
                },
            }
        );
        assert_eq!(
            parse([
                "astmora",
                "group",
                "task-review",
                "grp_1",
                "tsk_1",
                "accept",
                "--note",
                "LGTM"
            ])
            .unwrap(),
            Command::Group {
                home: None,
                base: default_local_base(),
                action: GroupAction::TaskReview {
                    group_id: "grp_1".into(),
                    task_id: "tsk_1".into(),
                    accept: true,
                    note: Some("LGTM".into()),
                    json: false,
                },
            }
        );
    }

    #[test]
    fn slash_lines_stay_on_the_client() {
        assert!(chat_line("  ").is_none());
        assert!(matches!(chat_line("/agent"), Some(Line::Agents)));
        assert!(matches!(chat_line("/agents"), Some(Line::Agents)));
        assert!(matches!(chat_line("/quit"), Some(Line::Quit)));
        assert!(matches!(chat_line("/sh"), Some(Line::Shell)));
        assert!(matches!(chat_line("/stop"), Some(Line::Stop)));
        assert!(matches!(chat_line("在吗"), Some(Line::Say(text)) if text == "在吗"));
        assert!(matches!(chat_line("//sh"), Some(Line::Say(text)) if text == "/sh"));
    }

    #[test]
    fn a_running_tool_on_this_agent_is_a_progress_line() {
        let frame = serde_json::json!({
            "type": "session",
            "message": {
                "type": "agent_stream",
                "payload": {
                    "agentId": "hub",
                    "event": {
                        "type": "timeline",
                        "item": { "type": "tool_call", "status": "running", "name": "system_terminal" }
                    }
                }
            }
        });
        assert_eq!(progress_line("hub", &frame).as_deref(), Some("○ Shell"));
        assert!(progress_line("other", &frame).is_none());
        let done = serde_json::json!({
            "type": "session",
            "message": {
                "type": "agent_stream",
                "payload": {
                    "agentId": "hub",
                    "event": {
                        "type": "timeline",
                        "item": {
                            "type": "tool_call",
                            "status": "completed",
                            "callId": "c1",
                            "name": "system_run",
                            "detail": "读取 a.txt"
                        }
                    }
                }
            }
        });
        assert_eq!(
            progress_line("hub", &done).as_deref(),
            Some("✓ Run 读取 a.txt")
        );
        let thinking = serde_json::json!({
            "type": "session",
            "message": {
                "type": "agent_stream",
                "payload": {
                    "agentId": "hub",
                    "event": {
                        "type": "timeline",
                        "item": { "type": "reasoning", "round": 1 }
                    }
                }
            }
        });
        assert_eq!(
            progress_line("hub", &thinking).as_deref(),
            Some("○ Thinking")
        );
    }

    #[test]
    fn a_shell_title_carries_the_command() {
        let frame = serde_json::json!({
            "type": "session",
            "message": {
                "type": "agent_stream",
                "payload": {
                    "agentId": "hub",
                    "event": {
                        "type": "timeline",
                        "item": {
                            "type": "tool_call",
                            "status": "running",
                            "callId": "sh-1",
                            "name": "system_terminal",
                            "arguments": { "command": "cargo test" }
                        }
                    }
                }
            }
        });
        let Some(TurnStep::Tool {
            label,
            summary,
            arguments,
            ..
        }) = turn_step("hub", &frame)
        else {
            panic!("expected a shell step");
        };
        assert_eq!(label, "Shell cargo test");
        assert_eq!(summary, None);
        assert!(arguments.is_some());
    }

    #[test]
    fn file_edit_presents_english_title_path_summary_and_diff() {
        let frame = serde_json::json!({
            "type": "session",
            "message": {
                "type": "agent_stream",
                "payload": {
                    "agentId": "hub",
                    "event": {
                        "type": "timeline",
                        "item": {
                            "type": "tool_call",
                            "status": "completed",
                            "callId": "edit-1",
                            "name": "system_edit_file",
                            "arguments": {
                                "path": "docs/a.md",
                                "old_string": "old line\nkept line",
                                "new_string": "new line\nkept line"
                            }
                        }
                    }
                }
            }
        });
        let Some(TurnStep::Tool {
            label,
            summary,
            diff,
            ..
        }) = turn_step("hub", &frame)
        else {
            panic!("expected a tool step");
        };
        assert_eq!(label, "Edit");
        assert_eq!(summary.as_deref(), Some("docs/a.md"));
        let diff = diff.expect("edit carries a diff");
        assert_eq!(diff.path, "docs/a.md");
        assert_eq!(diff.additions, 1);
        assert_eq!(diff.deletions, 1);
        assert_eq!(
            diff.rows,
            vec![
                DiffRow::Delete("old line".into()),
                DiffRow::Add("new line".into()),
                DiffRow::Context("kept line".into()),
            ]
        );
    }

    #[test]
    fn extended_slash_commands_parse_cleanly() {
        assert!(matches!(chat_line("/clear"), Some(Line::Clear)));
        assert!(matches!(chat_line("/reload"), Some(Line::Reload)));
        assert!(matches!(chat_line("/expand"), Some(Line::Expand)));
        assert!(matches!(chat_line("/sidebar"), Some(Line::Sidebar)));
        assert!(matches!(chat_line("/mouse"), Some(Line::Mouse)));
        assert!(matches!(chat_line("/palette"), Some(Line::Palette)));
        assert!(matches!(
            chat_line("/copy"),
            Some(Line::Copy { code_only: false })
        ));
        assert!(matches!(
            chat_line("/copy code"),
            Some(Line::Copy { code_only: true })
        ));
        assert!(matches!(chat_line("/session"), Some(Line::Session(None))));
        assert!(matches!(
            chat_line("/session work:1"),
            Some(Line::Session(Some(s))) if s == "work:1"
        ));
        assert!(matches!(
            chat_line("/agent hub"),
            Some(Line::SwitchAgent(id)) if id == "hub"
        ));
    }

    #[test]
    fn session_stream_filtering_and_started_session_work() {
        let frame = serde_json::json!({
            "type": "session",
            "message": {
                "type": "agent_stream",
                "payload": {
                    "agentId": "hub",
                    "session": "user:hub",
                    "event": { "type": "turn_started", "session": "user:hub" }
                }
            }
        });
        assert!(stream_matches_session(None, &frame));
        assert!(stream_matches_session(Some("user:hub"), &frame));
        assert!(!stream_matches_session(Some("other:session"), &frame));
        assert_eq!(
            stream_started_session("hub", &frame).as_deref(),
            Some("user:hub")
        );
        assert_eq!(stream_started_session("other", &frame), None);
    }

    #[test]
    fn agents_in_appends_device_name_without_duplicating() {
        let frame = serde_json::json!({
            "type": "session",
            "message": {
                "type": "fetch_agents_response",
                "payload": {
                    "entries": [
                        { "id": "intelligence-hub", "name": "智能中枢", "status": "idle", "device_name": "home-server" },
                        { "id": "software-lead", "name": "软件项目负责人", "status": "idle", "device_name": "WORK-M" },
                        { "id": "coder-b", "name": "程序员 - WORK-M", "status": "idle", "device_name": "WORK-M" },
                        { "id": "local-specialist", "name": "本地专家", "status": "idle" }
                    ]
                }
            }
        });
        let entries = agents_in(&frame).unwrap().unwrap();
        assert_eq!(
            entries,
            vec![
                ("intelligence-hub".into(), "智能中枢".into(), "idle".into()),
                ("software-lead".into(), "软件项目负责人 - WORK-M".into(), "idle".into()),
                ("coder-b".into(), "程序员 - WORK-M".into(), "idle".into()),
                ("local-specialist".into(), "本地专家".into(), "idle".into()),
            ]
        );
    }
}
