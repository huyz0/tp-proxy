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
| P10-AC2 | e2e `p10_ac2_the_target_gets_its_own_key_and_context`, run on AC1's stack by its test (target metadata has globex's key and context; no request the mock recorded for the target carries acme's key); tier 1 `p10_ac2_every_injected_encryption_member_is_removed` |
| P10-AC3 | e2e `p10_ac3_a_stopped_replay_resumes_at_the_next_record` (200 captured, replayed with `stop: now`; 300 more, the same container started again; the second run's first outcome is the 201st source record by request id; the mock recorded exactly 500 target writes, each id once); tier 1, the runner's resume test on `MemorySource`, `a_signal_finishes_the_queued_records_below_what_another_lane_applied` (a slow namespace and a fast one share a partition; after a signal the commit passes what the fast one applied and a restart re-sends nothing), and the tracker's out-of-order commit property |
| P10-AC4 | tier 1 `p10_ac4_a_claim_check_failing_its_sha256_stops_the_job`, `..._is_skipped_when_configured` and `p10_ac4_an_object_failing_its_sha256_is_refused`; e2e `p10_ac4_a_tampered_claim_check_stops_the_replay` (an 8 KiB write over a 4 KiB inline cap is replayed whole from the bridge's volume; a copy of its record produced with another digest fails and stops the job, and a second job with `on_failure: skip` goes past it) |
| P10-AC5 | tier 1 `p10_ac5_a_429_is_retried_with_backoff_and_keeps_order` (a local server answers 429 twice; the next record of the namespace is not sent before the first succeeds); tier 1 `a_429_is_retried_with_doubling_backoff` (the backoff, observed in paused time) |
| P10-AC6 | e2e `p10_ac6_the_replayer_holds_no_turbopuffer_key`, run on AC1's job by its test (the config, the secret header file, the report and the container's logs searched for the upstream key, with a positive control that plants it and must be found, and checks that the logs hold the job's start line and the report its 501 lines); tier 1 `p10_ac6_debug_of_a_job_shows_no_secret_value` |

Backfill: e2e `the_backfill_recipe_rebuilds_a_namespace` follows
`docs/product/replay.md` step by step within tenant `region-b-acme`: 100
writes, `tpx-replay offsets`, 50 more, `copy_from_namespace` into the
target, 25 more, a replay with `start.offsets_file` naming the saved output; the target holds all 175
rows. e2e `a_job_begins_at_a_time` starts a job at a timestamp taken
between 10 writes and 10 more, and checks it applies the later 10 only
(the mock cluster of tier 1 does not answer time lookups).

The binary: `tests/cli.rs` runs `tpx-replay` against the mock cluster and
a loopback proxy: usage and config errors exit 2, a run and a rerun apply
each record once, `offsets` prints the end offsets, a rejected record
exits 1, and an unwritable report path exits 2. Tier 1 also checks that a
failed final commit fails the run, and that a refused Kafka setting is
named by its key, never its value.

Properties (`proptest`): `reshape` keeps every other member byte for byte
and removes every `encryption` member, whatever the whitespace and member
order; the checkpoint tracker never commits past an unfinished offset,
whatever the completion order.

Not tested here: S3 and GCS claim-check URLs against real buckets (tier 7,
manual; the reader builds them with `object_store::parse_url_opts`, the
same library the bridge writes with), and Kafka TLS or SASL.
