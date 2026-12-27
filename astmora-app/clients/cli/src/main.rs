mod app_ctl;
mod cli;
mod control_ctl;
mod daemon_ctl;
mod doctor;
mod group_ctl;
mod hosts;
mod mesh_ctl;
mod modals;
#[cfg(unix)]
#[path = "shell.rs"]
mod shell;
#[cfg(not(unix))]
#[path = "shell_other.rs"]
mod shell;
mod skill_ctl;
mod tui;

pub(crate) use astmora_tui_kit::{editor, highlight, history, markdown, theme};

fn main() {
    if let Some(res) = astmora_control::maybe_run_display_watchdog_from_env() {
        if let Err(err) = res {
            eprintln!("[display-watchdog] {err}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(res) = astmora_control::maybe_run_session0_broker() {
        if let Err(err) = res {
            eprintln!("[session-broker] {err}");
        } else {
            return;
        }
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");
    rt.block_on(run_main());
}

async fn run_main() {
    let command = match cli::parse(std::env::args()) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };
    let result = match command {
        cli::Command::Help => {
            println!("{}", cli::HELP);
            Ok(())
        }
        cli::Command::Version => {
            println!(
                "astmora {} (unified Daemon + CLI + TUI + opt-in Web Access)",
                env!("CARGO_PKG_VERSION")
            );
            Ok(())
        }
        cli::Command::Serve {
            home,
            bind,
            workspace,
            data_dir,
            web_override,
            quiet,
        } => {
            astmora_server::run_server(astmora_server::ServerOptions {
                home,
                bind,
                workspace_root: workspace,
                data_dir,
                db_path: None,
                web_access_override: web_override,
                quiet_logs: quiet,
            })
            .await
        }
        cli::Command::Daemon { home, base, action } => {
            let resolved = daemon_ctl::resolve_home(home.as_deref());
            daemon_ctl::run_daemon(&resolved, &base, action).await
        }
        cli::Command::Onboard {
            home,
            base,
            bind,
            workspace,
            no_pair,
        } => {
            let resolved = daemon_ctl::resolve_home(home.as_deref());
            daemon_ctl::run_onboard(&resolved, &base, bind, workspace, no_pair).await
        }
        cli::Command::Pair { base, action } => daemon_ctl::run_pair(&base, action).await,
        cli::Command::Doctor { deep_llm } => {
            doctor::run_doctor(doctor::DoctorOptions { deep_llm }).await
        }
        cli::Command::Host { home, base, action } => {
            let resolved = daemon_ctl::resolve_home(home.as_deref());
            daemon_ctl::run_host(&resolved, &base, action).await
        }
        cli::Command::Mesh { home, base, action } => {
            let resolved = daemon_ctl::resolve_home(home.as_deref());
            mesh_ctl::run_mesh(&resolved, &base, action).await
        }
        cli::Command::Group { home, base, action } => {
            let resolved = daemon_ctl::resolve_home(home.as_deref());
            group_ctl::run_group(&resolved, &base, action).await
        }
        cli::Command::App {
            home,
            target,
            action,
        } => {
            let resolved = daemon_ctl::resolve_home(home.as_deref());
            app_ctl::run_app(&resolved, target, action).await
        }
        cli::Command::Control(inv) => control_ctl::run_control_cli(inv).await,
        cli::Command::Skill { action } => skill_ctl::run_skill(action),
        cli::Command::Join {
            home,
            target,
            name,
            cwd,
            read_only,
            sandbox,
        } => {
            let resolved = daemon_ctl::resolve_home(home.as_deref());
            daemon_ctl::run_join(
                &resolved,
                home.is_some(),
                target,
                name,
                cwd,
                read_only,
                sandbox,
            )
            .await
        }
        cli::Command::Mode { home, mode } => {
            let resolved = daemon_ctl::resolve_home(home.as_deref());
            daemon_ctl::run_mode(&resolved, mode)
        }
        cli::Command::Web { base, action } => cli::run_web(&base, &action).await,
        cli::Command::Send { .. } => cli::send(&command).await,
        cli::Command::Chat { .. } => cli::chat(&command).await,
        cli::Command::Node { .. } => cli::run_node(&command).await,
        cli::Command::McpStdioBridge { url } => cli::run_mcp_stdio_bridge(&url).await,
        cli::Command::Shell { cwd } => cli::shell_session(cwd.as_deref()).await,
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
