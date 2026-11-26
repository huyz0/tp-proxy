//! `tpx-replay --config <file>` runs a replay job; `tpx-replay offsets
//! --config <file>` prints the topic's end offsets for the backfill recipe.
//! See `docs/specs/P10-replay/contracts.md`.
//!
//! Exit status: 0 when the job reached its stop position or was stopped by
//! a signal, 1 when it stopped on a failure (a record, Kafka, or the final
//! commit), 2 on a usage, config or setup error. Nothing here prints a header value or a body.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;

use serde_json::json;
use tpx_replay::claim::UrlClaims;
use tpx_replay::config::Job;
use tpx_replay::http::HttpTransport;
use tpx_replay::kafka::{KafkaSource, end_offsets};
use tpx_replay::outcome::Stopped;
use tpx_replay::report::{JsonLines, summary};
use tpx_replay::run::run;

const USAGE: &str = "usage: tpx-replay [offsets] --config <file>";

enum Command<'a> {
    Run(&'a str),
    Offsets(&'a str),
}

fn command(args: &[String]) -> Result<Command<'_>, String> {
    match args {
        [flag, path] if flag == "--config" => Ok(Command::Run(path)),
        [verb, flag, path] if verb == "offsets" && flag == "--config" => Ok(Command::Offsets(path)),
        _ => Err(USAGE.into()),
    }
}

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

fn offsets(job: &Job) -> Result<(), String> {
    let ends = end_offsets(job).map_err(|e| e.to_string())?;
    let offsets: serde_json::Map<String, serde_json::Value> = ends
        .into_iter()
        .map(|(p, o)| (p.to_string(), o.into()))
        .collect();
    println!("{}", json!({ "offsets": offsets }));
    Ok(())
}

fn report_to(path: Option<&Path>) -> Result<Box<dyn Write>, String> {
    Ok(match path {
        Some(p) => Box::new(BufWriter::new(
            File::options()
                .create(true)
                .append(true)
                .open(p)
                .map_err(|e| format!("report {}: {e}", p.display()))?,
        )),
        None => Box::new(std::io::stdout()),
    })
}

async fn replay(job: &Job) -> Result<Stopped, String> {
    let transport = HttpTransport::new(&job.proxy, &job.target).map_err(|e| e.to_string())?;
    let mut source = KafkaSource::open(job).map_err(|e| e.to_string())?;
    let mut report = JsonLines::new(report_to(job.report.as_deref())?);
    eprintln!(
        "tpx-replay: job {} from {} (group {}, starting at {:?}) to {}",
        job.job,
        job.topic,
        job.group(),
        source.start(),
        job.proxy
    );
    let s = run(
        job,
        &mut source,
        &transport,
        &UrlClaims,
        &mut report,
        stop(),
    )
    .await;
    let line = summary(&s);
    report.write(&line);
    eprintln!("tpx-replay: {line}");
    if report.lost > 0 {
        eprintln!(
            "tpx-replay: {} report lines could not be written",
            report.lost
        );
    }
    Ok(s.stopped)
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let cmd = match command(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("tpx-replay: {e}");
            return ExitCode::from(2);
        }
    };
    let (Command::Run(path) | Command::Offsets(path)) = cmd;
    let job = match Job::load(Path::new(path)) {
        Ok(j) => j,
        Err(e) => {
            eprintln!("tpx-replay: {e}");
            return ExitCode::from(2);
        }
    };
    let done = match cmd {
        Command::Offsets(_) => offsets(&job).map(|()| Stopped::End),
        Command::Run(_) => replay(&job).await,
    };
    match done {
        Ok(Stopped::End | Stopped::Signal) => ExitCode::SUCCESS,
        Ok(Stopped::Failure) => ExitCode::from(1),
        Err(e) => {
            eprintln!("tpx-replay: {e}");
            ExitCode::from(2)
        }
    }
}
