//! `xtask fuzz [target] [--seconds N]`: run the cargo-fuzz targets in `fuzz/`.
//!
//! Every `[[bin]]` in `fuzz/Cargo.toml` is a target, so a new target needs no
//! change here. Each runs for N seconds (default [`SHORT_SECONDS`]) from its
//! saved corpus plus the committed seeds and dictionary. Any crash, panic or
//! timeout fails the run and libFuzzer leaves the input in
//! `fuzz/artifacts/<target>/`.
//!
//! libFuzzer needs a nightly-only instrumentation flag. Rather than a second
//! toolchain, the pinned one builds the targets with `RUSTC_BOOTSTRAP=1`, so
//! the fuzzed code is compiled by the same compiler as everything else. No
//! sanitizer is used: the crates under test forbid `unsafe`, so a sanitizer
//! would only watch `memchr` and `serde_json`, at several times the cost per
//! run. Panics and timeouts are still caught.

use std::path::Path;

use crate::proc::{Outcome, capture, read, run as spawn};

/// Seconds per target for a run on a pull request.
pub const SHORT_SECONDS: u64 = 60;

/// The target names in a cargo-fuzz manifest: the `name` of each `[[bin]]`.
pub fn targets(manifest: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_bin = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_bin = line == "[[bin]]";
        } else if in_bin
            && let Some(v) = line.strip_prefix("name")
            && let Some(v) = v.trim_start().strip_prefix('=')
        {
            out.push(v.trim().trim_matches('"').to_owned());
        }
    }
    out
}

/// The `host:` triple from `rustc -vV`.
pub fn host_triple(version: &str) -> Option<&str> {
    version
        .lines()
        .find_map(|l| l.strip_prefix("host: "))
        .map(str::trim)
}

/// What `xtask fuzz` was asked for.
#[derive(Debug, PartialEq, Eq)]
pub struct Request<'a> {
    /// One target, or every target.
    pub target: Option<&'a str>,
    /// Seconds per target.
    pub seconds: u64,
}

/// Parse the arguments after `fuzz`.
pub fn parse<'a>(args: &[&'a str]) -> Result<Request<'a>, String> {
    let mut req = Request {
        target: None,
        seconds: SHORT_SECONDS,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--seconds" => {
                req.seconds = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .filter(|s| *s > 0)
                    .ok_or("fuzz: --seconds needs a positive number")?;
            }
            t if !t.starts_with('-') && req.target.is_none() => req.target = Some(t),
            other => return Err(format!("fuzz: unexpected argument `{other}`")),
        }
    }
    Ok(req)
}

/// Run the requested targets.
pub fn run(root: &Path, req: &Request<'_>) -> Outcome {
    let dir = root.join("fuzz");
    let all = targets(&read(&dir.join("Cargo.toml"))?);
    let chosen: Vec<&str> = match req.target {
        Some(t) if all.iter().any(|a| a == t) => vec![t],
        Some(t) => {
            return Err(format!(
                "fuzz: no target `{t}`; targets: {}",
                all.join(", ")
            ));
        }
        None => all.iter().map(String::as_str).collect(),
    };
    if capture(root, "cargo", &["fuzz", "--version"]).is_err() {
        return Err("fuzz: cargo-fuzz not found (cargo install cargo-fuzz)".into());
    }
    // cargo-fuzz defaults to the target it was itself built for, which for a
    // prebuilt binary is musl; build for the toolchain's host instead.
    let host = host_triple(&capture(root, "rustc", &["-vV"])?)
        .ok_or("fuzz: `rustc -vV` names no host")?
        .to_owned();
    let env = [("RUSTC_BOOTSTRAP", "1")];
    let time = format!("-max_total_time={}", req.seconds);
    for t in chosen {
        let common = ["--sanitizer", "none", "--target", host.as_str()];
        let mut build = vec!["fuzz", "build", t];
        build.extend(common);
        spawn(&dir, "cargo", &build, &env).map_err(|e| format!("fuzz: {t} did not build\n{e}"))?;
        let corpus = format!("corpus/{t}");
        std::fs::create_dir_all(dir.join(&corpus)).map_err(|e| format!("fuzz: {e}"))?;
        spawn(
            &dir,
            "cargo",
            &[
                "fuzz",
                "run",
                t,
                "--sanitizer",
                "none",
                "--target",
                &host,
                &corpus,
                "seeds",
                "--",
                &time,
                "-dict=json.dict",
            ],
            &env,
        )
        .map_err(|e| {
            format!("fuzz: {t} found a failure; the input is in fuzz/artifacts/{t}/\n{e}")
        })?;
        println!("fuzz: {t} ran {}s with no findings", req.seconds);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::workspace_root;

    #[test]
    fn targets_are_the_bins_of_the_fuzz_manifest() {
        let m = "[package]\nname = \"pkg\"\n\n[[bin]]\nname = \"a\"\npath = \"x\"\n\n[dependencies]\nname = \"no\"\n[[bin]]\nname=\"b\"\n";
        assert_eq!(targets(m), ["a", "b"]);
        let real = targets(&read(&workspace_root().join("fuzz/Cargo.toml")).unwrap());
        assert_eq!(real, ["scan_any", "scan_roundtrip", "route_classify"]);
    }

    #[test]
    fn the_host_triple_comes_from_rustc() {
        let v = "rustc 1.97.0 (2d8144b78 2026-07-07)\nbinary: rustc\nhost: x86_64-unknown-linux-gnu\nrelease: 1.97.0\n";
        assert_eq!(host_triple(v), Some("x86_64-unknown-linux-gnu"));
        assert_eq!(host_triple("rustc 1.97.0"), None);
    }

    #[test]
    fn arguments_choose_a_target_and_a_duration() {
        assert_eq!(
            parse(&[]).unwrap(),
            Request {
                target: None,
                seconds: SHORT_SECONDS
            }
        );
        assert_eq!(
            parse(&["scan_any", "--seconds", "5"]).unwrap(),
            Request {
                target: Some("scan_any"),
                seconds: 5
            }
        );
        assert!(parse(&["--seconds"]).is_err());
        assert!(parse(&["--seconds", "0"]).is_err());
        assert!(parse(&["a", "b"]).is_err());
        assert!(parse(&["--frob"]).is_err());
    }

    #[test]
    fn an_unknown_target_fails_naming_the_real_ones() {
        let err = run(
            &workspace_root(),
            &Request {
                target: Some("nope"),
                seconds: 1,
            },
        )
        .unwrap_err();
        assert!(err.contains("scan_any, scan_roundtrip"), "{err}");
    }
}
