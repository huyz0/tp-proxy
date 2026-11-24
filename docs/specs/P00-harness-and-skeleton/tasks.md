# P00 tasks

One task, one commit, every commit green.

| ID | Task | Status |
| --- | --- | --- |
| P00.1 | Workspace, toolchain, lints, empty crates, `deny.toml` | done |
| P00.2 | `xtask` skeleton with `ci`, `check-crate`, fmt and clippy steps | done |
| P00.3 | `xtask arch` (dependency rule) and `xtask crypto-free` | done |
| P00.4 | `xtask secrets` and `xtask tests-kept` | done |
| P00.5 | `xtask trace` and `xtask gate` with the gate table | done |
| P00.6 | `xtask coverage` with per-crate constants | done |
| P00.7 | Hooks, setup script, CI workflow | done |
| P00.8 | `AGENTS.md`, `CLAUDE.md`, standards, product docs | done |
| P00.9 | ADRs 0001 to 0015 | done |
| P00.10 | Skills and the quality reviewer | done |
| P00.11 | Review: trace counts only tests, the clock marker only in `clock.rs` | done |
| P00.12 | Review: tighter crypto, ignore and sleep checks, CI on push, stated limits | done |
| P00.13 | Fix: xtask tests run git without the hook's `GIT_DIR` and index | done |

`xtask sans-io` (P00-AC2) landed with P00.3 because it is the same kind of
check. The commit-msg check, the agent hooks and the stub commands landed
with P00.7.
