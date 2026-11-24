//! `tpx-bridge --config <file>`: the capture bridge (ADR 0011). See
//! `docs/specs/P09-capture-bridge/contracts.md` for the config file.

use std::process::ExitCode;
use std::sync::Arc;

use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tpx_bridge::claim::ClaimStore;
use tpx_bridge::config::Config;
use tpx_bridge::kafka::KafkaProducer;
use tpx_bridge::server::{Bridge, serve_access_logs, serve_admin, serve_mirrors};
use tpx_core::SystemClock;

fn config_path(args: &[String]) -> Result<&str, String> {
    match args {
        [flag, path] if flag == "--config" => Ok(path),
        _ => Err("usage: tpx-bridge --config <file>".into()),
    }
}

async fn run(args: &[String]) -> Result<(), String> {
    let path = config_path(args)?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("config {path}: {e}"))?;
    let config = Config::parse(&text)?;
    let producer = Arc::new(KafkaProducer::new(&config.kafka()).map_err(|e| e.to_string())?);
    let claims = ClaimStore::new(&config.claims()).map_err(|e| e.to_string())?;
    let bridge = Bridge::start(&config, producer, claims, Arc::new(SystemClock::new()))?;
    let bind = |a| async move {
        TcpListener::bind(a)
            .await
            .map(TcpListenerStream::new)
            .map_err(|e| format!("bind {a}: {e}"))
    };
    let mirrors = bind(config.mirror_listen).await?;
    let logs = bind(config.access_log_listen).await?;
    let admin = bind(config.admin_listen).await?;
    eprintln!(
        "tpx-bridge: mirrors on {}, access log on {}, admin on {}",
        config.mirror_listen, config.access_log_listen, config.admin_listen
    );
    tokio::spawn(serve_mirrors(mirrors, bridge.mirrors.clone()));
    tokio::spawn(serve_admin(admin, Arc::clone(&bridge.shared.metrics)));
    tokio::select! {
        r = serve_access_logs(logs, bridge.access_logs.clone()) => r.map_err(|e| e.to_string()),
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tpx-bridge: {e}");
            ExitCode::from(2)
        }
    }
}
