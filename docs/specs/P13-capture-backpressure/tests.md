# P13 test plan

| Criterion | Test |
|---|---|
| P13-AC1 | e2e capacity `p13_ac1_a_slow_bridge_slows_writes_and_loses_none` (2 MiB × 8 writers, 20 s, bridge throttled; records = 2xx answers, gaps 0, Envoy heap peak under the bound); tier 1, the budget's admission property |
| P13-AC2 | e2e capture `p13_ac2_a_write_is_spooled_before_it_is_answered` (the bridge's spooled counter covers each answered write); tier 1, the response is held until `Ack::Spooled` |
| P13-AC3 | e2e capture `p13_ac3_a_stopped_bridge_refuses_writes_before_turbopuffer` (503 `capture_unavailable` after the timeout, mock saw no write); tier 1 with the fake clock |
| P13-AC4 | e2e capture `p13_ac4_a_bridge_restart_only_slows_writes` |
| P13-AC5 | tier 1 `a_refused_write_is_not_held_for_the_bridge`; e2e via P09-AC2 |
| P13-AC6 | tier 1 `a_reset_after_the_upstream_answer_counts_capture_lost` |
| P13-AC7 | e2e capture `p13_ac7_mixed_sizes_and_deletes_keep_their_order`; P09-AC4 kept |
| P13-AC8 | e2e capture P09-AC7, unchanged, against `CAPTURE_ADDED_P50_US` |
| P13-AC9 | tier 1 `queries_open_no_capture_stream`; `cargo xtask bench` query instructions unchanged |
| P13-AC10 | tier 1 `p13_ac10_the_bridge_gets_the_body_without_the_key_name` and the `Strip` property test; e2e capture P09-AC1 (write) and `every_captured_route_publishes_its_record` (async copy), each with the upstream as positive control; every record `scan` refuses a mock key name |
| P13-AC11 | tier 1 `p13_ac11_records_are_zstd_by_default_and_the_codec_is_the_operators` (fails without librdkafka's zstd); tpx-replay's Kafka tests all read zstd batches; e2e capture and replay tiers publish and consume compressed records |

## Tier 1 (tpx-filter, sans-I/O)

- The state machine with `FakeActions` recording capture calls: admission
  waits for `Headers(200)`, retries on `Reset` or `Headers(503)` until
  the timeout, then replies 503; the body goes to both upstream and the
  stream in order; trailers on the response; a 2xx held until `Done`.
- The budget, as a proptest over arrival sizes and acks: unacknowledged
  bytes never exceed the budget except for one oversized request alone,
  every admitted request is eventually released when acks come, and
  waiters are admitted in arrival order.
- Bodyless captured requests (a namespace delete) send no data, end with
  the trailers like any other, and still wait for the ack.

## Tier 1 (tpx-bridge)

- A capture stream answers headers before its body is read, builds its
  record from the trailer, and ends with `spooled` only after the spool
  append. A failed spool ends with `failed`. A non-2xx status publishes
  nothing.

## Not tested

- Durability across a host crash after `spooled`: the spool fsyncs each
  batch before its streams are acknowledged, but no tier crashes a host.
  P09-AC5 covers a killed bridge.
