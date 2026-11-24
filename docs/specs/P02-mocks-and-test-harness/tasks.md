# P02 tasks

One task, one commit, every commit green.

| ID | Task | Status |
| --- | --- | --- |
| P02.1 | Spec, `openapi.yml` with its source commit, the mock: validation, documents, encryption, recording, faults, latency, server | done |
| P02.2 | (landed with P02.1) | done |
| P02.3 | (landed with P02.1) | done |
| P02.4 | (landed with P02.1) | done |
| P02.5 | minifugu and mock images, `xtask images`, builds behind a TLS-intercepting proxy | done |
| P02.6 | testkit container helpers and the test client, Docker tests | done |
| P02.7 | `xtask e2e`, the P02 gate, CI job, compose file, docs | done |
| P02.8 | Address the quality review: v1 metadata, log scan, docs, AC5 baseline | done |

P02.1 to P02.4 of the phase file landed as one commit: one handler validates,
delays, faults, dispatches and records every request, and none of those parts
is testable through the router without the others.
