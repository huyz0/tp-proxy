# P17: Review fixes, the remaining high findings

**Goal.** Close the high findings of the end-to-end review of 2026-11-26
that P14 and P16 left: revocation reaches the cache at once, async
operations can be polled through the proxy, the ext_proc backend
captures mutations, health endpoints report health, the guide's stock
Envoy reaches its sockets, and CI runs the tiers that hold isolation and
capture.

**Depends on.** P16. **Unblocks.** the last review-fix phase.

Group 3 of the review fixes Huy asked for on 2026-11-26. The review
report is the Claude Doc "tp-proxy end-to-end review"; its IDs (H6 to
H11) are quoted in the tasks. On 2026-11-26 Huy chose, on decision cards,
to rewrite `Location` headers and add Envoy's `/healthz`, and to build
ext_proc capture in this phase rather than only document its absence.

## Scope

- Both backends follow the resolver's `WatchInvalidations` stream and
  drop the grants it names (H6).
- A 202's `Location` names the logical namespace, so a client can poll
  the operation through the proxy (H7).
- The ext_proc backend captures mutations with the same capture stream,
  backpressure and acknowledgement as the module (H8).
- The bridge's `/ready` fails when its pipeline is gone or its spool is
  full, `/live` is added, ext_proc serves `grpc.health.v1`, and the
  shipped Envoy configs answer `/healthz` (H9).
- CI runs the Docker tiers that hold isolation, credentials and capture,
  and their `--prove` controls, on pull requests (H10).
- The stock Envoy, running as uid 101, can reach the resolver and
  ext_proc sockets, and the guide says how (H11).

Out: the review's medium and low findings, which P18 takes.

## Tasks

See [the spec's tasks](../../specs/P17-review-high-findings/tasks.md).

## Acceptance criteria

See [the spec](../../specs/P17-review-high-findings/spec.md).

## Gate

`cargo xtask gate P17`: `ci` passes, the changed crates hold their
coverage floors, criteria traced, and the read, write, isolation and
capture tiers pass on both backends.
