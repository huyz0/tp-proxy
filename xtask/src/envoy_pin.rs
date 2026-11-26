//! `xtask envoy-pin`: every place that names the Envoy release names
//! [`ENVOY_VERSION`] (P18, M16 of the review). The module links the SDK of
//! one release and its `unsafe` relies on that release's internals, so a
//! file left on an old version is a broken build or, worse, a module
//! loaded into an Envoy it was not checked against. An upgrade changes
//! the constant, then every file this names, then re-reads the notes in
//! `crates/tpx-module-sdk/src/stream.rs` (docs/guide/operations.md has
//! the checklist).

use std::path::Path;

use crate::proc::Outcome;
use crate::release::ENVOY_VERSION;

/// Files that pin the Envoy release, each at least once.
pub const PINNED: &[&str] = &[
    "crates/tpx-module/Cargo.toml",
    "crates/tpx-module-sdk/Cargo.toml",
    "crates/tpx-testkit/src/services.rs",
    "deploy/docker/module.Dockerfile",
    "deploy/compose/docker-compose.yml",
    ".github/workflows/release.yml",
    "docs/guide/deploy.md",
];

/// Every `vX.Y` or `vX.Y.Z` on a line of `text` that names Envoy.
fn versions(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if !line.to_ascii_lowercase().contains("envoy") {
            continue;
        }
        let b = line.as_bytes();
        let mut i = 0;
        while i < b.len() {
            let starts = b[i] == b'v'
                && b.get(i + 1).is_some_and(u8::is_ascii_digit)
                && (i == 0 || !b[i - 1].is_ascii_alphanumeric());
            if starts {
                let end = (i + 1..b.len())
                    .find(|&j| !(b[j].is_ascii_digit() || b[j] == b'.'))
                    .unwrap_or(b.len());
                let v = line[i..end].trim_end_matches('.');
                if v.matches('.').count() >= 1 {
                    out.push((n + 1, v.to_owned()));
                }
                i = end;
            } else {
                i += 1;
            }
        }
    }
    out
}

/// The drift in one file: each version that is not `want` (or its
/// `vX.Y`), and whether the file pins none at all.
fn judge(path: &str, text: &str, want: &str) -> Vec<String> {
    let minor = want.rsplit_once('.').map_or(want, |(m, _)| m);
    let found = versions(text);
    let mut bad: Vec<String> = found
        .iter()
        .filter(|(_, v)| v != want && v != minor)
        .map(|(n, v)| format!("  {path}:{n}: {v}, not {want}"))
        .collect();
    if found.is_empty() {
        bad.push(format!("  {path}: names no Envoy version"));
    }
    bad
}

/// Run the check over [`PINNED`].
pub fn check(root: &Path) -> Outcome {
    let mut bad = Vec::new();
    for path in PINNED {
        let text = std::fs::read_to_string(root.join(path)).map_err(|e| format!("{path}: {e}"))?;
        bad.extend(judge(path, &text, ENVOY_VERSION));
    }
    if bad.is_empty() {
        println!("envoy-pin: {} files on Envoy {ENVOY_VERSION}", PINNED.len());
        Ok(())
    } else {
        Err(format!(
            "envoy-pin: Envoy versions that drift:\n{}",
            bad.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P18-AC7: a file left on another Envoy release, or naming none, is
    /// found; a non-Envoy image's tag on another line is not.
    #[test]
    fn p18_ac7_a_drifted_envoy_version_is_found() {
        let want = "v1.37.0";
        let good = "FROM mirror.gcr.io/envoyproxy/envoy:v1.37.0\n# Stock Envoy v1.37\nimage: redpanda:v24.3.1\n";
        assert!(judge("f", good, want).is_empty());
        let old = "image: mirror.gcr.io/envoyproxy/envoy:v1.36.2\n";
        assert_eq!(judge("f", old, want), ["  f:1: v1.36.2, not v1.37.0"]);
        assert_eq!(judge("f", "nothing here\n", want).len(), 1);
    }

    #[test]
    fn the_tree_is_on_one_envoy_release() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        check(&root).unwrap();
    }
}
