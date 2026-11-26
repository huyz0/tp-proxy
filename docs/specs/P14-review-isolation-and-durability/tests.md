# P14 test plan

| Criterion | Test |
|---|---|
| P14-AC1 | tier 1 tpx-cache `p14_ac1_two_callers_of_one_tenant_keep_their_own_grant`; tpx-filter `p14_ac1_a_principal_never_gets_another_principals_grant` (key and DELETE permission through the brain) |
| P14-AC2 | tier 1 tpx-cache `p14_ac2_a_read_answer_does_not_serve_a_mutation`; tpx-filter `p14_ac2_a_read_grant_is_not_reused_for_a_route_the_resolver_refuses` |
| P14-AC3 | tier 1 tpx-cache `p14_ac3_a_refusal_holds_for_its_route_only`; tpx-filter `p14_ac3_a_refusal_for_one_route_does_not_refuse_the_others` |
| P14-AC4 | tier 1 tpx-cache `p14_ac4_invalidation_drops_every_callers_grant` |

## Not tested

- A real disk filling under Envoy: the spool test fails writes with a
  small tmpfs where one is available, and with an injected writer error
  everywhere else.
