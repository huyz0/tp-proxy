# P14: Review fixes, isolation and durability

**Goal.** Close the three critical findings of the end-to-end review of
2026-11-26 and the cache findings that share their fix: a caller is only
ever served the grant the resolver gave that caller for that kind of
route, a disk-full bridge never loses a record it acknowledged, and only
Envoy can reach the bridge's capture port.

**Depends on.** P13. **Unblocks.** the later review-fix phases.

Huy asked on 2026-11-26 for the review's findings to be fixed, one pull
request per group, starting with this one. The review report is the
Claude Doc "tp-proxy end-to-end review"; its IDs (C1, H1, M1, M2, C2, C3)
are quoted in the tasks.

## Scope

- The grant cache keeps one grant per fingerprint, not one per
  `(tenant, namespace)`, so two callers of one tenant never share an
  answer (C1).
- Fingerprints carry a route class, so a grant answered for a read never
  serves a mutation (H1); refusals are remembered per route (M1).
- An invalidation racing a resolve cannot leave the older answer cached
  (M2).
- The spool rolls a failed append back to the last whole frame, so a
  disk-full error neither wedges the sender nor truncates acknowledged
  records on restart (C2).
- The bridge's capture and admin listeners default to loopback (C3).

Out: everything else in the review, which later phases take.

## Tasks

See [the spec's tasks](../../specs/P14-review-isolation-and-durability/tasks.md).

## Acceptance criteria

See [the spec](../../specs/P14-review-isolation-and-durability/spec.md).

## Gate

`cargo xtask gate P14`: `ci` passes, the cache, filter and bridge coverage
floors hold, criteria traced.
