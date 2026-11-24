# Testing

The full strategy, with the mocks and the performance budgets, is in
[03-testing-and-performance.md](../plan/03-testing-and-performance.md). This file
is the rules.

## Tiers

| Tier | What | Runs |
| --- | --- | --- |
| 1 | Unit, sans-I/O, property tests, golden fixtures | `cargo xtask ci`, every commit |
| 2 | Contract tests against minifugu | `cargo xtask e2e` (P02) |
| 3 | Mock turbopuffer: exact upstream requests, faults | `cargo xtask e2e` (P02) |
| 4 | Capture with Redpanda | `cargo xtask e2e capture` (P09), `cargo xtask e2e replay` (P10) |
| 5 | Envoy latency and scale, three-leg harness | `cargo xtask perf` (P07) |
| 6 | Fuzz `tpx-json` and `tpx-route` | `cargo xtask fuzz` (P03, P04) |
| 7 | Real turbopuffer smoke, BYOC | manual, outside every gate |

Docker tests are `#[ignore]`d and run only through `xtask e2e`, which fails
when Docker is absent rather than passing vacuously.

## Rules

- **Test first.** Write the test, run it, watch it fail for the expected
  reason. A test that passes before the code exists tests nothing.
- **Name tests after behaviour**: `refuses_client_encryption_field`, not
  `test_scan`.
- **Trace every criterion.** A test proving `P07-AC3` is named `p07_ac3_...` or
  carries `/// P07-AC3: ...` directly above it. Only functions with a test
  attribute count; a module doc or helper that mentions the id does not. `xtask trace` fails on any criterion in
  `docs/specs/` without one.
- **Fakes, not mocks.** Working in-memory implementations (`FakeResolver`,
  `FakeClock`, `FakeActions`, `InMemoryProducer`) live beside or below the
  trait they fake, and land in the same commit as the trait (`FakeClock`
  with `Clock` in `tpx-core`, P03; `FakeResolver` in `tpx-testkit`, P05). A fake
  behaves like the real thing; a mock that only counts calls passes while the
  integration is broken.
- **No wall clock in tier 1.** Use `FakeClock` or `tokio::time::pause`. No
  sleeps, no bound ports.
- **Property tests** (`proptest`) where the input space is large and the
  invariant simple: scanner round trips, classifier totality, cache bounds.
- **Every negative check is seen failing.** A check added to `xtask` has a test
  that builds the bad case.
- **Latency is judged on the harness**, never by a wall-clock assertion in a
  unit test. Instruction and allocation counts are the CI-stable measures.

## Coverage

`cargo xtask coverage` measures line coverage per crate from tier 1 alone. The
floors are constants (ADR 0015): 95% for the pure crates, 85% for binaries, I/O
shells and `xtask`. A crate with no code yet passes. If coverage is short, write
tests; never add an exclusion.

The workspace-excluded crates (`tpx-module-sdk`, `tpx-module`) are not
measured; they hold only glue and are covered by the e2e tiers. The post-edit
agent hook does not check them either, since they build only on a host with
libclang.

## Removing or silencing a test

Only with a `Removes-test: <name>` line in the commit message, or for a test
newly `#[ignore]`d or put behind a `#[cfg]`, an `Ignores-test: <name>` line
(`xtask tests-kept`), and a reason in the body. Tests added already ignored,
such as the Docker tiers, need neither.
