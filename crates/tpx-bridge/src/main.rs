//! `tpx-bridge --config <file>`: the capture bridge (ADRs 0011, 0031). See
//! `docs/specs/P09-capture-bridge/contracts.md` for the config file.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::TcpListenerStream;
use tpx_bridge::claim::ClaimStore;
use tpx_bridge::config::Config;
use tpx_bridge::kafka::KafkaProducer;
use tpx_bridge::server::{Bridge, Drained, serve_admin, serve_mirrors};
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
    let bridge = Bridge::start(
        &config,
        Arc::clone(&producer),
        claims,
        Arc::new(SystemClock::new()),
    )?;
    let bind = |a| async move {
        TcpListener::bind(a)
            .await
            .map(TcpListenerStream::new)
            .map_err(|e| format!("bind {a}: {e}"))
    };
    // A capture stream's answer is small frames (read reports, the ack)
    // the filter waits on: without TCP_NODELAY, Nagle holds them for the
    // peer's delayed ACK, about 40 ms each.
    let mirrors = bind(config.mirror_listen).await?.map(|c| {
        c.and_then(|s| {
            s.set_nodelay(true)?;
            Ok(s)
        })
    });
    let admin = bind(config.admin_listen).await?;
    eprintln!(
        "tpx-bridge: capture streams on {}, admin on {}",
        config.mirror_listen, config.admin_listen
    );
    tokio::spawn(serve_admin(admin, bridge.admin()));
    // On SIGTERM, refuse new streams and wait, up to `drain`, for the
    // admitted ones: each ends once its record is spooled. One still
    // uploading or waiting on turbopuffer past that is abandoned, and the
    // filter counts it `capture_lost`.
    // A pipeline task that stops ends the bridge too (P17, H9): no ack
    // would reach the streams it admits, so a restart serves them better.
    let drain = bridge.mirrors.ack_timeout + DRAIN_MARGIN;
    let health = bridge.health.clone();
    let stopping = async {
        tokio::select! {
            () = stop() => {}
            () = health.stopped() => {}
        }
    };
    if let Drained::Abandoned(n) =
        serve_mirrors(mirrors, bridge.mirrors.clone(), stopping, drain).await
    {
        eprintln!("tpx-bridge: stopped with {n} capture connections still open after {drain:?}");
    }
    // What is spooled and not yet in Kafka is sent again after a restart;
    // this only saves the duplicates a clean stop would cause.
    producer.flush(FLUSH_ON_STOP);
    if bridge.health.is_up() {
        Ok(())
    } else {
        Err("a pipeline task stopped".into())
    }
}

/// How much longer than a stream's ack timeout a stop waits for the
/// admitted streams: a stream answers by then, spooled or failed.
const DRAIN_MARGIN: Duration = Duration::from_secs(1);

/// How long a stop waits for Kafka to acknowledge what is in flight.
const FLUSH_ON_STOP: Duration = Duration::from_secs(5);

/// Resolves on SIGINT, or on SIGTERM, which is how a container is stopped.
async fn stop() {
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => drop(s.recv().await),
            Err(_) => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = term => {}
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "usage: tpx-bridge --config <file>\n\nThe capture bridge: spools each captured write, publishes it to Kafka,\nand acknowledges it to the filter. docs/guide/capture.md has the config."
        );
        return ExitCode::SUCCESS;
    }
    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tpx-bridge: {e}");
            ExitCode::from(2)
        }
    }
}
