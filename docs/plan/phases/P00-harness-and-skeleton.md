# P00: Harness and workspace skeleton

**Goal.** An empty but fully gated workspace: every later phase lands into a repo
where `cargo xtask ci` already enforces the rules in [../02-harness.md](../02-harness.md).

**Depends on.** Nothing. **Unblocks.** Everything.

## Scope

- Cargo workspace with every crate from the layout in
  [../01-architecture.md](../01-architecture.md) as an empty library or binary
  (so `xtask arch` has a graph to check), plus `xtask`.
  `tpx-module-sdk` and `tpx-module` exist but are workspace-excluded.
- Toolchain pin (`rust-toolchain.toml`), `rustfmt.toml`, `clippy.toml` with the
  disallowed methods, workspace lints, `deny.toml` (licenses compatible with
  Apache-2.0, no duplicate major versions of core crates).
- `AGENTS.md` (index, non-negotiables), `CLAUDE.md` (`@AGENTS.md`), `NOTICE`.
- `docs/standards/`: `behavior.md` (working agreement), `rust.md`, `testing.md`,
  `security.md`, `observability.md`, `contracts.md`.
- `docs/product/`: `mission.md`, `architecture.md` (living copy of the plan's
  architecture), `roadmap.md` (phase status table).
- ADRs 0001 to 0015, one per decision D1 to D15 in
  [../00-requirements.md](../00-requirements.md), status Accepted.
- `.agents/skills/`: `tdd`, `spec`, `adr`, `next-task`, `review`, each a
  `SKILL.md` in the Agent Skills format, adapted from pgprox's.
- `.claude/agents/quality-reviewer.md` (read-only; rubric: seams, sans-I/O,
  panic safety, secret handling, test meaning, doc claims match code).
- `.claude/settings.json` hooks that call `xtask` only.
- `.githooks/pre-commit` (`cargo xtask ci`) and `.githooks/commit-msg`
  (`^P[0-9]{2}\.[0-9]+: [a-z]` or `^(Merge|Revert) `, plus a `Co-Authored-By:` trailer);
  `scripts/setup-hooks.sh`.
- `xtask` subcommands: `ci` (fmt, clippy -D warnings, arch, crypto-free, secrets,
  tests-kept, trace, budgets, test, doc), `check-crate <crate>`, `coverage`,
  `gate <phase>`, `trace`, `arch`, `crypto-free`, `secrets`, `tests-kept`.
  Stubs for `e2e`, `perf`, `bench`, `fuzz`, `images` that say which phase builds them.
- `.github/workflows/ci.yml` running `cargo xtask ci` and `cargo xtask coverage`.

## Out of scope

Any product code. Docker tiers (P02). The Envoy SDK (P01).

## Tasks

| ID | Task |
| --- | --- |
| P00.1 | Workspace, toolchain, lints, empty crates, `deny.toml` |
| P00.2 | `xtask` skeleton with `ci`, `check-crate`, fmt and clippy steps |
| P00.3 | `xtask arch` (dependency rule) and `xtask crypto-free` |
| P00.4 | `xtask secrets` (no `expose()` result reaches a formatting macro) and `xtask tests-kept` |
| P00.5 | `xtask trace` (acceptance ids in specs must appear in tests) and `xtask gate` with the gate table |
| P00.6 | `xtask coverage` with per-crate constants |
| P00.7 | Hooks, setup script, CI workflow |
| P00.8 | `AGENTS.md`, `CLAUDE.md`, standards, product docs |
| P00.9 | ADRs 0001 to 0015 |
| P00.10 | Skills and the quality reviewer |

## Acceptance criteria

- **P00-AC1** Given a fresh clone, when `scripts/setup-hooks.sh` then `cargo xtask ci` run, then it passes.
- **P00-AC2** Given a library crate that calls `Instant::now()` or names `tokio::net::TcpStream`, when `xtask ci` runs, then it fails naming the file.
- **P00-AC3** Given `tpx-core` depending on `tpx-route`, when `xtask arch` runs, then it fails.
- **P00-AC4** Given `tpx-filter` depending on `rustls`, when `xtask crypto-free` runs, then it fails.
- **P00-AC5** Given `format!("{}", s.expose())` in a crate, when `xtask secrets` runs, then it fails.
- **P00-AC6** Given a spec listing `P99-AC1` and no test naming it, when `xtask trace` runs, then it fails.
- **P00-AC7** Given a commit removing a `#[test]` without a `Removes-test:` line, when `xtask tests-kept` runs against the base, then it fails.
- **P00-AC8** Given a commit subject `fix stuff`, when the commit-msg hook runs, then it rejects it.

Each negative criterion is a test in `xtask` that builds the bad case in a temp
directory, so the checks are proven able to fail.

## Gate

`cargo xtask gate P00`: `ci` passes, `coverage` passes for `xtask`, every
acceptance id is traced, ADR count is 15, every skill has valid frontmatter.
