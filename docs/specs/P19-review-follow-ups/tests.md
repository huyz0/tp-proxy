# P19 tests

| AC | Tier 1 | Docker |
|---|---|---|
| P19-AC1 | `tpx-filter` pass-through (fakes, P12.13) | `read`, both backends |
| P19-AC2 | `tpx-filter` capture flow (fakes, P13) | `capture`, both backends |
| P19-AC3 | `xtask` gate table and `cache_miss` judge | `perf` (miss leg), `scale` both backends (soak with capture), `capacity` |
| P19-AC4 | `tpx-cache` key view and striped counters | (bench: `contention`, recorded) |

## Latency

P19.4 is the one change on the request path, and it removes work: a
warm hit no longer takes the key-set read lock or adds to a counter
every thread shares. The three-leg and capacity records in the P19 gate
cover it.
