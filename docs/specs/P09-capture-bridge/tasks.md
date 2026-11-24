# P09 tasks

One task, one commit, every commit green.

| ID | Task | Status |
| --- | --- | --- |
| P09.1 | Record envelope type and header encoding, golden tests; the `Producer` seam and `InMemoryProducer` | done |
| P09.2 | Join table with fakes: 2xx publish, non-2xx drop, timeout dead-letter, order per namespace | done |
| P09.3 | Spool with crash-recovery tests | done |
| P09.4 | `rdkafka` producer and claim-check store | done |
| P09.5 | HTTP and access-log receivers, the pipeline and the binary | done |
| P09.6 | Envoy capture config and e2e with Redpanda | done |
| P09.7 | Gap metrics, the capture latency record and the P09 gate | done |

The spec, contracts, test plan and ADR 0027 land with P09.1. The plan put
`InMemoryProducer` in P09.4; it moves to P09.1 because a fake lands in the
same commit as its trait (docs/standards/testing.md). Durability level 2 and
record encryption (plan P09.7) wait, per ADR 0028 and the open question in
spec.md.
