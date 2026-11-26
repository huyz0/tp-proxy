# P16 test plan

| Criterion | Test |
|---|---|
| P16-AC1 | tier 1 tpx-bridge `p16_ac1_a_nearly_full_spool_refuses_streams_until_kafka_drains_it` (the whole pipeline, Kafka held); `room::tests::the_margin_is_kept_and_capped_at_a_quarter` |
| P16-AC2 | tier 1 tpx-bridge `p16_ac2_streams_sharing_a_request_id_are_each_published` (the whole pipeline); the join's `p16_ac2_streams_sharing_a_request_id_are_each_decided` |
| P16-AC3 | tier 1 tpx-bridge `p16_ac3_a_write_is_acked_while_an_earlier_one_still_streams` (the whole pipeline); the join's `p16_ac3_a_write_never_waits_for_another_in_its_namespace`, `writes_that_follow_one_another_keep_their_order` and the property `each_mirror_leaves_once_and_as_soon_as_it_is_complete`; tier 3 `p09_ac4_a_thousand_sequential_writes_keep_their_order` |
| P16-AC4 | tier 1 tpx-bridge `p16_ac4_a_stop_waits_for_admitted_streams_and_admits_no_more` and `a_stop_gives_up_on_a_stream_that_never_finishes` (HTTP/2 over a loopback socket) |
| P16-AC5 | tier 1 tpx-filter `p16_ac5_a_large_write_does_not_hold_back_another_tenants` (a 1 GiB write against a budget of two windows); `a_request_without_a_length_is_charged_a_window`, `chunked_writes_are_charged_a_window_before_they_send` |
| P16-AC6 | tier 1 tpx-filter `p16_ac6_a_held_answer_goes_on_when_the_bridge_falls_silent`, `p16_ac6_a_body_held_for_a_silent_bridge_is_given_up`, `a_slow_upstream_is_not_a_silent_bridge` |

## Latency

- Admission reads one atomic more.
- Writes no longer wait for other writes in their namespace, so their
  latency can only drop.
- The budget charges a write once, at admission, at most a window; it
  no longer accounts per chunk. The quiet-bridge deadline is at most one
  pending timer per captured write, however often the window holds its
  body.
