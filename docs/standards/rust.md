# Rust

## Toolchain and formatting

The toolchain is pinned exactly in `rust-toolchain.toml` so clippy's lint set
is the same everywhere. Bump it deliberately, in its own commit. `rustfmt.toml`
is the only formatting authority.

## Lints

Every crate opts in with `[lints] workspace = true`. The workspace denies:

- `unsafe_code` (forbid). The SDK glue crate is the only place that may need an
  exception, and it would carry an ADR.
- `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `dbg_macro`.
  A panic in the dynamic module crashes an Envoy worker and every request on
  it. Tests may unwrap (`clippy.toml`).
- `disallowed_methods`: `Instant::now` and `SystemTime::now`. Take a `Clock`.

`clippy::pedantic` is on as warnings, and CI runs clippy with `-D warnings`, so
in practice it is denied too. Allow a lint locally with a reason when the lint
is wrong for that line.

## Errors

Library errors are enums with `thiserror`, carrying what the reader needs to
act. Every client-visible failure maps to a row of the error table in
[architecture.md](../product/architecture.md); there is no generic "internal
error" reply. Never put a secret in an error variant.

## Sans-I/O

Logic lives in the pure crates and is driven by values: input events in,
actions out. The pure crates are `tpx-core`, `tpx-route`, `tpx-json`,
`tpx-cache` and `tpx-filter`. They:

- name no socket type (`xtask sans-io`);
- read no real clock: they take `tpx_core::Clock`. The one `SystemClock` lives
  in `crates/tpx-core/src/clock.rs`, and each real-clock line there needs both
  a `// sans-io: allow(<reason>)` marker (for `xtask sans-io`, which honours it
  in that file only) and `#[allow(clippy::disallowed_methods)]` (for clippy);
- depend only downward (`xtask arch`): `tpx-core` on nothing internal, the
  next three on `tpx-core` only, `tpx-filter` on those four.

I/O lives in the shells: `tpx-resolver`, the binaries, and the module glue.

## Async

- Never block an Envoy worker on network I/O. A cache miss pauses the stream
  and resumes through the SDK scheduler (ADR 0003).
- No `std::sync::Mutex` held across an `.await`.
- Anything in a `select!` is cancellation safe, or its doc comment says it is
  not.

## Size

A source file stays under 400 lines unless it carries a `// JUSTIFY:` line
saying why it cannot be split (`xtask budgets`). Functions over 60 lines and
more than seven arguments are clippy warnings, so denied.

## Documentation

Public items have doc comments that state intent and invariants, not a
paraphrase of the signature. `cargo doc` runs with `-D warnings` in `ci`.
