fn main() {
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
