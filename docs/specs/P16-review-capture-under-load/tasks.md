# P16 tasks

One task, one commit, every commit green.

| ID | Task | Status |
|---|---|---|
| P16.1 | Spec, phase file, gate row | done |
| P16.2 | Bridge: refuse capture streams while the spool is nearly full (H2) | done |
| P16.3 | Bridge: outcomes and acks by stream, not request id (M4) | done |
| P16.4 | Bridge: decide each record when it completes (H4); ADR 0035 | done |
| P16.5 | Bridge: drain on SIGTERM (H3) | done |
| P16.6 | Filter: charge a captured write at most a window (H5) | done |
| P16.7 | Filter: bound the wait for the bridge after admission (M5) | done |
| P16.8 | Record: a `record-id` per write, which consumers deduplicate by (review of P16) | done |
| P16.9 | Bridge: an outcome before its body, so a 2xx with no record is a gap, failed at once (review of P16) | done |
| P16.10 | Filter: one quiet-bridge timer per write; docs match the code (review of P16) | done |
| P16.11 | Bridge: count refusals apart from losses, a margin for decided records, the connections a drain abandoned (review of P16) | done |
