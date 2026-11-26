# P18 tests

| AC | Tier 1 | Docker |
|---|---|---|
| P18-AC1 | `tpx-route` metadata mapping | |
| P18-AC2 | `tpx-testkit` the deploy bootstraps | every tier runs on the same generators |
| P18-AC3 | `tpx-route` `local_reply`; `tpx-extproc` the immediate response's headers | `read` (resolver down) and `capture` (bridge down), both backends |
| P18-AC4 | `tpx-bridge` config defaults | |
| P18-AC5 | `tpx-module-sdk` `stream` (outside the workspace: `cd crates/tpx-module-sdk && cargo test`) | |
| P18-AC6 | `tpx-core` outcome labels; `tpx-filter` metrics on a refusal and a missing credential; `tpx-extproc` rendering | `read`, both backends: the access log |
| P18-AC7 | `xtask` `envoy_pin` | |
| P18-AC8 | each binary's CLI test; `xtask` images | |
| P18-AC9 | `tpx-module-sdk` `actions` (outside the workspace) | `write`, `capture`, module backend |
| P18-AC10 | `tpx-cache` keys | |

## Latency

- `Retry-After` is one more header on a 503 only.
- The outcome counter is one increment per miss, off the hit path.
- The access log is off by default.
- The captured chunk is no longer zeroed and copied per chunk: one
  thread-local buffer, and only the chunk the strip cut is zeroed.
