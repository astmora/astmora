#[tokio::main]
async fn main() {
    if let Err(err) = astmora_server::run_server(astmora_server::ServerOptions::default()).await {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
