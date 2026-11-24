# P10 test plan

Tier 1 (`cargo xtask ci`): config parsing, body reshaping, the per-record
plan, the checkpoint tracker and the runner, driven by `MemorySource`, a
fake transport and `object_store`'s in-memory store; the HTTP transport
against a local hyper server on a loopback port; the Kafka source against
librdkafka's in-process mock cluster (`rdkafka::mocking::MockCluster`), with
records produced in the bridge's exact encoding. Tier 4 (`cargo xtask e2e
replay`): the capture stack of P09 (module, mock resolver, mock in region
`b`, minifugu, bridge, Redpanda) plus the replay image run as a one-shot
container that shares the bridge's claim-check volume.

| Criterion | Test |
| --- | --- |
| P10-AC1 | e2e `p10_ac1_a_replayed_namespace_queries_the_same_rows` (500 writes to `region-b-acme/orders`, replayed to `region-b-globex/orders_copy`, both queried through the proxy) |
| P10-AC2 | e2e `p10_ac2_the_target_gets_its_own_key_and_context` (target metadata has globex's key and context; no request the mock recorded for the target carries acme's key); tier 1, `reshape` removes every `encryption` and `dest_encryption` member |
| P10-AC3 | e2e `p10_ac3_a_stopped_replay_resumes_at_the_next_record` (200 captured, replayed with `stop: now`; 300 more, the same container started again; the mock recorded exactly 500 target writes, each id once); tier 1, the runner's resume test on `MemorySource` and the tracker's out-of-order commit property |
| P10-AC4 | tier 1 `p10_ac4_a_claim_check_failing_its_sha256_stops_the_job` and `..._is_skipped_when_configured`; e2e `p10_ac4_a_tampered_claim_check_stops_the_replay` (a 1 MiB write over a lowered inline cap, its object overwritten in the volume) |
| P10-AC5 | tier 1 `p10_ac5_a_429_is_retried_with_backoff_and_keeps_order` (a local server answers 429 twice; the next record of the namespace is not sent before the first succeeds; the backoff is observed in paused time) |
| P10-AC6 | e2e `p10_ac6_the_replayer_holds_no_turbopuffer_key` (the config, the secret header file, the report and the container's logs searched for the upstream key, with a positive control that plants it and must be found); tier 1, `Debug` of a job shows no secret header value |

Backfill: e2e `the_backfill_recipe_rebuilds_a_namespace` follows
`docs/product/replay.md` step by step within tenant `region-b-acme`: 100
writes, `tpx-replay offsets`, 50 more, `copy_from_namespace` into the
target, 25 more, a replay from the saved offsets; the target holds all 175
rows.

Properties (`proptest`): `reshape` keeps every other member byte for byte
and removes every `encryption` member, whatever the whitespace and member
order; the checkpoint tracker never commits past an unfinished offset,
whatever the completion order.

Not tested here: S3 and GCS claim-check URLs against real buckets (tier 7,
manual; the reader builds them with `object_store::parse_url_opts`, the
same library the bridge writes with), and Kafka TLS or SASL.
