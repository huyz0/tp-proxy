# P16 test plan

| Criterion | Test |
|---|---|
| P16-AC1 | tier 1 tpx-bridge `p16_ac1_a_nearly_full_spool_refuses_streams_until_kafka_drains_it` (the whole pipeline, Kafka held); `room::tests::the_margin_is_kept_and_capped_at_a_quarter` |
| P16-AC2 | tier 1 tpx-bridge `p16_ac2_streams_sharing_a_request_id_are_each_published` (the whole pipeline); the join's `p16_ac2_streams_sharing_a_request_id_are_each_decided` |

## Latency

- Admission reads one atomic more.
- Writes no longer wait for other writes in their namespace, so their
  latency can only drop.
- The budget does per-chunk integer accounting on the same per-worker
  structure; the ack deadline is one timer per captured write.
