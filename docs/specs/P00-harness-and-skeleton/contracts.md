# P00 contracts

P00 owns no Rust contract other crates code against. What later phases depend
on is the command line of `xtask` and the files it reads.

## Commands

| Command | Contract |
| --- | --- |
| `cargo xtask ci` | Exit 0 only if fmt, budgets, sans-io, arch, crypto-free, secrets, tests-kept, trace, skills, adrs, clippy `-D warnings`, tests and rustdoc `-D warnings` all pass, in that order. |
| `cargo xtask gate <phase>` | Exit 0 only if every check in that phase's row of `xtask/src/gates.rs` passes. No row: exit 1. |
| `cargo xtask coverage [crate]` | Line coverage per crate against `COVERAGE_PURE` (95) or `COVERAGE_SHELL` (85). |
| `cargo xtask check-crate <crate>` | fmt, clippy and tests for one crate. |
| `cargo xtask commit-msg <file>` | The commit-msg hook. |
| `cargo xtask agent-hook <pre-edit\|post-edit>` | Agent hooks; JSON on stdin; exit 2 blocks or reports. |

## Files the checks read

| File | Read by | Shape |
| --- | --- | --- |
| `docs/specs/*/**.md` | trace | A line `- **PNN-ACN** Given ...` declares a criterion that needs a test. Ids elsewhere are references. |
| `docs/decisions/NNNN-*.md` | adrs | `Status:` line; `## Context`, `## Decision`, `## Consequences`, `## Alternatives rejected`. Numbered from 0001 without gaps. |
| `.agents/skills/<name>/SKILL.md` | skills | Agent Skills frontmatter; `name` equals the directory. |
| `xtask/src/arch.rs` `LAYERS` | arch | Every `tpx-*` crate has a layer. |
| `xtask/src/budgets.rs` | coverage, budgets, later perf | Thresholds as constants. |

## Conventions later phases follow

- Test names carry the criterion: `p07_ac3_<behaviour>`, or a doc comment
  `/// P07-AC3: ...` on the test.
- Commit subject `P07.3: <lowercase summary>` with a `Co-Authored-By:` trailer.
- A removed test needs `Removes-test: <name>` in the commit message.
- A pure crate keeps the real clock behind the one line marked
  `// sans-io: allow(<reason>)`.
