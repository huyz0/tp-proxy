//! `xtask crypto-free`: the crates that ship inside Envoy link no TLS or
//! crypto library. TLS is Envoy's, KMS calls are turbopuffer's (ADR 0008), so
//! a crypto crate here is either a mistake or a FIPS obligation nobody chose.
//!
//! A digest used for cache fingerprints is not wire crypto and is allowed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::arch::EXCLUDED;
use crate::metadata::{Kind, linked_graph, packages};
use crate::proc::Outcome;

/// Crates that end up inside the Envoy worker.
pub const SHIPPED: &[&str] = &[
    "tpx-core",
    "tpx-route",
    "tpx-json",
    "tpx-cache",
    "tpx-filter",
    "tpx-module-sdk",
    "tpx-module",
];

/// TLS stacks, crypto providers and KMS clients, matched by exact name or by
/// prefix (a trailing `*`).
pub const FORBIDDEN: &[&str] = &[
    "rustls",
    "rustls-*",
    "tokio-rustls",
    "hyper-rustls",
    "ring",
    "aws-lc-*",
    "openssl",
    "openssl-*",
    "boring",
    "boring-*",
    "native-tls",
    "tokio-native-tls",
    "aead",
    "aes",
    "aes-*",
    "chacha20*",
    "webpki*",
    "security-framework",
    "schannel",
    "aws-sdk-kms",
    "google-cloud-kms*",
];

fn forbidden(name: &str) -> bool {
    FORBIDDEN.iter().any(|f| match f.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == *f,
    })
}

/// The first forbidden crate reachable from `start`, with the path to it.
fn find(graph: &BTreeMap<String, Vec<String>>, start: &str) -> Option<Vec<String>> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![vec![start.to_owned()]];
    while let Some(path) = stack.pop() {
        let last = path.last()?.clone();
        if forbidden(&last) {
            return Some(path);
        }
        if !seen.insert(last.clone()) {
            continue;
        }
        for next in graph.get(&last).into_iter().flatten() {
            let mut p = path.clone();
            p.push(next.clone());
            stack.push(p);
        }
    }
    None
}

/// Check every shipped crate's linked dependency tree. Excluded crates are not
/// resolved (that needs the Envoy SDK); their direct dependencies are checked
/// by name and their internal ones through the workspace graph.
pub fn check(root: &Path) -> Outcome {
    let mut graph = linked_graph(&root.join("Cargo.toml"))?;
    for manifest in EXCLUDED {
        let path = root.join(manifest);
        if !path.is_file() {
            continue;
        }
        for pkg in packages(&path)? {
            let linked = pkg
                .deps
                .into_iter()
                .filter(|(_, k)| *k == Kind::Normal)
                .map(|(n, _)| n);
            graph.entry(pkg.name).or_default().extend(linked);
        }
    }
    let mut errors = Vec::new();
    for krate in SHIPPED.iter().filter(|k| graph.contains_key(**k)) {
        if let Some(path) = find(&graph, krate) {
            errors.push(format!("  {}", path.join(" -> ")));
        }
    }
    if errors.is_empty() {
        println!("crypto-free: shipped crates link no TLS, crypto or KMS crate");
        Ok(())
    } else {
        Err(format!(
            "crypto-free: shipped crates must not link TLS, crypto or KMS crates (ADR 0008):\n{}",
            errors.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::testutil::{crate_manifest, write};

    /// P00-AC4: `tpx-filter` depending on `rustls` fails `xtask crypto-free`.
    /// The `rustls` here is a local stand-in so the test runs offline; the
    /// check matches by crate name, as it would for the real one.
    #[test]
    fn p00_ac4_filter_depending_on_rustls_fails() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(
            d,
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"tpx-filter\", \"tpx-cache\", \"rustls\"]\n",
        );
        write(
            d,
            "tpx-filter/Cargo.toml",
            &crate_manifest("tpx-filter", &[("tpx-cache", "../tpx-cache")]),
        );
        write(
            d,
            "tpx-cache/Cargo.toml",
            &crate_manifest("tpx-cache", &[("rustls", "../rustls")]),
        );
        write(d, "rustls/Cargo.toml", &crate_manifest("rustls", &[]));
        for c in ["tpx-filter", "tpx-cache", "rustls"] {
            write(d, &format!("{c}/src/lib.rs"), "");
        }
        let err = check(d).unwrap_err();
        assert!(err.contains("tpx-filter -> tpx-cache -> rustls"), "{err}");
    }

    #[test]
    fn excluded_module_with_a_tls_dependency_fails() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(
            d,
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/tpx-core\"]\n",
        );
        write(
            d,
            "crates/tpx-core/Cargo.toml",
            &crate_manifest("tpx-core", &[]),
        );
        write(d, "crates/tpx-core/src/lib.rs", "");
        let module = format!(
            "{}[workspace]\n",
            crate_manifest("tpx-module", &[("native-tls", "../native-tls")])
        );
        write(d, "crates/tpx-module/Cargo.toml", &module);
        write(d, "crates/tpx-module/src/lib.rs", "");
        write(
            d,
            "crates/native-tls/Cargo.toml",
            &crate_manifest("native-tls", &[]),
        );
        write(d, "crates/native-tls/src/lib.rs", "");
        let err = check(d).unwrap_err();
        assert!(err.contains("tpx-module -> native-tls"), "{err}");
    }

    #[test]
    fn forbidden_matches_names_and_prefixes_only() {
        assert!(forbidden("rustls"));
        assert!(forbidden("aws-lc-sys"));
        assert!(forbidden("google-cloud-kms-v1"));
        assert!(!forbidden("sha2"));
        assert!(!forbidden("ringbuf"));
        assert!(forbidden("aead"));
        assert!(forbidden("chacha20poly1305"));
        assert!(!forbidden("aesthetic"));
    }

    #[test]
    fn the_real_workspace_passes() {
        check(&crate::proc::workspace_root()).unwrap();
    }
}
