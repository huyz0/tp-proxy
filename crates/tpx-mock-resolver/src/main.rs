//! Prefix-driven mock resolver over a Unix socket. See the library docs for
//! the behaviours and the side port.

use std::process::ExitCode;

use tokio_stream::wrappers::{TcpListenerStream, UnixListenerStream};
use tpx_mock_resolver::{Config, MockResolver, USAGE, bind_socket, serve};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let config = match Config::from_args(std::env::args().skip(1)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("tpx-mock-resolver: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("tpx-mock-resolver: no runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tpx-mock-resolver: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(config: Config) -> std::io::Result<()> {
    let uds = bind_socket(&config.socket)?;
    let tcp = tokio::net::TcpListener::bind(config.calls_addr).await?;
    eprintln!(
        "tpx-mock-resolver: resolving on {} and counting on http://{}/_mock/calls",
        config.socket.display(),
        tcp.local_addr()?
    );
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        r = serve(
            MockResolver::default(),
            UnixListenerStream::new(uds),
            TcpListenerStream::new(tcp),
        ) => r,
        _ = tokio::signal::ctrl_c() => Ok(()),
        _ = term.recv() => Ok(()),
    }
}
