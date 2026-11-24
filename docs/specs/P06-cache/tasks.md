# P06 tasks

One task, one commit, every commit green.

| ID | Task | Status |
| --- | --- | --- |
| P06.1 | Fingerprint computation and key-header set tracking | done |
| P06.2 | Sharded maps, TTLs and eviction | done |
| P06.3 | Singleflight with cancellation safety | done |
| P06.4 | Stale-while-revalidate and serve-stale-on-outage | done |
| P06.5 | Negative cache and invalidation | done |
| P06.6 | Counters and allocation-count test for a hit | done |
| P06.7 | Benches: hit path instructions, the P06 gate row | done |
| P06.8 | Review: refusals cached only when the request carries every union name, stale fingerprints only in an outage, no shared failures on a cold key, invalidation epoch, keyed fingerprint hashes, test and doc fixes | done |
| P06.9 | CI fix: the allocation test takes the quietest of five rounds, since the harness's own threads allocate | done |

The spec, contracts and test plan land with P06.1.
