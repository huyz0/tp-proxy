//! `xtask gate <phase>`: the table of what "phase done" means, one row per
//! phase. A phase adds its own row in its pull request; a phase without a row
//! has no gate yet and fails, so nobody can claim one passed.

use std::path::Path;

use crate::proc::{Outcome, read, rel, walk};
use crate::trace;

/// One check in a phase gate.
#[derive(Debug, Clone, Copy)]
pub enum Check {
    /// `cargo xtask ci`.
    Ci,
    /// The phase has a spec under `docs/specs/` with at least one acceptance
    /// id, and every id is traced to a test.
    Traced,
    /// `cargo xtask coverage <crate>` for each crate.
    Coverage(&'static [&'static str]),
    /// At least this many ADRs, numbered from 0001 with no gap, each complete.
    Adrs(usize),
    /// These skills exist and every skill has valid frontmatter.
    Skills(&'static [&'static str]),
    /// These ADRs (by number) are `Status: Accepted` and each records a
    /// `Measured result`, for phases that decide by experiment (P01).
    Measured(&'static [&'static str]),
}

/// The gate table.
pub const GATES: &[(&str, &[Check])] = &[
    (
        "P00",
        &[
            Check::Ci,
            Check::Coverage(&["xtask"]),
            Check::Traced,
            Check::Adrs(15),
            Check::Skills(&["tdd", "spec", "adr", "next-task", "review"]),
        ],
    ),
    // P01 is a spike: its probes need Docker and run with `--ignored`
    // (spikes/p01-envoy), so the gate checks the decisions that record them.
    (
        "P01",
        &[
            Check::Ci,
            Check::Adrs(19),
            Check::Measured(&["0016", "0017", "0018", "0019"]),
        ],
    ),
];

/// Run the gate for `phase`.
pub fn run(
    root: &Path,
    phase: &str,
    ci: &dyn Fn(&Path) -> Outcome,
    cov: &dyn Fn(&Path, &str) -> Outcome,
) -> Outcome {
    let Some((_, checks)) = GATES.iter().find(|(p, _)| *p == phase) else {
        return Err(format!(
            "gate {phase} is not defined: {phase} adds its row to GATES in xtask/src/gates.rs"
        ));
    };
    for check in *checks {
        match check {
            Check::Ci => ci(root)?,
            Check::Coverage(crates) => {
                for c in *crates {
                    cov(root, c)?;
                }
            }
            Check::Traced => traced(root, phase)?,
            Check::Adrs(n) => adrs(root, *n)?,
            Check::Skills(required) => skills(root, required)?,
            Check::Measured(numbers) => measured(root, numbers)?,
        }
    }
    println!("\nxtask: gate {phase} passed");
    Ok(())
}

fn traced(root: &Path, phase: &str) -> Outcome {
    let ids = trace::spec_ids(root)?;
    let prefix = format!("{phase}-AC");
    if !ids.keys().any(|id| id.starts_with(&prefix)) {
        return Err(format!(
            "gate {phase}: no spec under docs/specs/ lists a {prefix}N id"
        ));
    }
    trace::check(root)
}

/// Every ADR file in `docs/decisions`, sorted.
fn adr_files(root: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    walk(&root.join("docs/decisions"), &mut files, &|p| {
        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            n.len() > 5 && n[..4].bytes().all(|b| b.is_ascii_digit()) && n.ends_with(".md")
        })
    });
    files.sort();
    files
}

/// Each ADR is numbered in sequence and has a status and the four sections.
pub fn adrs(root: &Path, at_least: usize) -> Outcome {
    const SECTIONS: &[&str] = &[
        "## Context",
        "## Decision",
        "## Consequences",
        "## Alternatives rejected",
    ];
    let files = adr_files(root);
    let mut errors = Vec::new();
    for (i, f) in files.iter().enumerate() {
        let name = rel(root, f);
        let want = format!("{:04}-", i + 1);
        if !f
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(&want))
        {
            errors.push(format!(
                "  {name}: expected number {want} (no gaps, no reuse)"
            ));
        }
        let text = read(f)?;
        if !text.lines().any(|l| l.starts_with("Status: ")) {
            errors.push(format!("  {name}: no `Status:` line"));
        }
        for s in SECTIONS.iter().filter(|s| !text.contains(**s)) {
            errors.push(format!("  {name}: missing `{s}`"));
        }
    }
    if files.len() < at_least {
        errors.push(format!(
            "  {} ADRs, expected at least {at_least}",
            files.len()
        ));
    }
    if errors.is_empty() {
        println!("adrs: {} records, numbered and complete", files.len());
        Ok(())
    } else {
        Err(format!("adrs:\n{}", errors.join("\n")))
    }
}

/// Each numbered ADR exists, is accepted, and names its measured result.
pub fn measured(root: &Path, numbers: &[&str]) -> Outcome {
    let files = adr_files(root);
    let mut errors = Vec::new();
    for n in numbers {
        let prefix = format!("{n}-");
        let Some(f) = files.iter().find(|f| {
            f.file_name()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.starts_with(&prefix))
        }) else {
            errors.push(format!("  ADR {n} is missing"));
            continue;
        };
        let text = read(f)?;
        if !text.lines().any(|l| l.trim() == "Status: Accepted") {
            errors.push(format!("  {}: not `Status: Accepted`", rel(root, f)));
        }
        if !text.contains("Measured result") {
            errors.push(format!("  {}: names no `Measured result`", rel(root, f)));
        }
    }
    if errors.is_empty() {
        println!(
            "measured: ADRs {} accepted with results",
            numbers.join(", ")
        );
        Ok(())
    } else {
        Err(format!("measured:\n{}", errors.join("\n")))
    }
}

/// The Agent Skills frontmatter rules: `name` equals the directory and is
/// lowercase words joined by hyphens, at most 64 characters; `description` is
/// present, at most 1024 characters, with no angle brackets.
pub fn skills(root: &Path, required: &[&str]) -> Outcome {
    let dir = root.join(".agents/skills");
    let mut errors = Vec::new();
    for r in required {
        if !dir.join(r).join("SKILL.md").is_file() {
            errors.push(format!("  .agents/skills/{r}/SKILL.md is missing"));
        }
    }
    let mut files = Vec::new();
    walk(&dir, &mut files, &|p| {
        p.file_name().is_some_and(|n| n == "SKILL.md")
    });
    files.sort();
    for f in &files {
        let dirname = f
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if let Err(e) = frontmatter(&read(f)?, dirname) {
            errors.push(format!("  {}: {e}", rel(root, f)));
        }
    }
    if errors.is_empty() {
        println!("skills: {} skills with valid frontmatter", files.len());
        Ok(())
    } else {
        Err(format!("skills:\n{}", errors.join("\n")))
    }
}

fn frontmatter(text: &str, dirname: &str) -> Result<(), String> {
    let body = text
        .strip_prefix("---\n")
        .ok_or("must start with a `---` line")?;
    let end = body
        .find("\n---")
        .ok_or("frontmatter is not closed by `---`")?;
    let field = |key: &str| {
        body[..end]
            .lines()
            .find_map(|l| l.strip_prefix(key).map(|v| v.trim().to_owned()))
    };
    let name = field("name:").ok_or("no `name:`")?;
    let valid = !name.is_empty()
        && name.len() <= 64
        && name.split('-').all(|w| {
            !w.is_empty()
                && w.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if !valid {
        return Err(format!(
            "`name: {name}` must be lowercase words joined by hyphens, at most 64 characters"
        ));
    }
    if name != dirname {
        return Err(format!(
            "`name: {name}` must equal its directory `{dirname}`"
        ));
    }
    let desc = field("description:").ok_or("no `description:`")?;
    if desc.is_empty() || desc.len() > 1024 || desc.contains(['<', '>']) {
        return Err("`description:` must be 1 to 1024 characters with no angle brackets".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::testutil::write;

    const ADR: &str = "# T\n\nStatus: Accepted\n\n## Context\n## Decision\n## Consequences\n## Alternatives rejected\n";

    #[test]
    fn an_undefined_phase_fails_and_names_where_to_define_it() {
        let err = run(Path::new("."), "P42", &|_| Ok(()), &|_, _| Ok(())).unwrap_err();
        assert!(err.contains("xtask/src/gates.rs"), "{err}");
    }

    #[test]
    fn p00_gate_runs_every_check_and_stops_at_the_first_failure() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert!(
            run(d, "P00", &|_| Err("ci red".into()), &|_, _| Ok(()))
                .unwrap_err()
                .contains("ci red")
        );
        let err = run(d, "P00", &|_| Ok(()), &|_, _| Ok(())).unwrap_err();
        assert!(
            err.contains("no spec under docs/specs/ lists a P00-ACN id"),
            "{err}"
        );
        write(d, "docs/specs/P00-x/spec.md", "- **P00-AC1** Given x.\n");
        write(d, "xtask/src/lib.rs", "/// P00-AC1\n#[test]\nfn x() {}\n");
        assert!(
            run(d, "P00", &|_| Ok(()), &|_, _| Ok(()))
                .unwrap_err()
                .contains("expected at least 15")
        );
        for i in 1..=15 {
            write(d, &format!("docs/decisions/{i:04}-t.md"), ADR);
        }
        assert!(
            run(d, "P00", &|_| Ok(()), &|_, _| Ok(()))
                .unwrap_err()
                .contains("tdd/SKILL.md is missing")
        );
        for s in ["tdd", "spec", "adr", "next-task", "review"] {
            write(
                d,
                &format!(".agents/skills/{s}/SKILL.md"),
                &format!("---\nname: {s}\ndescription: Use it.\n---\n# x\n"),
            );
        }
        run(d, "P00", &|_| Ok(()), &|_, _| Ok(())).unwrap();
    }

    #[test]
    fn p01_gate_needs_19_adrs_with_0016_to_0019_accepted_and_measured() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for i in 1..=19 {
            write(d, &format!("docs/decisions/{i:04}-t.md"), ADR);
        }
        let err = run(d, "P01", &|_| Ok(()), &|_, _| Ok(())).unwrap_err();
        assert!(
            err.contains("0016-t.md: names no `Measured result`"),
            "{err}"
        );
        let measured_adr = format!("{ADR}Measured result: 1 ms.\n");
        for i in 16..=19 {
            write(d, &format!("docs/decisions/{i:04}-t.md"), &measured_adr);
        }
        write(
            d,
            "docs/decisions/0019-t.md",
            &measured_adr.replace("Accepted", "Proposed"),
        );
        let err = run(d, "P01", &|_| Ok(()), &|_, _| Ok(())).unwrap_err();
        assert!(err.contains("0019-t.md: not `Status: Accepted`"), "{err}");
        write(d, "docs/decisions/0019-t.md", &measured_adr);
        run(d, "P01", &|_| Ok(()), &|_, _| Ok(())).unwrap();
        assert!(
            measured(d, &["0042"])
                .unwrap_err()
                .contains("ADR 0042 is missing")
        );
    }

    #[test]
    fn adrs_must_be_numbered_without_gaps_and_complete() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "docs/decisions/0001-a.md", ADR);
        write(dir.path(), "docs/decisions/0003-c.md", "# C\n## Context\n");
        write(dir.path(), "docs/decisions/README.md", "index");
        let err = adrs(dir.path(), 1).unwrap_err();
        assert!(err.contains("0003-c.md: expected number 0002-"), "{err}");
        assert!(err.contains("0003-c.md: no `Status:` line"), "{err}");
        assert!(
            err.contains("0003-c.md: missing `## Consequences`"),
            "{err}"
        );
        assert!(!err.contains("0001-a.md"), "{err}");
    }

    #[test]
    fn skill_frontmatter_rules() {
        let ok = "---\nname: next-task\ndescription: Pick work.\n---\n";
        assert!(frontmatter(ok, "next-task").is_ok());
        assert!(
            frontmatter("# no frontmatter", "x")
                .unwrap_err()
                .contains("start")
        );
        assert!(
            frontmatter("---\nname: x\n", "x")
                .unwrap_err()
                .contains("closed")
        );
        assert!(
            frontmatter("---\ndescription: d\n---\n", "x")
                .unwrap_err()
                .contains("no `name:`")
        );
        assert!(
            frontmatter("---\nname: Next_Task\ndescription: d\n---\n", "Next_Task")
                .unwrap_err()
                .contains("lowercase")
        );
        assert!(
            frontmatter("---\nname: a\ndescription: d\n---\n", "b")
                .unwrap_err()
                .contains("directory")
        );
        assert!(
            frontmatter("---\nname: a\n---\n", "a")
                .unwrap_err()
                .contains("no `description:`")
        );
        assert!(
            frontmatter("---\nname: a\ndescription: <x>\n---\n", "a")
                .unwrap_err()
                .contains("angle")
        );
    }
}
