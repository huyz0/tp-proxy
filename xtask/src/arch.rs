//! `xtask arch`: crate dependencies point downward only.
//!
//! Each internal crate has a layer. A normal or build dependency must name a
//! crate in a strictly lower layer, so `tpx-core` depends on nothing internal,
//! the pure crates depend only on `tpx-core`, and `tpx-filter` cannot reach the
//! I/O client. Dev dependencies are exempt: tests may use `tpx-testkit`.

use std::path::Path;

use crate::metadata::{Kind, packages};
use crate::proc::Outcome;

/// Layer per internal crate. A new crate fails the check until it is added.
pub const LAYERS: &[(&str, u8)] = &[
    ("tpx-core", 0),
    ("tpx-route", 1),
    ("tpx-json", 1),
    ("tpx-cache", 1),
    ("tpx-filter", 2),
    ("tpx-resolver", 2),
    ("tpx-testkit", 3),
    ("tpx-bench", 3),
    ("tpx-apply", 3),
    ("tpx-extproc", 4),
    ("tpx-bridge", 4),
    ("tpx-replay", 4),
    ("tpx-mock-tpuf", 4),
    ("tpx-mock-resolver", 4),
    ("tpx-module-sdk", 5),
    ("tpx-module", 6),
];

/// Workspace-excluded manifests that are still part of the graph.
pub const EXCLUDED: &[&str] = &[
    "crates/tpx-module-sdk/Cargo.toml",
    "crates/tpx-module/Cargo.toml",
];

fn layer(name: &str) -> Option<u8> {
    LAYERS.iter().find(|(n, _)| *n == name).map(|(_, l)| *l)
}

fn internal(name: &str) -> bool {
    name.starts_with("tpx-")
}

/// Check the workspace at `root` and the excluded crates beside it.
pub fn check(root: &Path) -> Outcome {
    let mut pkgs = packages(&root.join("Cargo.toml"))?;
    for manifest in EXCLUDED {
        let path = root.join(manifest);
        if path.is_file() {
            pkgs.extend(packages(&path)?);
        }
    }
    let mut errors = Vec::new();
    for pkg in pkgs.iter().filter(|p| internal(&p.name)) {
        let Some(own) = layer(&pkg.name) else {
            errors.push(format!(
                "  {} has no layer: add it to LAYERS in xtask/src/arch.rs",
                pkg.name
            ));
            continue;
        };
        for (dep, kind) in &pkg.deps {
            if *kind == Kind::Dev || !internal(dep) {
                continue;
            }
            match layer(dep) {
                Some(l) if l < own => {}
                Some(l) => errors.push(format!(
                    "  {} (layer {own}) depends on {dep} (layer {l}): dependencies point downward only",
                    pkg.name
                )),
                None => errors.push(format!("  {} depends on {dep}, which has no layer", pkg.name)),
            }
        }
    }
    if errors.is_empty() {
        println!("arch: dependencies point downward");
        Ok(())
    } else {
        Err(format!("arch:\n{}", errors.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::testutil::{crate_manifest, write};

    fn workspace(dir: &Path, crates: &[(&str, &[(&str, &str)])]) {
        let members: Vec<String> = crates.iter().map(|(n, _)| format!("\"{n}\"")).collect();
        write(
            dir,
            "Cargo.toml",
            &format!(
                "[workspace]\nresolver = \"3\"\nmembers = [{}]\n",
                members.join(", ")
            ),
        );
        for (name, deps) in crates {
            write(
                dir,
                &format!("{name}/Cargo.toml"),
                &crate_manifest(name, deps),
            );
            write(dir, &format!("{name}/src/lib.rs"), "");
        }
    }

    /// P00-AC3: `tpx-core` depending on `tpx-route` fails `xtask arch`.
    #[test]
    fn p00_ac3_core_depending_on_route_fails() {
        let dir = tempfile::tempdir().unwrap();
        workspace(
            dir.path(),
            &[
                ("tpx-core", &[("tpx-route", "../tpx-route")]),
                ("tpx-route", &[]),
            ],
        );
        let err = check(dir.path()).unwrap_err();
        assert!(
            err.contains("tpx-core (layer 0) depends on tpx-route"),
            "{err}"
        );
    }

    #[test]
    fn downward_dependencies_and_dev_edges_pass() {
        let dir = tempfile::tempdir().unwrap();
        workspace(
            dir.path(),
            &[
                ("tpx-core", &[]),
                ("tpx-route", &[("tpx-core", "../tpx-core")]),
            ],
        );
        assert!(check(dir.path()).is_ok());
    }

    #[test]
    fn filter_cannot_reach_the_io_client_and_new_crates_need_a_layer() {
        let dir = tempfile::tempdir().unwrap();
        workspace(
            dir.path(),
            &[
                ("tpx-filter", &[("tpx-resolver", "../tpx-resolver")]),
                ("tpx-resolver", &[]),
                ("tpx-new", &[]),
            ],
        );
        let err = check(dir.path()).unwrap_err();
        assert!(
            err.contains("tpx-filter (layer 2) depends on tpx-resolver"),
            "{err}"
        );
        assert!(err.contains("tpx-new has no layer"), "{err}");
    }

    #[test]
    fn the_real_workspace_passes() {
        check(&crate::proc::workspace_root()).unwrap();
    }
}
