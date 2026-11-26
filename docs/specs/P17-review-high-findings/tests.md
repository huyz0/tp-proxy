# P17 tests

| AC | Tier 1 | Docker |
|---|---|---|
| P17-AC1 | `tpx-resolver` client: pushes reach the callback, `UNIMPLEMENTED` ends the watch, a resolver that is down does not | `read`, both backends: a pushed invalidation makes the next request a miss |

## Latency

- The watch is a background stream on the resolver runtime; the request
  path is unchanged.
