//! Instruction-count cases for the request-side hot path, run under
//! valgrind by `cargo xtask bench`.
//!
//! `instructions <case> <iterations>` runs one case that many times. xtask
//! runs each case at 0 and at N iterations and divides the difference by N,
//! so process start-up cancels out. `instructions --list` prints the cases.
//! Any other invocation (such as `cargo bench`) runs each case once.

use std::hint::black_box;
use std::process::ExitCode;

use tpx_core::{ListPrefix, PhysicalNamespace, Route};
use tpx_route::{classify, rewrite_list_path, rewrite_path};

struct Inputs {
    physical: PhysicalNamespace,
    prefix: ListPrefix,
}

type Case = (&'static str, fn(&Inputs));

const CASES: &[Case] = &[
    ("classify_query", |_| {
        black_box(classify(
            black_box("POST"),
            black_box("/v2/namespaces/orders/query"),
        ));
    }),
    ("classify_poll_operation", |_| {
        black_box(classify(
            black_box("GET"),
            black_box("/v1/namespaces/orders/operations/tpuf-abc123"),
        ));
    }),
    ("classify_list", |_| {
        black_box(classify(
            black_box("GET"),
            black_box("/v1/namespaces?prefix=a"),
        ));
    }),
    ("classify_unknown", |_| {
        black_box(classify(
            black_box("GET"),
            black_box("/v1/namespaces/orders/export"),
        ));
    }),
    ("rewrite_query", |i| {
        black_box(rewrite_path(
            black_box(Route::Query),
            black_box("/v2/namespaces/orders/query?x=1"),
            black_box(&i.physical),
        ));
    }),
    ("rewrite_list", |i| {
        black_box(rewrite_list_path(
            black_box("/v1/namespaces?page_size=10&prefix=foo&cursor=c"),
            black_box(&i.prefix),
        ));
    }),
];

fn main() -> ExitCode {
    let (Ok(physical), Ok(prefix)) = (
        PhysicalNamespace::parse("t_acme__orders"),
        ListPrefix::parse("t_acme__"),
    ) else {
        return ExitCode::FAILURE;
    };
    let inputs = Inputs { physical, prefix };
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--list" => {
            for (name, _) in CASES {
                println!("{name}");
            }
            ExitCode::SUCCESS
        }
        [case, n] => {
            let (Some((_, f)), Ok(n)) = (CASES.iter().find(|(c, _)| c == case), n.parse::<u64>())
            else {
                eprintln!("usage: instructions <case> <iterations> | --list");
                return ExitCode::from(2);
            };
            for _ in 0..n {
                f(&inputs);
            }
            ExitCode::SUCCESS
        }
        _ => {
            for (_, f) in CASES {
                f(&inputs);
            }
            ExitCode::SUCCESS
        }
    }
}
