//! `xtask mutants [crate]`: cargo-mutants over the pure crates (P12).
//!
//! Each surviving mutant is a change to the code that no test noticed. A
//! survivor either gets a test or is triaged in [`TRIAGE`] with the reason
//! it is equivalent or not worth a test. The run fails on any survivor not
//! triaged there, so the nightly job catches tests that stop meaning
//! something. Survivors are matched by file and description, not line, so
//! an edit above one does not untriage it.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use crate::proc::{Outcome, on_path, read};

/// The crates mutated by default: the pure ones, where the logic lives.
pub const PURE: &[&str] = &[
    "tpx-core",
    "tpx-route",
    "tpx-json",
    "tpx-cache",
    "tpx-filter",
];

/// Where survivors are triaged.
pub const TRIAGE: &str = "docs/product/mutants.md";

/// A survivor's key: `file: description`, its line and column dropped.
/// `crates/a/src/x.rs:12:5: replace f -> bool with true` gives
/// `crates/a/src/x.rs: replace f -> bool with true`.
#[must_use]
pub fn key(line: &str) -> Option<String> {
    let line = line.trim();
    let (file, rest) = line.split_once(".rs:")?;
    let (_, rest) = rest.split_once(':')?;
    let desc = rest.split_once(": ").map_or(rest, |(_, d)| d);
    let desc = desc
        .trim_start_matches(|c: char| c.is_ascii_digit() || c == ':')
        .trim();
    (!desc.is_empty()).then(|| format!("{file}.rs: {desc}"))
}

/// The keys `missed.txt` lists.
#[must_use]
pub fn survivors(missed: &str) -> BTreeSet<String> {
    missed.lines().filter_map(key).collect()
}

/// The keys triaged in the triage document: each a bullet holding one key
/// in backticks, `` - `crates/a/src/x.rs: replace ...` reason``.
#[must_use]
pub fn triaged(doc: &str) -> BTreeSet<String> {
    doc.lines()
        .filter_map(|l| l.trim_start().strip_prefix("- `"))
        .filter_map(|l| l.split_once('`').map(|(k, _)| k.trim().to_owned()))
        .collect()
}

/// Survivors not in the triage, in order.
#[must_use]
pub fn untriaged(found: &BTreeSet<String>, triage: &BTreeSet<String>) -> Vec<String> {
    found.difference(triage).cloned().collect()
}

/// Run cargo-mutants on `krate` and return its survivors.
fn mutate(root: &Path, krate: &str) -> Result<BTreeSet<String>, String> {
    let out = root.join("target/mutants").join(krate);
    std::fs::create_dir_all(&out)
        .map_err(|e| format!("mutants: cannot create {}: {e}", out.display()))?;
    let out_s = out.to_string_lossy().into_owned();
    println!("+ cargo mutants --package {krate} --output {out_s}");
    // Exit 2 means survivors, which are read below; 0 none; anything else
    // is a failed run.
    let status = Command::new("cargo")
        .current_dir(root)
        .args([
            "mutants",
            "--package",
            krate,
            "--no-shuffle",
            "--timeout-multiplier",
            "3",
            "--output",
            &out_s,
        ])
        .status()
        .map_err(|e| format!("mutants: failed to spawn cargo mutants: {e}"))?;
    match status.code() {
        Some(0 | 2 | 3) => {}
        _ => {
            return Err(format!(
                "mutants: cargo mutants on {krate} failed ({status})"
            ));
        }
    }
    let missed = out.join("mutants.out/missed.txt");
    Ok(if missed.is_file() {
        survivors(&read(&missed)?)
    } else {
        BTreeSet::new()
    })
}

/// Mutate `only`, or every pure crate, and fail on untriaged survivors.
pub fn run(root: &Path, only: Option<&str>) -> Outcome {
    if !on_path("cargo-mutants") {
        return Err(
            "mutants: cargo-mutants not found (cargo install cargo-mutants --locked)".into(),
        );
    }
    let crates: Vec<&str> = only.map_or_else(|| PURE.to_vec(), |c| vec![c]);
    let triage = triaged(&read(&root.join(TRIAGE))?);
    let mut new = Vec::new();
    for c in crates {
        let found = mutate(root, c)?;
        let fresh = untriaged(&found, &triage);
        println!(
            "mutants: {c}: {} survivor(s), {} untriaged",
            found.len(),
            fresh.len()
        );
        new.extend(fresh);
    }
    if new.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "mutants: survivors not triaged in {TRIAGE} (add a test, or a bullet saying why not):\n{}",
            new.iter()
                .map(|k| format!("  - `{k}`"))
                .collect::<Vec<_>>()
                .join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_survivor_is_keyed_by_file_and_description() {
        assert_eq!(
            key("crates/tpx-route/src/classify.rs:45:9: replace classify -> Option<Classified<'a>> with None"),
            Some("crates/tpx-route/src/classify.rs: replace classify -> Option<Classified<'a>> with None".into())
        );
        assert_eq!(key("not a survivor"), None);
        assert_eq!(key("crates/a/src/x.rs:1:2: "), None);
    }

    #[test]
    fn only_untriaged_survivors_are_reported() {
        let missed = "crates/a/src/x.rs:3:1: replace f -> bool with true\n\
                      crates/a/src/x.rs:9:5: replace + with - in g\n";
        let doc = "# Triage\n\n- `crates/a/src/x.rs: replace f -> bool with true` equivalent: f is only a hint\n";
        let found = survivors(missed);
        assert_eq!(found.len(), 2);
        let fresh = untriaged(&found, &triaged(doc));
        assert_eq!(fresh, ["crates/a/src/x.rs: replace + with - in g"]);
    }

    #[test]
    fn the_triage_document_exists_and_parses() {
        let root = crate::proc::workspace_root();
        let doc = read(&root.join(TRIAGE)).unwrap();
        for k in triaged(&doc) {
            assert!(k.starts_with("crates/") && k.contains(".rs: "), "{k}");
        }
    }
}
