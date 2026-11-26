//! `tpx-mock-tpuf`: the mock turbopuffer server. Configured by `MOCK_LISTEN`,
//! `MOCK_LATENCY_MS` and `MOCK_CONTEXT_FIELD`; see the library docs.

use std::process::ExitCode;
use std::sync::Arc;

use tpx_mock_tpuf::{Config, Mock, server};

#[tokio::main]
async fn main() -> ExitCode {
    // P18, L13 of the review: it used to start serving on `--help`.
    if std::env::args().skip(1).any(|a| a == "--help" || a == "-h") {
        println!(
            "usage: tpx-mock-tpuf\n\nThe mock turbopuffer. It takes no arguments; set MOCK_LISTEN (default\n0.0.0.0:8080), MOCK_LATENCY_MS and MOCK_CONTEXT_FIELD."
        );
        return ExitCode::SUCCESS;
    }
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tpx-mock-tpuf: {e}");
            ExitCode::from(2)
        }
    }
}

async fn run() -> Result<(), String> {
    let config = Config::from_env(|k| std::env::var(k).ok())?;
    let listen = config.listen;
    let mock = Arc::new(Mock::new(config)?);
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .map_err(|e| format!("bind {listen}: {e}"))?;
    eprintln!("tpx-mock-tpuf: listening on {listen}");
    server::serve(listener, mock, shutdown())
        .await
        .map_err(|e| format!("serve: {e}"))
}

/// Ctrl-C, or SIGTERM from `docker stop`: the binary is PID 1 in its image.
async fn shutdown() {
    #[cfg(unix)]
    {
        let Ok(mut term) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        else {
            let _ = tokio::signal::ctrl_c().await;
            return;
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
