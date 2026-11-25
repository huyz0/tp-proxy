//! Where a bulk write's CPU goes inside the module: the scan of a body the
//! capacity tier sends, against copying it. `cargo run --release -p
//! tpx-bench --example body_cost [rows]`. Each timing is the best of five.
//!
//! `BODY_FILE=<path>` reads the body from that file, or writes it there when
//! the file is missing. `SCAN_ONLY=1` is for a profiler: it scans in 64 KiB
//! chunks twenty times and prints the mean, not the tables.

// A wall-clock measurement tool, outside the module: the real clock is what
// it measures with.
#![allow(
    clippy::unwrap_used,
    clippy::cast_precision_loss,
    clippy::print_stdout,
    clippy::disallowed_methods
)]

use std::fmt::Write as _;

use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use tpx_json::{Rules, Scanner};

/// The capacity tier's row: an id, a 128-dimension vector, three attributes.
fn body(rows: usize) -> Vec<u8> {
    let mut s = String::from(r#"{"upsert_rows":["#);
    for i in 0..rows {
        if i > 0 {
            s.push(',');
        }
        let v: Vec<String> = (0..128)
            .map(|d| {
                format!(
                    "{}",
                    ((i * 131 + d * 7919) % 100_000) as f64 / 100_000.0 - 0.5
                )
            })
            .collect();
        write!(
            s,
            r#"{{"id":{i},"vector":[{}],"title":"document number {i} in the capacity run","category":"c{}","price":{}}}"#,
            v.join(","),
            i % 17,
            i % 1000
        )
        .unwrap();
    }
    s.push_str(r#"],"distance_metric":"cosine_distance"}"#);
    s.into_bytes()
}

fn best(f: &mut dyn FnMut()) -> f64 {
    (0..5)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed().as_secs_f64() * 1e3
        })
        .fold(f64::MAX, f64::min)
}

fn main() {
    let rows = std::env::args()
        .nth(1)
        .map_or(50_000, |a| a.parse().unwrap());
    let b = match std::env::var("BODY_FILE") {
        Ok(f) if std::path::Path::new(&f).exists() => std::fs::read(f).unwrap(),
        Ok(f) => {
            let b = body(rows);
            std::fs::write(f, &b).unwrap();
            b
        }
        Err(_) => body(rows),
    };
    if std::env::var("SCAN_ONLY").is_ok() {
        let rules = Arc::new(Rules::turbopuffer_write());
        let t = Instant::now();
        for _ in 0..20 {
            let mut s = Scanner::new(Arc::clone(&rules));
            for c in b.chunks(64 << 10) {
                black_box(s.feed(black_box(c)).unwrap().bytes().len());
            }
            s.finish().unwrap();
        }
        println!("20 scans: {:.1} ms each", t.elapsed().as_secs_f64() * 50.0);
        return;
    }
    let mib = b.len() as f64 / f64::from(1 << 20);
    let rules = Arc::new(Rules::turbopuffer_write());
    let key: &[u8] = br#""encryption":{"mode":"customer-managed","key_name":"k","encryption_context":{"tenant":"t"}},"#;
    println!("body: {rows} rows, {mib:.1} MiB");
    let mut dst = vec![0_u8; b.len()];
    let ms = best(&mut || dst.copy_from_slice(black_box(&b)));
    println!(
        "copy once:              {ms:7.1} ms  {:5.2} ms/MiB",
        ms / mib
    );
    for chunk in [16 << 10, 64 << 10, 1 << 20] {
        for insert in [false, true] {
            let ms = best(&mut || {
                let mut s = Scanner::with(
                    Arc::clone(&rules),
                    insert.then(|| key.into()),
                    tpx_json::NoSources,
                );
                for c in b.chunks(chunk) {
                    black_box(s.feed(black_box(c)).unwrap().bytes().len());
                }
                s.finish().unwrap();
            });
            println!(
                "scan {:>4} KiB chunks{}: {ms:7.1} ms  {:5.2} ms/MiB",
                chunk >> 10,
                if insert {
                    ", key inserted"
                } else {
                    "              "
                },
                ms / mib
            );
        }
    }
}
