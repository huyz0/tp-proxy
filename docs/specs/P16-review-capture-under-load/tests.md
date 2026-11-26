# P16 test plan

| Criterion | Test |
|---|---|
| P16-AC1 | tier 1 tpx-bridge `p16_ac1_a_nearly_full_spool_refuses_streams_until_kafka_drains_it` (the whole pipeline, Kafka held); `room::tests::the_margin_is_kept_and_capped_at_a_quarter` |
| P16-AC2 | tier 1 tpx-bridge `p16_ac2_streams_sharing_a_request_id_are_each_published` (the whole pipeline); the join's `p16_ac2_streams_sharing_a_request_id_are_each_decided` |
| P16-AC3 | tier 1 tpx-bridge `p16_ac3_a_write_is_acked_while_an_earlier_one_still_streams` (the whole pipeline); the join's `p16_ac3_a_write_never_waits_for_another_in_its_namespace`, `writes_that_follow_one_another_keep_their_order` and the property `each_mirror_leaves_once_and_as_soon_as_it_is_complete`; tier 3 `p09_ac4_a_thousand_sequential_writes_keep_their_order` |

## Latency

- Admission reads one atomic more.
- Writes no longer wait for other writes in their namespace, so their
  latency can only drop.
- The budget does per-chunk integer accounting on the same per-worker
  structure; the ack deadline is one timer per captured write.
