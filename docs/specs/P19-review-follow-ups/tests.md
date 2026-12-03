# P19 tests

| AC | Tier 1 | Docker |
|---|---|---|
| P19-AC1 | `tpx-filter` pass-through (fakes, P12.13) | `read`, both backends |
| P19-AC2 | `tpx-filter` capture flow (fakes, P13) | `capture`, both backends |
| P19-AC3 | `xtask` gate table and `cache_miss` judge | `perf` (miss leg), `scale` both backends (soak with capture), `capacity` |

## Latency

Nothing on the request path changes in P19: it adds tests and
measurements.
