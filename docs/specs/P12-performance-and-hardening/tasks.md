# P12 tasks

One task, one commit, every commit green.

| ID | Task | Status |
| --- | --- | --- |
| P12.1 | Concurrency sweep and soak harness, results document | todo |
| P12.2 | Outage and storm drills | todo |
| P12.3 | Long fuzz and nightly mutants workflow | todo |
| P12.4 | Security pass and prove mode for all properties | todo |
| P12.5 | User guide with tested configs | todo |
| P12.6 | Release workflow and v0.1.0 | todo |
| P12.7 | Real turbopuffer smoke suite (not gated) | todo |
| P12.8 | Carried-over hardening: replayer stop deadline, non-blocking commit, bridge Kafka errors | done |

The spec and test plan land with P12.8, the first commit; each criterion
is declared with its test, and ADR 0029 lands with P12.1 from its
measurements. P12.6 lands the workflow and its dry run; the `v0.1.0` tag
waits for Huy.
