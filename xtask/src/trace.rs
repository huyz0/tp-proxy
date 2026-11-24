//! `xtask trace`: every acceptance criterion in a spec has a test.
//!
//! A criterion is a list item that opens with its id in bold,
//! `- **P07-AC3** Given ...`. Each one listed under `docs/specs/` must appear in at least
//! one test function name (`p07_ac3_...`) or doc comment (`/// P07-AC3: ...`)
//! somewhere in the Rust sources. This is the defence against docs claiming
//! behaviour that no test checks.

use std::collections::BTreeMap;
use std::path::Path;

use crate::proc::{Outcome, read, rel, rust_sources, walk};

/// Acceptance ids in `text`: `P` two digits `-AC` digits.
pub fn ids(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    for (i, _) in text.match_indices("-AC") {
        if i < 3 || b[i - 3] != b'P' || !b[i - 2].is_ascii_digit() || !b[i - 1].is_ascii_digit() {
            continue;
        }
        let digits: String = text[i + 3..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if !digits.is_empty() {
            out.push(format!("{}-AC{digits}", &text[i - 3..i]));
        }
    }
    out
}

/// The id a criterion line declares: `- **PNN-ACN**` at the start of the line.
/// Ids mentioned anywhere else are references, not criteria.
pub fn declared(line: &str) -> Option<String> {
    let rest = line.trim_start().strip_prefix("- **")?;
    let id = rest.split("**").next()?;
    (ids(id).first().map(String::as_str) == Some(id)).then(|| id.to_owned())
}

/// Every acceptance id in the specs, with the file that lists it first.
pub fn spec_ids(root: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut files = Vec::new();
    walk(&root.join("docs/specs"), &mut files, &|p| {
        p.extension().is_some_and(|e| e == "md")
    });
    files.sort();
    let mut out = BTreeMap::new();
    for f in files {
        for id in read(&f)?.lines().filter_map(declared) {
            out.entry(id).or_insert_with(|| rel(root, &f));
        }
    }
    Ok(out)
}

/// Whether `src` names `id` in a test function or a doc comment.
pub fn traced_in(src: &str, id: &str) -> bool {
    let snake = id.to_ascii_lowercase().replace('-', "_");
    src.lines().map(str::trim).any(|line| {
        let is_doc =
            line.starts_with("///") || line.starts_with("//!") || line.starts_with("#[doc");
        (is_doc && has_token(line, id)) || (line.contains("fn ") && has_token(line, &snake))
    })
}

/// `needle` occurs in `hay` and is not followed by another digit, so `AC1`
/// does not match `AC12`.
fn has_token(hay: &str, needle: &str) -> bool {
    hay.match_indices(needle).any(|(i, _)| {
        !hay[i + needle.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    })
}

/// Fail naming each untraced id and the spec that lists it.
pub fn check(root: &Path) -> Outcome {
    let wanted = spec_ids(root)?;
    let mut sources = Vec::new();
    for path in rust_sources(root) {
        sources.push(read(&path)?);
    }
    let missing: Vec<String> = wanted
        .iter()
        .filter(|(id, _)| !sources.iter().any(|s| traced_in(s, id)))
        .map(|(id, file)| format!("  {id} (listed in {file})"))
        .collect();
    if missing.is_empty() {
        println!("trace: all {} acceptance ids have a test", wanted.len());
        Ok(())
    } else {
        Err(format!(
            "trace: acceptance ids with no test naming them (name a test `pNN_acN_...` or add `/// PNN-ACN` to it):\n{}",
            missing.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::testutil::write;

    /// P00-AC6: a spec listing `P99-AC1` and no test naming it fails `xtask trace`.
    #[test]
    fn p00_ac6_untraced_acceptance_id_fails() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "docs/specs/P99-x/spec.md",
            "- **P99-AC1** Given a, when b, then c.\n",
        );
        write(
            dir.path(),
            "crates/a/src/lib.rs",
            "#[test]\nfn unrelated() {}\n",
        );
        let err = check(dir.path()).unwrap_err();
        assert!(
            err.contains("P99-AC1 (listed in docs/specs/P99-x/spec.md)"),
            "{err}"
        );
        write(
            dir.path(),
            "crates/a/src/lib.rs",
            "#[test]\nfn p99_ac1_does_the_thing() {}\n",
        );
        assert!(check(dir.path()).is_ok());
    }

    #[test]
    fn doc_comments_count_and_numbers_do_not_prefix_match() {
        assert!(traced_in(
            "    /// P07-AC3: the cap holds\n    #[test]\n",
            "P07-AC3"
        ));
        assert!(!traced_in("/// P07-AC31\n", "P07-AC3"));
        assert!(!traced_in("fn p07_ac31_x() {}\n", "p07_ac3"));
        assert!(!traced_in("// P07-AC3 in a plain comment\n", "P07-AC3"));
        assert!(traced_in("fn p07_ac3_x() {}\n", "P07-AC3"));
    }

    #[test]
    fn only_bold_list_items_declare_criteria() {
        assert_eq!(
            declared("- **P07-AC3** Given a").as_deref(),
            Some("P07-AC3")
        );
        assert_eq!(
            declared("  - **P07-AC3** nested").as_deref(),
            Some("P07-AC3")
        );
        assert_eq!(declared("Given `P99-AC1` in a sentence"), None);
        assert_eq!(declared("- **Note** P07-AC3"), None);
        assert_eq!(declared("- **P07-AC3 extra** x"), None);
    }

    #[test]
    fn ids_are_parsed_strictly() {
        assert_eq!(
            ids("P00-AC1, P12-AC10 and XP-AC1 PA0-AC1 P01-ACx"),
            vec!["P00-AC1", "P12-AC10"]
        );
    }

    #[test]
    fn the_real_workspace_passes() {
        check(&crate::proc::workspace_root()).unwrap();
    }
}
