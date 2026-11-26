//! `tpx-extproc`: the ext_proc backend. Serves Envoy's External Processing
//! filter on a Unix socket, and its metrics, `/live` and `/ready` on a side
//! port, until SIGTERM or Ctrl-C.

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// musl's own allocator, which the static binary would otherwise link,
/// keeps memory a process has freed under churn: a 20-minute soak grew by
/// about 320 bytes for every new tenant while the cache itself held steady.
/// With mimalloc the same soak holds flat, at about 12 MB rather than 1.5,
/// since mimalloc keeps its segments committed.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use tokio_stream::wrappers::{TcpListenerStream, UnixListenerStream};
use tpx_extproc::capture::Bridge;
use tpx_extproc::config::{Args, read_config};
use tpx_extproc::metrics::serve_metrics;
use tpx_extproc::{bind_socket, serve, shutdown_signal, start};

async fn run(args: Args) -> Result<(), String> {
    let config = read_config(args.config.as_deref(), args.bridge.as_deref())?;
    let (mut service, render) = start(&config)?;
    if let (Some(_), Some(addr)) = (&config.capture, &args.bridge) {
        service = service.with_bridge(Bridge::new(addr));
    }
    let side = tokio::net::TcpListener::bind(&args.metrics_addr)
        .await
        .map_err(|e| format!("cannot bind {}: {e}", args.metrics_addr))?;
    let uds = bind_socket(&args.socket, args.socket_mode)
        .map_err(|e| format!("cannot bind {}: {e}", args.socket.display()))?;
    eprintln!(
        "tpx-extproc: serving {} (metrics on {})",
        args.socket.display(),
        args.metrics_addr
    );
    // Ready once the socket is bound, and not once a stop begins: the
    // drain finishes the streams already open while a balancer moves on.
    let ready = Arc::new(AtomicBool::new(true));
    let side = tokio::spawn(serve_metrics(
        TcpListenerStream::new(side),
        render,
        Arc::clone(&ready),
    ));
    let stopping = async move {
        shutdown_signal().await;
        ready.store(false, Ordering::Release);
    };
    let served = serve(service, UnixListenerStream::new(uds), stopping).await;
    side.abort();
    served.map_err(|e| format!("ext_proc server: {e}"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", tpx_extproc::config::USAGE);
        return ExitCode::SUCCESS;
    }
    let go = || -> Result<(), String> {
        let args = Args::parse(std::env::args().skip(1))?;
        let available = std::thread::available_parallelism().ok().map(usize::from);
        let threads = args.worker_threads(available);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(threads)
            .thread_name("tpx-extproc")
            .enable_all()
            .build()
            .map_err(|e| format!("cannot start the runtime: {e}"))?;
        rt.block_on(run(args))
    };
    match go() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tpx-extproc: {e}");
            ExitCode::from(1)
        }
    }
}
