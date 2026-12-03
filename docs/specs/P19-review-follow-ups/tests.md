# P19 tests

| AC | Tier 1 | Docker |
|---|---|---|
| P19-AC3 | `xtask` gate table and `cache_miss` judge | `perf` (miss leg), `scale` both backends (soak with capture), `capacity` |

## Latency

Nothing on the request path changes in P19: it adds tests and
measurements.
