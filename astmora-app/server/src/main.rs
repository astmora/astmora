fn main() {
    if let Some(arg) = std::env::args().nth(1) {
        match arg.as_str() {
            "-h" | "--help" => {
                println!(
                    "astmora-server {} (git {})\n\n\
                     Usage: astmora-server\n\n\
                     Environment variables:\n  \
                       ASTMORA_HOME                 Data & config directory\n  \
                       ASTMORA_NEXT_BIND            HTTP listen address (default 127.0.0.1:8000)\n  \
                       ASTMORA_NEXT_WORKSPACE_ROOT  Default workspace root\n  \
                       ASTMORA_BASH_PATH            Explicit shell path override (Windows Git Bash / PowerShell)\n  \
                       ASTMORA_ENV                  prod | dev",
                    env!("CARGO_PKG_VERSION"),
                    option_env!("ASTMORA_GIT_SHA").unwrap_or("unknown"),
                );
                return;
            }
            "-V" | "--version" => {
                println!(
                    "astmora-server {} (git {})",
                    env!("CARGO_PKG_VERSION"),
                    option_env!("ASTMORA_GIT_SHA").unwrap_or("unknown"),
                );
                return;
            }
            _ => {}
        }
    }
    if let Some(res) = astmora_control::maybe_run_vdd_maintenance_from_env() {
        if let Err(err) = res {
            eprintln!("[vdd-maintenance] {err}");
            std::process::exit(1);
        }
        return;
    }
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
    if let Err(err) = rt.block_on(astmora_server::run_server(
        astmora_server::ServerOptions::default(),
    )) {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
