# P14 test plan

| Criterion | Test |
|---|---|
| P14-AC1 | tier 1 tpx-cache `p14_ac1_two_callers_of_one_tenant_keep_their_own_grant`; tpx-filter `p14_ac1_a_principal_never_gets_another_principals_grant` (key and DELETE permission through the brain) |
| P14-AC2 | tier 1 tpx-cache `p14_ac2_a_read_answer_does_not_serve_a_mutation`; tpx-filter `p14_ac2_a_read_grant_is_not_reused_for_a_route_the_resolver_refuses` |
| P14-AC3 | tier 1 tpx-cache `p14_ac3_a_refusal_holds_for_its_route_only`; tpx-filter `p14_ac3_a_refusal_for_one_route_does_not_refuse_the_others` |
| P14-AC4 | tier 1 tpx-cache `p14_ac4_invalidation_drops_every_callers_grant` |
| P14-AC5 | tier 1 tpx-bridge `p14_ac5_a_failed_append_rolls_back_to_the_last_whole_frame`, `p14_ac5_a_failed_roll_removes_the_segment_it_opened` (a frame torn half way by an injected write error) |
| P14-AC6 | tier 1 tpx-bridge `p14_ac6_capture_streams_are_taken_on_loopback_by_default`; the testkit's `the_bridge_reads_its_config_and_keeps_its_spool_in_a_volume` (the Docker tiers listen on the network) |

## Not tested

- A real disk filling: the spool tests tear a frame with an injected
  write error, which leaves the file as a full disk does. The review's
  reproduction on a 1 MiB tmpfs needs root to mount and is not in the
  suite.
