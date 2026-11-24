# P09 test plan

Tier 1 (`cargo xtask ci`): the record codec, the join, the spool, the claim
store and the receivers, all driven by `FakeClock`, `InMemoryProducer`,
temporary directories and in-memory streams (`tokio::io::duplex`); no bound
port and no broker. Tier 4 (`cargo xtask e2e capture`): the module image,
the mock resolver, the mock (region `b`), minifugu (region `local`), the
bridge image and Redpanda; records are read with `rpk` inside the Redpanda
container.

| Criterion | Test |
| --- | --- |
| P09-AC1 | e2e `p09_ac1_a_successful_write_is_one_record_with_every_header`; tier 1, the codec's golden test and the join's publish test |
| P09-AC2 | e2e `p09_ac2_rejected_writes_are_not_published_and_are_counted`; tier 1, the join's drop test |
| P09-AC3 | e2e `p09_ac3_no_record_holds_a_credential` (every record, headers and value, with the prove-mode positive control); tier 1, the mirror receiver keeps only named headers |
| P09-AC4 | e2e `p09_ac4_a_thousand_sequential_writes_keep_their_order`; tier 1, the join's order property |
| P09-AC5 | e2e `p09_ac5_a_killed_bridge_publishes_its_spool_after_restart` (Redpanda paused, bridge killed, restarted); tier 1, spool recovery with `InMemoryProducer` |
| P09-AC6 | e2e `p09_ac6_a_20_mib_write_is_claim_checked`; tier 1, the record builder over the cap |
| P09-AC7 | e2e `p09_ac7_capture_adds_under_the_budget_to_a_write` writes `target/perf/capture.json`, judged by the gate against `CAPTURE_ADDED_P50_US` |
| P09-AC8 | tier 1, the join's timeout test; e2e `p09_ac8_a_mirror_without_outcome_is_dead_lettered` |

Properties (`proptest`): the codec round-trips any valid record; the join
emits each mirror exactly once, and per namespace in arrival order,
whatever the interleaving of mirror and outcome events.

Prove mode: `prove_the_credential_scan_finds_a_leaked_header` produces a
record carrying the upstream key in an `authorization` header and requires
the AC3 scan to fail on it, then pass on the real records.

Not tested here: S3 and GCS against real buckets (tier 7, manual); their
adapters are checked against `object_store`'s in-memory store.
