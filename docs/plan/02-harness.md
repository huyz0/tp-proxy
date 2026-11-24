# AI and spec-driven development harness

Both reference repositories are built by agents under a harness. pgprox's is the
larger one: an `AGENTS.md` index, a working agreement for autonomous loops, nine
skills, about forty check scripts, forty-five milestone gate scripts, a 10,700-line
backlog and a 4,000-line roadmap. envoy-osproxy's is smaller: an `xtask` runner,
tracked git hooks, a read-only quality-reviewer subagent, and normative contract
specs.

The full read of both repositories also found **documentation drifting from
code** in both (ADRs that describe behaviour the code does not have, guides with
examples that would not compile, metrics declared but never exported). So the
harness here keeps the parts that make an agent's claims checkable, and drops the
parts whose upkeep cost more than they caught.

## Adopted

| Practice | From | Why |
| --- | --- | --- |
| `AGENTS.md` as a short index, `CLAUDE.md` containing only `@AGENTS.md` | pgprox | Every agent tool loads it; detail lives in linked files so it stays small. |
| A working agreement (`docs/standards/behavior.md`): one task = one commit = green tree; never claim a test passed without running it; never lower a threshold or delete a test to pass; escalate after three failed attempts; state plainly what was left undone | pgprox | These are the rules that make unattended work safe. Copy them nearly verbatim. |
| Spec before code for every phase: `docs/specs/P0x-<slug>/{spec.md, contracts.md, tests.md, tasks.md}`, acceptance criteria in given/when/then | pgprox `spec` skill | Turns each phase file here into checkable work before any code. |
| **Acceptance traceability check**: every criterion has an id (`P07-AC3`) and `xtask trace` fails unless each id appears in at least one test name or `#[doc]` | new | The cheapest defence against the doc/code drift found in both repos. |
| Test first (`tdd` skill), fakes over mocks, an injected `Clock`, no sockets or real clock in library crates | pgprox | The 95% coverage gate is only reachable test-first; sans-I/O keeps tier 1 fast and deterministic. |
| ADRs for anything expensive to reverse, including every threshold change | both | Explains why to the next thread, which starts without context. |
| Frozen resolver proto with versioning rules | pgprox ADR-0017 | It is the one interface someone else implements. |
| One task runner, called identically by git hooks, CI, and agent hooks | pgprox principle, envoy-osproxy mechanism (`xtask`) | No check implemented twice. `xtask` (Rust) over bash: portable to Windows, typed, testable. |
| Tracked `.githooks` (pre-commit runs `xtask ci`; commit-msg checks the format) | envoy-osproxy | Green before every commit, with no install beyond `git config core.hooksPath`. |
| Agent hooks in `.claude/settings.json`: after editing a `.rs` file run `xtask check-crate <crate>`; block edits to generated code | pgprox | Feedback inside the turn while the context is live. |
| Read-only `quality-reviewer` subagent run before each pull request | envoy-osproxy | Judges what a linter cannot (seams, naming, test meaning). Its recurring findings graduate to `xtask` checks. |
| Lints: `unsafe_code = forbid`; deny `unwrap`, `expect`, `panic`, `todo`; disallow `Instant::now` and `SystemTime::now`; file budget of 400 lines unless justified | envoy-osproxy | A module panic crashes an Envoy worker. |
| `xtask arch` (downward-only crate deps), `xtask crypto-free` (no TLS or crypto crate in the module or filter) | envoy-osproxy | Keeps the module small and the dependency graph honest. |
| `SecretString` with a greppable `expose()`, a static check that no exposed value reaches a formatter, and an e2e log scan for every secret **with a positive control** | pgprox | Credentials and CMEK key names must never reach logs or Kafka; the positive control proves a clean scan means something. |
| e2e "prove" mode: each security property is broken on purpose once to show its check fails | pgprox | A check never seen failing is not a check. |
| Thresholds as constants (coverage, instruction and allocation budgets, latency budgets) | pgprox | An autonomous loop under pressure lowers a configurable threshold. |
| `xtask tests-kept`: a test that disappears needs a `Removes-test:` line in the commit | pgprox | Same reason. |
| Instruction counts (iai-callgrind) and allocation counts for hot paths, never wall clock in CI | both | Deterministic and diffable. |
| Workspace-excluded cdylib and SDK glue, so the gate stays pure Rust | envoy-osproxy ADR-004 | The Envoy SDK needs libclang and pins an ABI. |
| testcontainers Envoy harness and the three-leg latency method (direct, Envoy only, Envoy plus filter) | envoy-osproxy | Attributes added latency to the filter rather than to Envoy. |

## Adapted

| Practice | Change | Why |
| --- | --- | --- |
| pgprox's one gate script per milestone (45 of them) | One `xtask gate <phase>` command reading a table of checks per phase in `xtask/src/gates.rs` | Same guarantee, one place to read, no file to forget to wire. |
| pgprox's commit subject must name a backlog task | Subject is `P07.3: <lowercase summary>`, checked by commit-msg; plus the `Co-Authored-By` trailer from envoy-osproxy | Traceable to the plan without a separate backlog file. |
| pgprox's backlog and roadmap files | The phase files here are the roadmap; each phase's `tasks.md` is its backlog. Only the current phase is decomposed into tasks | pgprox's backlog grew to 10,700 lines of prose. |
| pgprox commits straight to `main` | A branch per phase, a pull request per phase, `main` protected | Work arrives through threads, and a pull request is the natural review point for each. |
| Coverage: pgprox 95% per crate, envoy-osproxy 90% workspace | 95% per crate for the pure crates (`tpx-core`, `-route`, `-json`, `-cache`, `-filter`); 85% for binaries; excluded crates covered by e2e | Pure crates can reach 95% test-first; I/O shells cannot without mocking sockets. |

## Not adopted

| Practice | Why not |
| --- | --- |
| Drift and index checkers (`check-drift.sh`, README completeness, table-of-contents checks) | High upkeep, and the traceability check above catches the drift that matters. Revisit if docs start rotting. |
| `sandbox.sh` re-exec into a container | CI runners are already containers; developer machines can run Docker tiers explicitly. |
| Gossip, cluster membership, query cache | No equivalent need: Envoy instances are stateless apart from the cache. |
| FIPS build variant | The module links no crypto; TLS is Envoy's, which has its own FIPS build. |
| Mutation testing on every milestone | Kept as an optional nightly (`xtask mutants`) once P12 lands; too slow for per-phase gates. |
| envoy-osproxy's async write mode (`register_async!`) | It produces to Kafka from inside the module and blocks the worker, contradicting its own ADR-005. |

## What P00 creates

`AGENTS.md`, `CLAUDE.md`, `docs/standards/*`, `docs/product/{mission,architecture,roadmap}.md`,
the first ADRs (from decisions D1 to D15), the five skills, the quality reviewer,
hooks, `xtask` with `ci`, `gate`, `trace`, `arch`, `crypto-free`, `tests-kept`,
`coverage`, `check-crate`, and the CI workflow. See
[phases/P00-harness-and-skeleton.md](phases/P00-harness-and-skeleton.md).
