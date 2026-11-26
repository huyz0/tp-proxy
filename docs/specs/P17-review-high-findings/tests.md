# P17 tests

| AC | Tier 1 | Docker |
|---|---|---|
| P17-AC1 | `tpx-resolver` client: pushes reach the callback, `UNIMPLEMENTED` ends the watch, a resolver that is down does not | `read`, both backends: a pushed invalidation makes the next request a miss |
| P17-AC2 | `tpx-route` `map_location`; the filter maps a 202's header and leaves a 303's | `isolation`: an async copy's `Location` is polled through the proxy |
| P17-AC3 | `tpx-bridge` `admin_reply` and `Health`: a stopped, panicked or aborted task and a full spool; `tpx-extproc` side port `/live` and `/ready`; both bootstraps put the health check before the brain | `isolation`: `/healthz` is 200 with no resolve and nothing upstream |
| P17-AC4 | `tpx-extproc` `bind_socket` sets the mode; `--socket-mode` parses octal; the testkit sets no `ENVOY_UID` | `read` (both backends), `write`, `capture` with Envoy as uid 101 |
| P17-AC5 | `tpx-filter` shared budget released from another thread; `tpx-extproc` capture streams against a fake bridge, the stream holds and extends, the mode, the config needs `--bridge` | `capture --backend extproc`: the capture tier on ext_proc |
| P17-AC6 | `xtask` reads `ci.yml`: every PR runs the tiers on both backends and `--prove` | the CI run of this pull request |

## Latency

- The watch is a background stream on the resolver runtime; the request
  path is unchanged.
- `Location` is read only on a 202.
- The health check filter adds one exact `:path` comparison per request.
