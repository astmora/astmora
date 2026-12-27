use std::{
    fs::{self, OpenOptions},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use astmora_server::{
    daemon::DaemonInfoView,
    launcher::resolve_astmora_home,
    web_access::{ServerWebAccessConfig, ServerWebAccessView},
};

use crate::cli::{DaemonAction, HostAction, PairAction};
use crate::hosts;

pub fn resolve_home(explicit: Option<&Path>) -> PathBuf {
    resolve_astmora_home(explicit)
}

fn pid_file(home: &Path) -> PathBuf {
    home.join("daemon.pid")
}

fn log_file(home: &Path) -> PathBuf {
    home.join("daemon.log")
}

fn daemon_json_file(home: &Path) -> PathBuf {
    home.join("daemon.json")
}

#[cfg(target_os = "linux")]
fn is_systemd_service_active() -> bool {
    Command::new("systemctl")
        .args(["--user", "is-active", "--quiet", "astmora-server.service"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(not(target_os = "linux"))]
fn is_systemd_service_active() -> bool {
    false
}

#[cfg(any(test, target_os = "macos"))]
const MACOS_LAUNCHD_LABEL: &str = "ai.astmora.daemon";

#[cfg(target_os = "macos")]
fn macos_launchd_domain() -> String {
    let uid = unsafe { libc::geteuid() };
    format!("gui/{uid}")
}

#[cfg(target_os = "macos")]
fn macos_launchd_plist_path() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("无法定位用户 HOME 目录")?;
    Ok(home
        .join("Library/LaunchAgents")
        .join(format!("{MACOS_LAUNCHD_LABEL}.plist")))
}

#[cfg(target_os = "macos")]
fn is_launchd_service_active() -> bool {
    let target = format!("{}/{MACOS_LAUNCHD_LABEL}", macos_launchd_domain());
    Command::new("launchctl")
        .args(["print", &target])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn is_launchd_service_active() -> bool {
    false
}

#[cfg(any(test, target_os = "macos"))]
fn xml_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(any(test, target_os = "macos"))]
fn render_launchd_plist(
    exe: &Path,
    home: &Path,
    bind: Option<&str>,
    workdir: &Path,
    log_path: &Path,
) -> String {
    let mut args = vec![
        exe.display().to_string(),
        "serve".to_owned(),
        "--home".to_owned(),
        home.display().to_string(),
    ];
    if let Some(b) = bind.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--bind".to_owned());
        args.push(b.to_owned());
    }
    let args_xml = args
        .iter()
        .map(|a| format!("        <string>{}</string>", xml_escape(a)))
        .collect::<Vec<_>>()
        .join("\n");
    let wd_xml = xml_escape(&workdir.display().to_string());
    let log_xml = xml_escape(&log_path.display().to_string());
    format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
            "<plist version=\"1.0\">\n",
            "<dict>\n",
            "    <key>Label</key>\n",
            "    <string>{label}</string>\n",
            "    <key>ProgramArguments</key>\n",
            "    <array>\n",
            "{args_xml}\n",
            "    </array>\n",
            "    <key>WorkingDirectory</key>\n",
            "    <string>{wd_xml}</string>\n",
            "    <key>RunAtLoad</key>\n",
            "    <true/>\n",
            "    <key>KeepAlive</key>\n",
            "    <dict>\n",
            "        <key>SuccessfulExit</key>\n",
            "        <false/>\n",
            "    </dict>\n",
            "    <key>ProcessType</key>\n",
            "    <string>Interactive</string>\n",
            "    <key>StandardOutPath</key>\n",
            "    <string>{log_xml}</string>\n",
            "    <key>StandardErrorPath</key>\n",
            "    <string>{log_xml}</string>\n",
            "</dict>\n",
            "</plist>\n",
        ),
        label = MACOS_LAUNCHD_LABEL,
        args_xml = args_xml,
        wd_xml = wd_xml,
        log_xml = log_xml,
    )
}

fn read_pid(home: &Path) -> Option<u32> {
    let raw = fs::read_to_string(pid_file(home)).ok()?;
    raw.trim().parse::<u32>().ok().filter(|&p| p > 0)
}

#[cfg(unix)]
fn is_pid_alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
        .unwrap_or(false)
}

#[cfg(not(any(unix, windows)))]
fn is_pid_alive(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
fn kill_pid(pid: u32) -> Result<(), String> {
    let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    if rc != 0 {
        return Err(format!("向 PID {pid} 发送停止信号失败"));
    }
    for _ in 0..25 {
        if !is_pid_alive(pid) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
    Ok(())
}

#[cfg(windows)]
fn kill_pid(pid: u32) -> Result<(), String> {
    let status = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .status()
        .map_err(|e| format!("执行 taskkill 失败：{e}"))?;
    if !status.success() {
        return Err(format!("停止 PID {pid} 失败"));
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn kill_pid(_pid: u32) -> Result<(), String> {
    Err("当前系统不支持停止进程".into())
}

fn host_port_from_bind(bind: &str) -> String {
    let clean = bind.trim();
    if let Some(rest) = clean.strip_prefix("0.0.0.0:") {
        format!("127.0.0.1:{rest}")
    } else if let Some(rest) = clean.strip_prefix("[::]:") {
        format!("127.0.0.1:{rest}")
    } else {
        clean.to_owned()
    }
}

fn default_bind_for_home(home: &Path) -> String {
    if let Ok(raw) = fs::read_to_string(daemon_json_file(home)) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(b) = val.get("bind").and_then(|v| v.as_str()) {
                let t = b.trim();
                if !t.is_empty() {
                    return t.to_owned();
                }
            }
        }
    }
    std::env::var("ASTMORA_NEXT_BIND")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "0.0.0.0:8000".to_owned())
}

pub async fn run_daemon(home: &Path, base: &str, action: DaemonAction) -> Result<(), String> {
    match action {
        DaemonAction::Run {
            bind,
            workspace,
            data_dir,
            web_override,
            quiet,
        } => {
            astmora_server::run_server(astmora_server::ServerOptions {
                home: Some(home.to_path_buf()),
                bind,
                workspace_root: workspace,
                data_dir,
                db_path: None,
                web_access_override: web_override,
                quiet_logs: quiet,
            })
            .await
        }
        DaemonAction::Start {
            bind,
            workspace,
            data_dir,
            web_override,
        } => daemon_start(home, bind, workspace, data_dir, web_override).await,
        DaemonAction::Stop => daemon_stop(home),
        DaemonAction::Restart => {
            if is_systemd_service_active() {
                #[cfg(target_os = "linux")]
                {
                    let status = Command::new("systemctl")
                        .args(["--user", "restart", "astmora-server.service"])
                        .status()
                        .map_err(|e| format!("重启 systemd 服务失败：{e}"))?;
                    if !status.success() {
                        return Err("systemctl --user restart astmora-server.service 失败".into());
                    }
                    println!("已重启 astmora-server.service");
                    return Ok(());
                }
            }
            if is_launchd_service_active() {
                #[cfg(target_os = "macos")]
                {
                    let target = format!("{}/{MACOS_LAUNCHD_LABEL}", macos_launchd_domain());
                    let status = Command::new("launchctl")
                        .args(["kickstart", "-k", &target])
                        .status()
                        .map_err(|e| format!("重启 launchd 服务失败：{e}"))?;
                    if status.success() {
                        println!("已重启 launchd 服务 {MACOS_LAUNCHD_LABEL}");
                        return Ok(());
                    }
                }
            }
            let _ = daemon_stop(home);
            daemon_start(home, None, None, None, None).await
        }
        DaemonAction::Status { json } => daemon_status(home, base, json).await,
        DaemonAction::Logs { lines } => daemon_logs(home, lines),
        DaemonAction::Install { bind, workspace } => daemon_install(home, bind, workspace),
        DaemonAction::Uninstall => daemon_uninstall(),
    }
}

async fn daemon_start(
    home: &Path,
    bind: Option<String>,
    workspace: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    web_override: Option<ServerWebAccessConfig>,
) -> Result<(), String> {
    fs::create_dir_all(home).map_err(|e| format!("创建目录 {} 失败：{e}", home.display()))?;
    let eff_bind = bind
        .clone()
        .unwrap_or_else(|| default_bind_for_home(home));
    let connect_target = host_port_from_bind(&eff_bind);

    if tokio::net::TcpStream::connect(&connect_target).await.is_ok() {
        println!("Astmora Daemon 已在运行（{connect_target}）");
        return Ok(());
    }

    if is_systemd_service_active() && bind.is_none() && workspace.is_none() && data_dir.is_none() {
        #[cfg(target_os = "linux")]
        {
            let _ = Command::new("systemctl")
                .args(["--user", "start", "astmora-server.service"])
                .status();
            for _ in 0..25 {
                tokio::time::sleep(Duration::from_millis(200)).await;
                if tokio::net::TcpStream::connect(&connect_target).await.is_ok() {
                    println!("Astmora Daemon 已通过 systemd 启动（{connect_target}）");
                    return Ok(());
                }
            }
        }
    }

    let exe = std::env::current_exe().map_err(|e| format!("定位当前可执行文件失败：{e}"))?;
    let log_path = log_file(home);
    let stdout_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("打开日志文件 {} 失败：{e}", log_path.display()))?;
    let stderr_file = stdout_file
        .try_clone()
        .map_err(|e| format!("打开错误日志句柄失败：{e}"))?;

    let mut args = vec![
        "serve".to_owned(),
        "--home".to_owned(),
        home.display().to_string(),
        "--bind".to_owned(),
        eff_bind.clone(),
    ];
    if let Some(ws) = workspace {
        args.push("--workspace".to_owned());
        args.push(ws.display().to_string());
    }
    if let Some(dd) = data_dir {
        args.push("--data-dir".to_owned());
        args.push(dd.display().to_string());
    }
    if let Some(ref web) = web_override {
        if web.enabled {
            args.push("--web".to_owned());
            args.push("--web-port".to_owned());
            args.push(web.port.to_string());
            if web.allow_lan {
                args.push("--web-lan".to_owned());
            } else {
                args.push("--web-local".to_owned());
            }
            if web.require_token && !web.access_token.is_empty() {
                args.push("--web-token".to_owned());
                args.push(web.access_token.clone());
            }
        } else {
            args.push("--no-web".to_owned());
        }
    }

    let mut cmd = Command::new(&exe);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }

    let child = cmd
        .spawn()
        .map_err(|e| format!("启动后台 Daemon 失败：{e}"))?;
    let pid = child.id();
    let _ = fs::write(pid_file(home), format!("{pid}\n"));

    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if tokio::net::TcpStream::connect(&connect_target).await.is_ok() {
            println!(
                "Astmora Daemon 已启动 (PID {pid})\n  监听：{eff_bind}\n  数据目录：{}\n  日志：{}",
                home.display(),
                log_path.display()
            );
            return Ok(());
        }
    }

    Err(format!(
        "后台 Daemon 已拉起 (PID {pid})，但等待 {connect_target} 就绪超时；请检查日志：{}",
        log_path.display()
    ))
}

fn daemon_stop(home: &Path) -> Result<(), String> {
    if is_systemd_service_active() {
        #[cfg(target_os = "linux")]
        {
            let status = Command::new("systemctl")
                .args(["--user", "stop", "astmora-server.service"])
                .status()
                .map_err(|e| format!("停止 systemd 服务失败：{e}"))?;
            if status.success() {
                let _ = fs::remove_file(pid_file(home));
                println!("已停止 astmora-server.service");
                return Ok(());
            }
        }
    }
    if is_launchd_service_active() {
        #[cfg(target_os = "macos")]
        {
            let target = format!("{}/{MACOS_LAUNCHD_LABEL}", macos_launchd_domain());
            let status = Command::new("launchctl")
                .args(["bootout", &target])
                .status()
                .map_err(|e| format!("停止 launchd 服务失败：{e}"))?;
            if status.success() {
                let _ = fs::remove_file(pid_file(home));
                println!("已停止 launchd 服务 {MACOS_LAUNCHD_LABEL}");
                return Ok(());
            }
        }
    }

    let Some(pid) = read_pid(home) else {
        println!("未找到运行中的本地 Daemon (无 pidfile)");
        return Ok(());
    };
    if is_pid_alive(pid) {
        kill_pid(pid)?;
        println!("已停止 Astmora Daemon (PID {pid})");
    } else {
        println!("Daemon 进程 (PID {pid}) 已不在运行，清理残留 pidfile");
    }
    let _ = fs::remove_file(pid_file(home));
    Ok(())
}

async fn daemon_status(home: &Path, base: &str, json_out: bool) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))?;
    let clean = base.trim().trim_end_matches('/');

    let pid = read_pid(home).filter(|&p| is_pid_alive(p));
    let systemd = is_systemd_service_active();
    let launchd = is_launchd_service_active();

    let info_res = client.get(format!("{clean}/api/daemon/info")).send().await;
    let info: Option<DaemonInfoView> = match info_res {
        Ok(resp) if resp.status().is_success() => resp.json().await.ok(),
        _ => None,
    };
    let web: Option<ServerWebAccessView> = match client
        .get(format!("{clean}/api/web-access"))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => resp.json().await.ok(),
        _ => None,
    };

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "home": home.display().to_string(),
                "running": info.is_some(),
                "pid": pid,
                "systemd_active": systemd,
                "launchd_active": launchd,
                "daemon": info,
                "web_access": web,
            }))
            .unwrap_or_default()
        );
        return Ok(());
    }

    let Some(info) = info else {
        println!(
            "Astmora Daemon：未运行（探测地址 {clean}）\n  Home：{}\n  启动：`astmora daemon start` 或直接运行 `astmora`",
            home.display()
        );
        return Ok(());
    };

    let service_label = if systemd {
        "systemd:active"
    } else if launchd {
        "launchd:active"
    } else {
        "manual"
    };
    println!(
        "Astmora Daemon：运行中\n  名称：{} ({})\n  版本：{} ({}/{})\n  监听：{}  PID：{}  服务管理：{}\n  工作区：{}",
        info.name,
        info.daemon_id,
        info.version,
        info.os,
        info.arch,
        info.bind_addr,
        pid.map(|p| p.to_string()).unwrap_or_else(|| "-".into()),
        service_label,
        info.workspace_root,
    );
    println!(
        "  可用 ACP：{}",
        if info.acp_agents.is_empty() {
            "无（使用内置 API 引擎）".into()
        } else {
            info.acp_agents.join(", ")
        }
    );
    println!("  候选连接地址：");
    for ep in &info.endpoints {
        println!("    - [{}] {}", ep.label, ep.url);
    }
    if let Some(w) = web {
        if w.running {
            println!("  Web 访问：已开启（{}）", w.urls.join(", "));
        } else {
            println!("  Web 访问：已关闭（`astmora web on` 可开启）");
        }
    }
    println!(
        "  跨网鉴权：{}  已配对设备：{} 台",
        if info.require_remote_auth {
            "强制设备 Token"
        } else {
            "开放（仅回环管控）"
        },
        info.paired_devices_count
    );
    Ok(())
}

fn daemon_logs(home: &Path, lines: usize) -> Result<(), String> {
    let path = log_file(home);
    if path.is_file() {
        let content = fs::read_to_string(&path)
            .map_err(|e| format!("读取日志 {} 失败：{e}", path.display()))?;
        let all: Vec<&str> = content.lines().collect();
        let start = all.len().saturating_sub(lines);
        for line in &all[start..] {
            println!("{line}");
        }
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    if is_systemd_service_active() {
        let status = Command::new("journalctl")
            .args([
                "--user",
                "-u",
                "astmora-server",
                "-n",
                &lines.to_string(),
                "--no-pager",
            ])
            .status()
            .map_err(|e| format!("读取 journalctl 日志失败：{e}"))?;
        if status.success() {
            return Ok(());
        }
    }
    println!("暂无日志文件：{}", path.display());
    Ok(())
}

#[cfg(target_os = "linux")]
fn daemon_install(home: &Path, bind: Option<String>, workspace: Option<PathBuf>) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("定位可执行文件失败：{e}"))?;
    let unit_dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or("无法定位 ~/.config 目录")?
        .join("systemd/user");
    fs::create_dir_all(&unit_dir).map_err(|e| format!("创建 systemd 目录失败：{e}"))?;
    let unit_path = unit_dir.join("astmora-server.service");

    let mut exec_parts = vec![exe.display().to_string(), "serve".to_owned()];
    exec_parts.push("--home".to_owned());
    exec_parts.push(home.display().to_string());
    if let Some(b) = bind {
        exec_parts.push("--bind".to_owned());
        exec_parts.push(b);
    }
    let workdir = workspace
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| home.to_path_buf()));

    let unit = format!(
        "[Unit]\nDescription=Astmora Daemon\nWants=network-online.target\nAfter=network-online.target\n\n[Service]\nType=simple\nWorkingDirectory={}\nExecStart={}\nRestart=always\nRestartSec=2\nTimeoutStopSec=30\n\n[Install]\nWantedBy=default.target\n",
        workdir.display(),
        exec_parts.join(" ")
    );
    fs::write(&unit_path, unit).map_err(|e| format!("写入 systemd 服务失败：{e}"))?;
    let reload = Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status();
    let enable = Command::new("systemctl")
        .args(["--user", "enable", "--now", "astmora-server.service"])
        .status();
    match (reload, enable) {
        (Ok(r), Ok(e)) if r.success() && e.success() => {
            println!("已安装并启动用户级开机服务：{}", unit_path.display());
            Ok(())
        }
        _ => {
            println!(
                "已写入服务文件 {}，但当前环境未启用 systemd --user；可直接运行 `astmora daemon start`。",
                unit_path.display()
            );
            Ok(())
        }
    }
}

#[cfg(windows)]
fn daemon_install(home: &Path, bind: Option<String>, _workspace: Option<PathBuf>) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("定位可执行文件失败：{e}"))?;
    let bind_arg = bind
        .map(|b| format!(" --bind {b}"))
        .unwrap_or_default();
    let task_cmd = format!(
        "\"{}\" serve --home \"{}\"{} --quiet",
        exe.display(),
        home.display(),
        bind_arg
    );
    let status = Command::new("schtasks")
        .args([
            "/Create",
            "/F",
            "/SC",
            "ONLOGON",
            "/TN",
            "AstmoraDaemon",
            "/TR",
            &task_cmd,
        ])
        .status()
        .map_err(|e| format!("创建 Windows 计划任务失败：{e}"))?;
    if !status.success() {
        return Err("schtasks 创建开机自启任务失败".into());
    }
    println!("已注册 Windows 登录自启任务：AstmoraDaemon");
    Ok(())
}

#[cfg(target_os = "macos")]
fn daemon_install(home: &Path, bind: Option<String>, workspace: Option<PathBuf>) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("定位可执行文件失败：{e}"))?;
    let plist_path = macos_launchd_plist_path()?;
    if let Some(parent) = plist_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建 LaunchAgents 目录失败：{e}"))?;
    }
    fs::create_dir_all(home).map_err(|e| format!("创建目录 {} 失败：{e}", home.display()))?;
    let workdir = workspace
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| home.to_path_buf()));
    let log_path = log_file(home);
    let plist_xml = render_launchd_plist(&exe, home, bind.as_deref(), &workdir, &log_path);
    fs::write(&plist_path, plist_xml)
        .map_err(|e| format!("写入 LaunchAgent 配置 {} 失败：{e}", plist_path.display()))?;

    let domain = macos_launchd_domain();
    let service_target = format!("{domain}/{MACOS_LAUNCHD_LABEL}");
    let _ = Command::new("launchctl")
        .args(["bootout", &service_target])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let plist_str = plist_path.to_string_lossy().to_string();
    let bootstrap_ok = Command::new("launchctl")
        .args(["bootstrap", &domain, &plist_str])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    if bootstrap_ok {
        let _ = Command::new("launchctl")
            .args(["kickstart", "-k", &service_target])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        println!(
            "已安装并启动 macOS LaunchAgent 开机自启服务：{}\n  日志：{}",
            plist_path.display(),
            log_path.display()
        );
        return Ok(());
    }

    let legacy_ok = Command::new("launchctl")
        .args(["load", "-w", &plist_str])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if legacy_ok {
        println!(
            "已安装并加载 macOS LaunchAgent 服务：{}\n  日志：{}",
            plist_path.display(),
            log_path.display()
        );
    } else {
        println!(
            "已写入 LaunchAgent 配置文件 {}，但当前非图形会话未能立即 bootstrap；下次登录 macOS 桌面后将自动启动，也可直接运行 `astmora daemon start`。",
            plist_path.display()
        );
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn daemon_install(_home: &Path, _bind: Option<String>, _workspace: Option<PathBuf>) -> Result<(), String> {
    Err("当前系统暂不支持 daemon install，请直接使用 `astmora daemon start`".into())
}

#[cfg(target_os = "linux")]
fn daemon_uninstall() -> Result<(), String> {
    let _ = Command::new("systemctl")
        .args(["--user", "disable", "--now", "astmora-server.service"])
        .status();
    if let Some(unit_dir) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|p| p.join("systemd/user/astmora-server.service"))
    {
        if unit_dir.is_file() {
            let _ = fs::remove_file(&unit_dir);
        }
    }
    let _ = Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status();
    println!("已卸载用户级服务 astmora-server.service");
    Ok(())
}

#[cfg(windows)]
fn daemon_uninstall() -> Result<(), String> {
    let status = Command::new("schtasks")
        .args(["/Delete", "/F", "/TN", "AstmoraDaemon"])
        .status()
        .map_err(|e| format!("卸载 Windows 计划任务失败：{e}"))?;
    if !status.success() {
        return Err("未找到或无法删除 AstmoraDaemon 任务".into());
    }
    println!("已卸载 Windows 自启任务：AstmoraDaemon");
    Ok(())
}

#[cfg(target_os = "macos")]
fn daemon_uninstall() -> Result<(), String> {
    let plist_path = macos_launchd_plist_path()?;
    let service_target = format!("{}/{MACOS_LAUNCHD_LABEL}", macos_launchd_domain());
    let _ = Command::new("launchctl")
        .args(["bootout", &service_target])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if plist_path.is_file() {
        let plist_str = plist_path.to_string_lossy().to_string();
        let _ = Command::new("launchctl")
            .args(["unload", "-w", &plist_str])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        fs::remove_file(&plist_path)
            .map_err(|e| format!("删除 LaunchAgent 配置 {} 失败：{e}", plist_path.display()))?;
    }
    println!("已卸载 macOS LaunchAgent 服务：{MACOS_LAUNCHD_LABEL}");
    Ok(())
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn daemon_uninstall() -> Result<(), String> {
    Err("当前系统暂不支持 daemon uninstall".into())
}

pub async fn run_onboard(
    home: &Path,
    base: &str,
    bind: Option<String>,
    workspace: Option<PathBuf>,
    no_pair: bool,
) -> Result<(), String> {
    println!("Astmora 初始化引导 (Home: {})", home.display());
    let ws = workspace
        .clone()
        .or_else(|| std::env::current_dir().ok());
    let host = astmora_hands::NodeHost::new(ws.clone(), false);
    let acps: Vec<String> = host
        .local_acp_agents()
        .into_iter()
        .filter(|a| a.available)
        .map(|a| a.id)
        .collect();
    println!(
        "  工作区：{}\n  本机检测到的 ACP CLI：{}",
        ws.as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "-".into()),
        if acps.is_empty() {
            "无（请配置 LLM API 环境变量或安装 claude/codex）".into()
        } else {
            acps.join(", ")
        }
    );

    let eff_bind = bind.clone().unwrap_or_else(|| default_bind_for_home(home));
    let connect_base = if bind.is_some() {
        format!("http://{}", host_port_from_bind(&eff_bind))
    } else {
        base.to_owned()
    };

    let host_port = host_port_from_bind(&eff_bind);
    if tokio::net::TcpStream::connect(&host_port).await.is_err() {
        daemon_start(home, Some(eff_bind), ws, None, None).await?;
    } else {
        println!("  Daemon 已在运行：{connect_base}");
    }

    if !no_pair {
        println!();
        run_pair(&connect_base, PairAction::Create { json: false }).await?;
    }
    Ok(())
}

pub async fn run_pair(base: &str, action: PairAction) -> Result<(), String> {
    let clean = base.trim().trim_end_matches('/');
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))?;

    match action {
        PairAction::Create { json } => {
            let resp = client
                .post(format!("{clean}/api/pair/create"))
                .send()
                .await
                .map_err(|e| format!("连接本地服务 {clean} 失败：{e}"))?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(format!("生成配对码失败（HTTP {status}）：{text}"));
            }
            if json {
                println!("{text}");
                return Ok(());
            }
            let ticket: astmora_server::daemon::PairingTicketView =
                serde_json::from_str(&text)
                    .map_err(|e| format!("解析配对票据失败：{e}"))?;
            println!("{}", ticket.qr_ascii);
            println!(
                "Daemon：{} ({})\n一次性配对码：{}（{} 秒内有效）\n配对链接：{}",
                ticket.name, ticket.daemon_id, ticket.code, ticket.ttl_secs, ticket.pair_uri
            );
            println!("其它设备接入：\n  CLI：`astmora host add \"{}\"`\n  手机 / 桌面端：扫码或粘贴上方 `astmora://pair?...` 链接", ticket.pair_uri);
            Ok(())
        }
        PairAction::List => {
            let resp = client
                .get(format!("{clean}/api/pair/devices"))
                .send()
                .await
                .map_err(|e| format!("连接本地服务 {clean} 失败：{e}"))?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(format!("查询已配对设备失败（HTTP {status}）：{text}"));
            }
            let body: serde_json::Value =
                serde_json::from_str(&text).map_err(|e| format!("解析响应失败：{e}"))?;
            let require = body
                .get("require_remote_auth")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let devices = body
                .get("devices")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            println!(
                "跨网鉴权：{}  已配对设备：{} 台",
                if require { "已开启 (强制设备 Token)" } else { "未开启 (开放模式)" },
                devices.len()
            );
            for d in devices {
                let id = d.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let name = d.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let client_type = d.get("client_type").and_then(|v| v.as_str()).unwrap_or("");
                let os = d.get("os").and_then(|v| v.as_str()).unwrap_or("");
                let last_seen = d.get("last_seen_at").and_then(|v| v.as_str()).unwrap_or("-");
                println!("  - {id}  {name}  [{client_type}/{os}]  last_seen={last_seen}");
            }
            Ok(())
        }
        PairAction::Revoke(device_id) => {
            let resp = client
                .delete(format!("{clean}/api/pair/devices/{device_id}"))
                .send()
                .await
                .map_err(|e| format!("连接本地服务 {clean} 失败：{e}"))?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(format!("吊销设备失败（HTTP {status}）：{text}"));
            }
            println!("已吊销设备：{device_id}");
            Ok(())
        }
        PairAction::Auth(require) => {
            let resp = client
                .put(format!("{clean}/api/daemon/auth"))
                .json(&serde_json::json!({ "require_remote_auth": require }))
                .send()
                .await
                .map_err(|e| format!("连接本地服务 {clean} 失败：{e}"))?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(format!("更新鉴权设置失败（HTTP {status}）：{text}"));
            }
            println!(
                "已{}远端设备 Token 强制鉴权（本机回环始终免密）",
                if require { "开启" } else { "关闭" }
            );
            Ok(())
        }
    }
}

pub async fn run_host(home: &Path, local_base: &str, action: HostAction) -> Result<(), String> {
    match action {
        HostAction::List => {
            let store = hosts::load_host_store(home);
            if store.hosts.is_empty() {
                println!(
                    "尚未保存远端主机。运行 `astmora host add \"astmora://mesh-pair?...\"` 或 `astmora host discover` 添加。"
                );
                return Ok(());
            }
            for h in &store.hosts {
                let active_mark = if store.active_host.as_deref() == Some(h.id.as_str()) {
                    "*"
                } else {
                    " "
                };
                if h.is_mesh() {
                    let short_id = crate::mesh_ctl::short_node_id(
                        h.node_id.as_deref().unwrap_or(&h.daemon_id),
                    );
                    let ping_desc = match (h.last_path_kind.as_deref(), h.last_rtt_ms) {
                        (Some(kind), Some(rtt)) => format!(" ({kind} {rtt}ms)"),
                        (Some(kind), None) => format!(" ({kind})"),
                        _ => String::new(),
                    };
                    println!(
                        "{active_mark} {} ({})  [Astmora Mesh {short_id}]{ping_desc}",
                        h.id, h.daemon_id
                    );
                } else {
                    let urls: Vec<String> = h
                        .endpoints
                        .iter()
                        .map(|e| format!("[{}]{}", e.label, e.url))
                        .collect();
                    println!(
                        "{active_mark} {} ({})  token={}  路线：{}",
                        h.id,
                        h.daemon_id,
                        if h.device_token.is_some() { "已配对" } else { "无" },
                        urls.join(" | ")
                    );
                }
            }
            Ok(())
        }
        HostAction::Add { target, name } => {
            let saved = hosts::pair_and_save_host(home, local_base, &target, name.as_deref()).await?;
            if saved.is_mesh() {
                println!(
                    "已通过 Astmora Mesh 添加主机：{} ({})\n  以后可直接运行：`astmora attach --host {}`",
                    saved.name, saved.daemon_id, saved.id
                );
            } else {
                println!(
                    "已添加主机：{} ({})\n  当前最快地址：{}\n  候选路线：{} 条\n  以后可直接运行：`astmora --host {}`",
                    saved.name,
                    saved.daemon_id,
                    saved.last_working_url.as_deref().unwrap_or("-"),
                    saved.endpoints.len(),
                    saved.id
                );
            }
            Ok(())
        }
        HostAction::Use(target) => {
            let mut store = hosts::load_host_store(home);
            let found_id = hosts::find_host(&store, &target)
                .map(|h| h.id.clone())
                .ok_or_else(|| format!("未找到主机：{target}"))?;
            store.active_host = Some(found_id.clone());
            hosts::save_host_store(home, &store)?;
            let _ = crate::cli::save_mode(crate::cli::ConnectionMode::Server);
            println!("已设置默认远端主机：{found_id}");
            Ok(())
        }
        HostAction::Probe(target) => {
            let store = hosts::load_host_store(home);
            let chosen = if let Some(t) = target {
                hosts::find_host(&store, &t)
                    .cloned()
                    .ok_or_else(|| format!("未找到主机：{t}"))?
            } else if let Some(active) = store.active_host.as_deref() {
                hosts::find_host(&store, active)
                    .cloned()
                    .ok_or_else(|| format!("默认主机 {active} 不存在"))?
            } else {
                return Err("请指定主机名：`astmora host probe <名称>`".into());
            };
            if chosen.is_mesh() {
                let node_id = chosen
                    .node_id
                    .as_deref()
                    .ok_or_else(|| format!("Mesh 主机 {} 缺少 node_id", chosen.name))?;
                crate::mesh_ctl::ensure_local_mesh_daemon(home, local_base).await?;
                let report = crate::mesh_ctl::ping_mesh_node(local_base, node_id).await?;
                let kind_label = crate::mesh_ctl::path_kind_label(&report.path_kind);
                hosts::record_mesh_ping(home, &chosen.id, kind_label, report.rtt_ms);
                println!(
                    "主机 {} [Astmora Mesh] 最优路径：{}（{} ms）",
                    chosen.name,
                    crate::mesh_ctl::format_path_kind(&report.path_kind),
                    report.rtt_ms
                );
                return Ok(());
            }
            let best = hosts::resolve_best_endpoint(
                &chosen.endpoints,
                chosen.last_working_url.as_deref(),
            )
            .await?;
            hosts::refresh_host_endpoints(home, &chosen.id, &best.url).await;
            println!(
                "主机 {} 最优路线：[{}] {}（{} ms，已自动同步最新候选地址）",
                chosen.name, best.kind, best.url, best.latency_ms
            );
            Ok(())
        }
        HostAction::Discover => {
            let mut printed_any = false;
            let mesh_res = match crate::mesh_ctl::ensure_local_mesh_daemon(home, local_base).await {
                Ok(()) => crate::mesh_ctl::fetch_mesh_nodes(local_base).await,
                Err(e) => Err(e),
            };
            if let Ok(nodes) = &mesh_res {
                if !nodes.is_empty() {
                    printed_any = true;
                    println!("发现 {} 台 Astmora Mesh 节点：", nodes.len());
                    for n in nodes {
                        let status = if n.online { "在线" } else { "离线" };
                        println!(
                            "  - {} [{}] ({})  直连：`astmora attach --host {}`",
                            n.name,
                            status,
                            crate::mesh_ctl::short_node_id(&n.node_id),
                            n.name
                        );
                    }
                }
            }
            if let Err(err) = mesh_res {
                return Err(format!("Mesh 节点发现失败：{err}"));
            }
            if !printed_any {
                println!("未发现可连接的 Astmora Mesh 节点。");
            }
            Ok(())
        }
        HostAction::Remove(target) => {
            let mut store = hosts::load_host_store(home);
            let before = store.hosts.len();
            store.hosts.retain(|h| {
                !h.id.eq_ignore_ascii_case(&target)
                    && !h.daemon_id.eq_ignore_ascii_case(&target)
                    && !h
                        .node_id
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case(&target))
            });
            if store.hosts.len() == before {
                return Err(format!("未找到主机：{target}"));
            }
            if store
                .active_host
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(&target))
            {
                store.active_host = store.hosts.first().map(|h| h.id.clone());
            }
            hosts::save_host_store(home, &store)?;
            println!("已移除主机：{target}");
            Ok(())
        }
    }
}

pub async fn run_join(
    home: &Path,
    explicit_home: bool,
    target: Option<String>,
    name: Option<String>,
    cwd: Option<PathBuf>,
    read_only: bool,
    sandbox: bool,
) -> Result<(), String> {
    let local_base = crate::cli::default_local_base();
    let mut mesh_display_label: Option<String> = None;
    let resolved_host = match target {
        Some(raw) => {
            let store = hosts::load_host_store(home);
            if let Some(existing) = hosts::find_host(&store, &raw).cloned() {
                if existing.is_mesh() {
                    let node_id = existing
                        .node_id
                        .as_deref()
                        .ok_or_else(|| format!("Mesh 主机 {} 缺少 node_id", existing.name))?;
                    crate::mesh_ctl::ensure_local_mesh_daemon(home, &local_base).await?;
                    let tunnel = crate::mesh_ctl::open_mesh_tunnel(&local_base, node_id).await?;
                    let mut refreshed_store = hosts::load_host_store(home);
                    refreshed_store.active_host = Some(existing.id.clone());
                    let _ = hosts::save_host_store(home, &refreshed_store);
                    let host_entry = hosts::find_host(&refreshed_store, &existing.id)
                        .cloned()
                        .unwrap_or(existing);
                    (Some(host_entry), tunnel.local_url)
                } else {
                    let best = hosts::resolve_best_endpoint(
                        &existing.endpoints,
                        existing.last_working_url.as_deref(),
                    )
                    .await?;
                    hosts::refresh_host_endpoints(home, &existing.id, &best.url).await;
                    let mut refreshed_store = hosts::load_host_store(home);
                    refreshed_store.active_host = Some(existing.id.clone());
                    let _ = hosts::save_host_store(home, &refreshed_store);
                    let host_entry = hosts::find_host(&refreshed_store, &existing.id)
                        .cloned()
                        .unwrap_or(existing);
                    (Some(host_entry), best.url)
                }
            } else if raw.starts_with(astmora_mesh::proto::MESH_PAIR_SCHEME)
                || raw.starts_with("astmora://pair?")
                || raw.starts_with("http://")
                || raw.starts_with("https://")
            {
                let saved = hosts::pair_and_save_host(home, &local_base, &raw, name.as_deref()).await?;
                let active_url = if saved.is_mesh() {
                    let node_id = saved
                        .node_id
                        .as_deref()
                        .ok_or_else(|| format!("Mesh 主机 {} 缺少 node_id", saved.name))?;
                    crate::mesh_ctl::ensure_local_mesh_daemon(home, &local_base).await?;
                    crate::mesh_ctl::open_mesh_tunnel(&local_base, node_id)
                        .await?
                        .local_url
                } else {
                    saved
                        .last_working_url
                        .clone()
                        .or_else(|| saved.endpoints.first().map(|e| e.url.clone()))
                        .ok_or_else(|| "配对完成但未返回可用地址".to_owned())?
                };
                (Some(saved), active_url)
            } else {
                crate::mesh_ctl::ensure_local_mesh_daemon(home, &local_base).await?;
                let Some(node) = crate::mesh_ctl::resolve_mesh_node(&local_base, &raw).await? else {
                    return Err(format!(
                        "未在已保存主机或 Mesh 目录中找到：{raw}（请提供主机名、Mesh 节点名或配对链接）"
                    ));
                };
                let tunnel = crate::mesh_ctl::open_mesh_tunnel(&local_base, &node.node_id).await?;
                mesh_display_label = Some(format!(
                    "{} [Astmora Mesh {}]",
                    node.name,
                    crate::mesh_ctl::short_node_id(&node.node_id)
                ));
                (None, tunnel.local_url)
            }
        }
        None => {
            if let Some(existing) = hosts::active_saved_host(home) {
                if existing.is_mesh() {
                    let node_id = existing
                        .node_id
                        .as_deref()
                        .ok_or_else(|| format!("Mesh 主机 {} 缺少 node_id", existing.name))?;
                    crate::mesh_ctl::ensure_local_mesh_daemon(home, &local_base).await?;
                    let tunnel = crate::mesh_ctl::open_mesh_tunnel(&local_base, node_id).await?;
                    (Some(existing), tunnel.local_url)
                } else {
                    let best = hosts::resolve_best_endpoint(
                        &existing.endpoints,
                        existing.last_working_url.as_deref(),
                    )
                    .await?;
                    hosts::refresh_host_endpoints(home, &existing.id, &best.url).await;
                    let refreshed = hosts::load_host_store(home);
                    let host_entry = hosts::find_host(&refreshed, &existing.id)
                        .cloned()
                        .unwrap_or(existing);
                    (Some(host_entry), best.url)
                }
            } else {
                let fallback = crate::cli::default_server_base();
                (None, fallback)
            }
        }
    };

    let (saved_opt, active_url) = resolved_host;
    let mut candidate_urls = vec![active_url.clone()];
    let device_token;
    let host_label = if let Some(label) = mesh_display_label {
        device_token = None;
        label
    } else if let Some(saved) = &saved_opt {
        if saved.is_mesh() {
            device_token = None;
            format!(
                "{} [Astmora Mesh {}]",
                saved.name,
                crate::mesh_ctl::short_node_id(saved.node_id.as_deref().unwrap_or(&saved.daemon_id))
            )
        } else {
            device_token = saved
                .device_token
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .map(str::to_owned);
            for ep in &saved.endpoints {
                let clean = ep.url.trim_end_matches('/').to_owned();
                if !clean.is_empty() && !candidate_urls.contains(&clean) {
                    candidate_urls.push(clean);
                }
            }
            format!("{} ({})", saved.name, saved.daemon_id)
        }
    } else {
        device_token = hosts::token_for_base(home, &active_url);
        active_url.clone()
    };

    let _ = crate::cli::save_mode(crate::cli::ConnectionMode::Server);
    if !crate::mesh_ctl::is_loopback_base(&active_url) {
        let _ = crate::cli::save_server_base(&active_url);
    }

    let identity = if explicit_home {
        astmora_mesh::identity::load_or_create(Some(home))
    } else {
        astmora_mesh::identity::load_or_create(None)
    }
    .map_err(|e| format!("初始化设备身份失败：{e}"))?;
    let node_host = if sandbox {
        let ws = astmora_hands::resolve_workspace(cwd.as_deref());
        astmora_hands::NodeHost::new(ws, read_only)
    } else {
        astmora_hands::NodeHost::new_full_disk(cwd, read_only)
    };
    let local_acps: Vec<String> = node_host
        .local_acp_agents()
        .into_iter()
        .filter(|a| a.available)
        .map(|a| a.id)
        .collect();

    println!(
        "Astmora 接入模式启动 → 目标主机: {host_label}\n  首选地址: {active_url}\n  候选路由: {} 条（Token 鉴权: {}）\n  本机设备: {} ({})\n  磁盘权限: {}\n  本机 ACP: {}\n  提示：打开 `astmora` 或客户端即可直接进入主机控制台，并将智能体绑定到本机。",
        candidate_urls.len(),
        if device_token.is_some() { "已携带" } else { "Mesh / 免密" },
        identity.name,
        identity.stable_device_id(),
        if sandbox {
            format!(
                "单目录沙盒 ({})",
                node_host
                    .workspace()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "-".into())
            )
        } else if read_only {
            "全盘只读".into()
        } else {
            "全盘读写".into()
        },
        if local_acps.is_empty() {
            "未检测到本地 ACP".into()
        } else {
            local_acps.join(", ")
        }
    );

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = stop_tx.send(true);
    });
    astmora_hands::run_headless_node_with_options(
        candidate_urls,
        device_token,
        identity.stable_device_id(),
        "cli".into(),
        identity.name,
        node_host,
        stop_rx,
    )
    .await;
    Ok(())
}

pub fn run_mode(home: &Path, next_mode: Option<crate::cli::ConnectionMode>) -> Result<(), String> {
    match next_mode {
        Some(crate::cli::ConnectionMode::Local) => {
            crate::cli::save_mode(crate::cli::ConnectionMode::Local)?;
            let mut store = hosts::load_host_store(home);
            if store.active_host.is_some() {
                store.active_host = None;
                let _ = hosts::save_host_store(home, &store);
            }
            println!("当前已切换为：主机模式（本机中枢）");
            Ok(())
        }
        Some(crate::cli::ConnectionMode::Server) => {
            crate::cli::save_mode(crate::cli::ConnectionMode::Server)?;
            let target = hosts::active_saved_host(home)
                .map(|h| {
                    format!(
                        "{} ({})",
                        h.name,
                        h.last_working_url.as_deref().unwrap_or(&h.daemon_id)
                    )
                })
                .unwrap_or_else(crate::cli::default_server_base);
            println!("当前已切换为：接入模式 → {target}");
            Ok(())
        }
        None => {
            let mode = crate::cli::default_mode();
            match mode {
                crate::cli::ConnectionMode::Local => {
                    println!("当前模式：主机模式（本机中枢，默认连接 127.0.0.1:8000）");
                }
                crate::cli::ConnectionMode::Server => {
                    let target = hosts::active_saved_host(home)
                        .map(|h| {
                            format!(
                                "{} ({})",
                                h.name,
                                h.last_working_url.as_deref().unwrap_or(&h.daemon_id)
                            )
                        })
                        .unwrap_or_else(crate::cli::default_server_base);
                    println!("当前模式：接入模式 → {target}");
                }
            }
            Ok(())
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_launchd_plist_contains_escaped_args_and_keepalive() {
        let xml = render_launchd_plist(
            Path::new("/Applications/Astmora.app/Contents/MacOS/astmora"),
            Path::new("/Users/a&b/.astmora"),
            Some("0.0.0.0:8000"),
            Path::new("/Users/a&b/Work <1>"),
            Path::new("/Users/a&b/.astmora/daemon.log"),
        );
        assert!(xml.contains("<string>ai.astmora.daemon</string>"));
        assert!(xml.contains("<string>/Applications/Astmora.app/Contents/MacOS/astmora</string>"));
        assert!(xml.contains("<string>--bind</string>\n        <string>0.0.0.0:8000</string>"));
        assert!(xml.contains("/Users/a&amp;b/.astmora"));
        assert!(xml.contains("/Users/a&amp;b/Work &lt;1&gt;"));
        assert!(xml.contains("<key>RunAtLoad</key>\n    <true/>"));
        assert!(xml.contains("<key>KeepAlive</key>"));
    }
}
