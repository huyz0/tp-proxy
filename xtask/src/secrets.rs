//! `xtask secrets`: no result of `expose()` reaches a formatting macro.
//!
//! `SecretString` (tpx-core) cannot be printed, so the one route from a secret
//! to a log is `expose()`. This check finds every formatting or logging macro
//! whose arguments call `expose()` directly or name a variable bound from it in
//! the same file. It is a static half; the e2e log scan (P02) is the other.
//!
//! In the ext_proc service (P12) it also refuses `Debug` formatting outside
//! test code: the response protos carry the upstream key in a header
//! mutation's `raw_value`, and prost derives a `Debug` that prints it. A line
//! that formats something else with `:?` says so with `// not-a-proto:`.

use std::path::Path;

use crate::proc::{Outcome, read, rel, rust_sources};

/// Macros whose arguments can end up in text someone reads.
pub const FORMATTING: &[&str] = &[
    "format",
    "format_args",
    "print",
    "println",
    "eprint",
    "eprintln",
    "write",
    "writeln",
    "panic",
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "unreachable",
    "todo",
    "unimplemented",
    "dbg",
    "trace",
    "debug",
    "info",
    "warn",
    "error",
    "event",
    "span",
    "trace_span",
    "debug_span",
    "info_span",
    "warn_span",
    "error_span",
    "log",
    "anyhow",
    "bail",
    "ensure",
];

const EXPOSE: &str = ".expose()";

/// Where the response protos are built, and so where `Debug` is refused.
const PROTO_CRATE: &str = "crates/tpx-extproc/src";

/// The marker that lets a line format a non-proto value with `:?`.
const NOT_A_PROTO: &str = "// not-a-proto:";

/// Check every crate under `root/crates`.
pub fn check(root: &Path) -> Outcome {
    let mut hits = Vec::new();
    for path in rust_sources(&root.join("crates")) {
        let src = read(&path)?;
        let name = rel(root, &path);
        for (line, why) in scan(&src) {
            hits.push(format!("  {name}:{line}: {why}"));
        }
        if name.starts_with(PROTO_CRATE) && !name.ends_with("_tests.rs") {
            for (line, why) in proto_debug(&src) {
                hits.push(format!("  {name}:{line}: {why}"));
            }
        }
    }
    if hits.is_empty() {
        println!("secrets: no exposed secret reaches a formatting macro");
        Ok(())
    } else {
        Err(format!(
            "secrets: an exposed secret reaches a formatting macro (docs/standards/security.md):\n{}",
            hits.join("\n")
        ))
    }
}

/// Every offending macro in `src`, as (line number, reason).
pub fn scan(src: &str) -> Vec<(usize, String)> {
    let code = strip_line_comments(src);
    let tainted = bound_from_expose(&code);
    let mut hits = Vec::new();
    for (start, name, args) in macro_calls(&code) {
        let line = code[..start].matches('\n').count() + 1;
        if args.contains(EXPOSE) {
            hits.push((line, format!("`{name}!` formats an `expose()` result")));
        } else if let Some(var) = tainted.iter().find(|v| contains_word(args, v)) {
            hits.push((
                line,
                format!("`{name}!` formats `{var}`, bound from `expose()`"),
            ));
        }
    }
    hits
}

/// Every formatting macro in `src`'s non-test code that formats with
/// `Debug` (`:?`, or `dbg!`) on a line without [`NOT_A_PROTO`].
pub fn proto_debug(src: &str) -> Vec<(usize, String)> {
    let body = src.find("#[cfg(test)]").map_or(src, |i| &src[..i]);
    let code = strip_line_comments(body);
    let raw: Vec<&str> = body.lines().collect();
    let mut hits = Vec::new();
    for (start, name, args) in macro_calls(&code) {
        if !(debug_args(args) || name == "dbg") {
            continue;
        }
        let first = code[..start].matches('\n').count();
        let last = first + args.matches('\n').count();
        let marked = raw
            .get(first..=last.min(raw.len().saturating_sub(1)))
            .is_some_and(|ls| ls.iter().any(|l| l.contains(NOT_A_PROTO)));
        if !marked {
            hits.push((
                first + 1,
                format!("`{name}!` formats with Debug, which prints a proto's raw_value; mark a non-proto with `{NOT_A_PROTO}`"),
            ));
        }
    }
    for (i, l) in code.lines().enumerate() {
        let attr = l.trim_start();
        if attr.starts_with("#[error(") && (attr.contains("?}") || attr.contains(":?")) {
            let marked = raw.get(i).is_some_and(|r| r.contains(NOT_A_PROTO));
            if !marked {
                hits.push((
                    i + 1,
                    format!("`#[error]` formats with Debug, which prints a proto's raw_value; mark a non-proto with `{NOT_A_PROTO}`"),
                ));
            }
        }
    }
    hits.sort();
    hits
}

/// Macro arguments that format something with Debug: `{x:?}`, `{x:#?}`, or
/// tracing's `?x` and `field = ?x` sigils.
fn debug_args(args: &str) -> bool {
    if args.contains(":?") || args.contains(":#?") {
        return true;
    }
    let b = args.as_bytes();
    b.iter().enumerate().any(|(i, &c)| {
        let before = b[..i].iter().rev().find(|x| !x.is_ascii_whitespace());
        c == b'?'
            && matches!(before, None | Some(b'(' | b',' | b'='))
            && b.get(i + 1)
                .is_some_and(|n| n.is_ascii_alphabetic() || *n == b'_' || *n == b'(')
    })
}

fn strip_line_comments(src: &str) -> String {
    src.lines()
        .map(|l| match l.find("//") {
            Some(i) if !l[..i].contains('"') => &l[..i],
            _ => l,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Names bound by `let <name> = ... .expose() ...;`.
fn bound_from_expose(code: &str) -> Vec<String> {
    let mut names = Vec::new();
    for stmt in code.split(';') {
        let Some(let_at) = find_word(stmt, "let") else {
            continue;
        };
        let rest = &stmt[let_at + 3..];
        let Some(eq) = rest.find('=') else { continue };
        if !rest[eq..].contains(EXPOSE) {
            continue;
        }
        let pattern = rest[..eq].split(':').next().unwrap_or_default();
        let name = pattern.trim().trim_start_matches("mut ").trim();
        if !name.is_empty() && name.chars().all(is_ident) {
            names.push(name.to_owned());
        }
    }
    names
}

/// Every `name!(...)`, `name![...]` or `name!{...}` with a formatting name, as
/// (byte offset, name, argument text).
fn macro_calls(code: &str) -> Vec<(usize, &'static str, &str)> {
    let bytes = code.as_bytes();
    let mut out = Vec::new();
    for (bang, _) in code.match_indices('!') {
        let start = code[..bang]
            .rfind(|c: char| !is_ident(c))
            .map_or(0, |i| i + 1);
        let Some(name) = FORMATTING.iter().find(|m| **m == &code[start..bang]) else {
            continue;
        };
        let open = code[bang + 1..]
            .find(|c: char| !c.is_whitespace())
            .map(|i| bang + 1 + i);
        let Some(open) = open.filter(|&i| matches!(bytes[i], b'(' | b'[' | b'{')) else {
            continue;
        };
        let end = matching(bytes, open).unwrap_or(code.len());
        out.push((start, *name, &code[open..end]));
    }
    out
}

/// Index of the bracket closing the one at `open`, skipping string contents.
fn matching(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_str = false;
    let mut i = open;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\\' {
                i += 1;
            } else if b == b'"' {
                in_str = false;
            }
        } else if b == b'"' {
            in_str = true;
        } else if matches!(b, b'(' | b'[' | b'{') {
            depth += 1;
        } else if matches!(b, b')' | b']' | b'}') {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    None
}

fn is_ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn find_word(hay: &str, word: &str) -> Option<usize> {
    hay.match_indices(word).map(|(i, _)| i).find(|&i| {
        let before = hay[..i].chars().next_back().is_none_or(|c| !is_ident(c));
        let after = hay[i + word.len()..]
            .chars()
            .next()
            .is_none_or(|c| !is_ident(c));
        before && after
    })
}

fn contains_word(hay: &str, word: &str) -> bool {
    find_word(hay, word).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::testutil::write;

    /// P00-AC5: `format!("{}", s.expose())` in a crate fails `xtask secrets`.
    #[test]
    fn p00_ac5_formatting_an_exposed_secret_fails() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "crates/tpx-core/src/lib.rs",
            "fn f(s: &S) -> String {\n    format!(\"{}\", s.expose())\n}\n",
        );
        let err = check(dir.path()).unwrap_err();
        assert!(
            err.contains("crates/tpx-core/src/lib.rs:2: `format!`"),
            "{err}"
        );
    }

    #[test]
    fn a_variable_bound_from_expose_is_tainted_even_inline() {
        let src = "let key = grant.api_key.expose();\ntracing::info!(\"key={key}\");\n";
        let hits = scan(src);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, 2);
        assert!(hits[0].1.contains("`key`"));
        let src = "let mut k: &str = s.expose();\nwrite!(f, \"{}\", k)?;\n";
        assert_eq!(scan(src).len(), 1);
    }

    #[test]
    fn exposing_into_a_header_or_comment_passes() {
        let src = "// format!(\"{}\", s.expose()) would be wrong\n\
                   headers.set(\"authorization\", s.expose());\n\
                   let keyring = 1;\n\
                   info!(\"len={}\", keyring);\n\
                   info!(\"no secret here: {}\", \"a ( ] string\");\n";
        assert!(scan(src).is_empty(), "{:?}", scan(src));
    }

    #[test]
    fn non_formatting_macros_and_bare_bangs_are_ignored() {
        let src = "let x = !flag;\nvec![s.expose()];\nmy_info!(s.expose());\n";
        assert!(scan(src).is_empty(), "{:?}", scan(src));
    }

    #[test]
    fn debug_formatting_in_the_extproc_service_is_refused_unless_marked() {
        let dir = tempfile::tempdir().unwrap();
        let bad = "fn f(r: &ProcessingResponse) {\n    tracing::warn!(\"sent {r:?}\");\n}\n";
        write(dir.path(), "crates/tpx-extproc/src/service.rs", bad);
        let err = check(dir.path()).unwrap_err();
        assert!(
            err.contains("crates/tpx-extproc/src/service.rs:2: `warn!` formats with Debug"),
            "{err}"
        );
        // Marked, in test code, in a test file or in another crate, it passes.
        let marked =
            "fn f(v: &str) -> String {\n    format!(\"{v:?}\") // not-a-proto: a flag\n}\n";
        write(dir.path(), "crates/tpx-extproc/src/service.rs", marked);
        let tests = "fn a() {}\n#[cfg(test)]\nmod tests { fn t() { let _ = format!(\"{x:?}\"); dbg!(1); } }\n";
        write(dir.path(), "crates/tpx-extproc/src/stream.rs", tests);
        write(dir.path(), "crates/tpx-extproc/src/stream_tests.rs", bad);
        write(dir.path(), "crates/tpx-bridge/src/lib.rs", bad);
        check(dir.path()).unwrap();
        assert_eq!(proto_debug("fn f() { dbg!(x); }\n").len(), 1);
        // Pretty Debug, tracing's sigils, and thiserror attributes too.
        for bad in [
            "fn f() { warn!(\"{r:#?}\"); }\n",
            "fn f() { warn!(?r, \"sent\"); }\n",
            "fn f() { warn!(resp = ?r); }\n",
            "#[error(\"bad {0:?}\")]\nstruct E;\n",
        ] {
            assert_eq!(proto_debug(bad).len(), 1, "{bad}");
        }
        // A `?` operator or a Display field is not Debug.
        for ok in [
            "fn f() { warn!(\"{}\", g()?); }\n",
            "fn f() { warn!(resp = %r); }\n",
            "#[error(\"bad {0}\")]\nstruct E;\n",
        ] {
            assert!(proto_debug(ok).is_empty(), "{ok}");
        }
    }

    #[test]
    fn the_real_workspace_passes() {
        check(&crate::proc::workspace_root()).unwrap();
    }
}
