# P12 tasks

One task, one commit, every commit green.

| ID | Task | Status |
| --- | --- | --- |
| P12.1 | Concurrency sweep and soak harness, results document | done |
| P12.2 | Outage and storm drills | done |
| P12.3 | Long fuzz and nightly mutants workflow | done |
| P12.4 | Security pass and prove mode for all properties | done |
| P12.5 | User guide with tested configs | done |
| P12.6 | Release workflow and v0.1.0 | done (the tag waits for Huy) |
| P12.7 | Real turbopuffer smoke suite (not gated) | done (not run: no turbopuffer account here) |
| P12.8 | Carried-over hardening: replayer stop deadline, non-blocking commit, bridge Kafka errors | done |
| P12.9 | Follow-up after the merge: the write scan skips numbers a block at a time | done |
| P12.10 | Follow-up: the capture bridge streams large bodies to the claim-check store | done |
| P12.11 | Follow-up: a cached query hit allocates nothing, its buffers reused per worker | done |
| P12.12 | Follow-up: a write on a hit allocates once, its scanner state and CMEK member reused per worker | done |
| P12.13 | Follow-up: operator pass-through paths, forwarded under the tenant grant, never a namespace path (ADR 0030) | done |
| P12.14 | Follow-up: document CMEK injection on branch writes as unverified against real turbopuffer | done |
| P12.15 | Follow-up: the capture tier checks schema updates, metadata patches and async copies publish | done |
| P12.16 | Follow-up: document the client credential and turbopuffer key contract for resolver authors | done |

The spec and test plan land with P12.8, the first commit; each criterion
is declared with its test, and ADR 0029 lands with P12.1 from its
measurements. P12.6 lands the workflow and its dry run; the `v0.1.0` tag
waits for Huy.

P12.2 landed in P12.1's commit: the outage drill runs inside the soak, and
the cold-start storm shares the tier and its record writer, so splitting
them would have left a commit with half a tier.
