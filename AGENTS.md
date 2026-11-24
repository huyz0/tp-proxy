# tp-proxy

A multi-tenant proxy for turbopuffer, built as a Rust dynamic module for a stock
Envoy. A pluggable resolver turns request headers into a tenant; the proxy
rewrites the namespace, swaps the credential, injects the tenant's CMEK key into
writes, and captures mutations to Kafka for replay. Added latency must be as
close to zero as Envoy allows.

This file is loaded by every agent tool. It is an index: detail lives in the
linked files.

## Start here

- [docs/product/mission.md](docs/product/mission.md): what this is and what it must never do
- [docs/product/architecture.md](docs/product/architecture.md): components, request flow, contracts, crate layout
- [docs/product/roadmap.md](docs/product/roadmap.md): phases and their status
- [docs/plan/](docs/plan/README.md): the plan, one file per phase, each with its acceptance criteria and gate
- [docs/specs/](docs/specs/): the spec for each phase in progress (`spec.md`, `contracts.md`, `tests.md`, `tasks.md`)
- [docs/decisions/](docs/decisions/): architecture decision records

## Standards

Read the one that covers what you are touching.

- [docs/standards/behavior.md](docs/standards/behavior.md): how to work here. **Read this first.**
- [docs/standards/rust.md](docs/standards/rust.md): style, lints, panics, the clock, sans-I/O
- [docs/standards/testing.md](docs/standards/testing.md): tiers, fakes, coverage, traceability
- [docs/standards/security.md](docs/standards/security.md): secrets, tenant isolation, supply chain
- [docs/standards/observability.md](docs/standards/observability.md): logs, metrics, what never reaches either
- [docs/standards/contracts.md](docs/standards/contracts.md): the resolver proto, the capture record, `tpx-core` traits

## Skills and review

Procedures live in [.agents/skills/](.agents/skills/) in the Agent Skills format:
`tdd`, `spec`, `adr`, `next-task`, `review`. Before each pull request, run the
read-only reviewer in [.claude/agents/quality-reviewer.md](.claude/agents/quality-reviewer.md).

## Non-negotiables

Each names what enforces it. Rule 3 has no script, and cannot have one; the
threshold-ADR half of rule 2 has none yet.

1. **One task, one commit, a green tree.** The subject is `P07.3: lowercase
   summary` with a `Co-Authored-By:` trailer (`xtask commit-msg`, a local
   hook, so `--no-verify` skips it); green means `cargo xtask ci` passes (the
   pre-commit hook, and CI).
2. **Never lower a threshold or delete a test to pass.** Thresholds are
   constants in `xtask/src/budgets.rs` and changing one needs an ADR (held by
   review; no script checks it yet). A removed test needs a `Removes-test:`
   line and a newly ignored one an `Ignores-test:` line (`xtask tests-kept`).
3. **Never claim a check passed without running it.** No script enforces this.
   Every other rule rests on it.
4. **Every acceptance criterion has a test** that names its id (`xtask trace`).
5. **Business logic is sans-I/O.** The pure crates (`tpx-core`, `-route`,
   `-json`, `-cache`, `-filter`) name no socket and read no real clock
   (`xtask sans-io`, clippy `disallowed-methods`); dependencies point downward
   (`xtask arch`).
6. **Nothing inside Envoy panics or links crypto.** `unwrap`, `expect`, `panic`
   and `todo` are denied in library code; the shipped crates link no TLS,
   crypto or KMS crate (`xtask crypto-free`).
7. **Credentials and CMEK keys never reach a log or Kafka.** No `expose()`
   result reaches a formatting macro (`xtask secrets`); the e2e log scan with
   a positive control starts in P02 (the API key) and grows in P07 and P09.

## Checks

One runner, called the same way by git hooks, CI and agent hooks.

```bash
scripts/setup-hooks.sh             # once per clone
cargo xtask ci                     # every per-commit check
cargo xtask check-crate <crate>    # fast loop for one crate
cargo xtask coverage [crate]       # per-crate line coverage floors
cargo xtask gate P00               # a phase's completion gate
cargo xtask e2e mocks              # Docker tier: builds images, fails without Docker
cargo xtask help                   # everything else
```

## Parallel work

Phases run in parallel threads once their dependencies land. Stay inside the
crates your phase owns; `spikes/` belongs to spike phases and is outside the
workspace and every check.
