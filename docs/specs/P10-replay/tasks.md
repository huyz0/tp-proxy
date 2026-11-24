# P10 tasks

One task, one commit, every commit green.

| ID | Task | Status |
| --- | --- | --- |
| P10.1 | Job config and record decoding, with golden records from P09 | done |
| P10.2 | `encryption` stripping using `tpx-json` and claim-check resolution | not started |
| P10.3 | Sender through the proxy, ordering per namespace, retry on 429 with backoff | not started |
| P10.4 | Checkpointing and resume | not started |
| P10.5 | Reporting and run summary | not started |
| P10.6 | e2e: capture into namespace A, replay into namespace B under another tenant with a different key | not started |

The spec, contracts and test plan land with P10.1. P10.6 also adds the
replay image, the `replay` tier, the backfill recipe and its test, and the
P10 gate.
