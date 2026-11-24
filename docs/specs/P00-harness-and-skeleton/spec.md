# P00 spec: harness and workspace skeleton

Source: [docs/plan/phases/P00-harness-and-skeleton.md](../../plan/phases/P00-harness-and-skeleton.md).

## Problem

Every later phase is built by agents working without the context of the
thread that came before. Without a gate already in place, the first phase to
land sets whatever standard it happens to meet, and the rules in
[02-harness.md](../../plan/02-harness.md) stay prose.

## Scope

In: the Cargo workspace with every crate from the layout as an empty library
or binary, toolchain and lint configuration, `xtask` with every per-commit
check, git hooks, agent hooks, CI, `AGENTS.md`, the standards and product
docs, ADRs 0001 to 0015, the five skills and the quality reviewer.

Out: product code, Docker tiers (P02), the Envoy SDK and anything under
`spikes/` (P01).

## Acceptance criteria

- **P00-AC1** Given a fresh clone, when `scripts/setup-hooks.sh` then `cargo xtask ci` run, then it passes.
- **P00-AC2** Given a library crate that calls `Instant::now()` or names `tokio::net::TcpStream`, when `xtask ci` runs, then it fails naming the file.
- **P00-AC3** Given `tpx-core` depending on `tpx-route`, when `xtask arch` runs, then it fails.
- **P00-AC4** Given `tpx-filter` depending on `rustls`, when `xtask crypto-free` runs, then it fails.
- **P00-AC5** Given `format!("{}", s.expose())` in a crate, when `xtask secrets` runs, then it fails.
- **P00-AC6** Given a spec listing `P99-AC1` and no test naming it, when `xtask trace` runs, then it fails.
- **P00-AC7** Given a commit removing a `#[test]` without a `Removes-test:` line, when `xtask tests-kept` runs against the base, then it fails.
- **P00-AC8** Given a commit subject `fix stuff`, when the commit-msg hook runs, then it rejects it.

## Decisions made while building

- The pure-crate clock and socket ban is a text check, `xtask sans-io`, run by
  `ci`, as well as clippy's `disallowed-methods`. The text check also covers
  crates clippy does not compile and socket types clippy has no rule for.
- `crypto-free` forbids TLS stacks, crypto providers, AEAD crates and KMS
  clients. A plain digest such as `sha2`, which P06 needs for the fingerprint
  (D5), is not wire crypto and is allowed.
- A phase without a row in the gate table fails `xtask gate`, so every phase
  adds its own row.
- Placeholder binaries exit 2 naming their phase, with a test, so the coverage
  gate has real lines to measure instead of an exemption.

## Open questions

None blocking.
