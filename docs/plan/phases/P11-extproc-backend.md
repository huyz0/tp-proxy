# P11: ext_proc backend

**Goal.** The same brain behind Envoy's ext_proc, for deployments that want crash
isolation or an independent deploy, passing the same e2e suite.

**Depends on.** P08. **Unblocks.** P12. Can run in parallel with P09 and P10.

## Scope

- `tpx-extproc` binary: tonic `ExternalProcessor` service adapting
  `ProcessingRequest` and `ProcessingResponse` to `EnvoyActions`.
- Processing mode: request headers always; request body `STREAMED` only on write
  routes (mode override per request), response headers and body only for list and
  metadata. Header mutations use `raw_value`, and `:path` is emitted only when it
  changes (envoy-osproxy lessons).
- Per-request cluster selection: set the cluster header and `clear_route_cache: true`,
  with routes built so clearing cannot fall into a 404 trap (envoy-osproxy's
  ext_proc could not do per-request clusters; this must).
- Async resolve is natural here: the service awaits the resolver inside its own
  runtime.
- `deploy/envoy/extproc.yaml` over a Unix socket.

## Tasks

| ID | Task |
| --- | --- |
| P11.1 | Service skeleton and action adapter with unit tests |
| P11.2 | Streamed body mode and mode override per route |
| P11.3 | Cluster selection with route cache clearing |
| P11.4 | Run the P07 and P08 e2e suites against the ext_proc stack (parameterized by backend) |
| P11.5 | Three-leg latency for ext_proc, recorded for the backend comparison |

## Acceptance criteria

- **P11-AC1** Given the e2e suites from P07 and P08, when run with `--backend extproc`, then every test passes.
- **P11-AC2** Given an ext_proc service crash, when a request arrives, then Envoy answers per its configured failure mode (`failure_mode_allow: false` gives 500) and the next request after restart succeeds.
- **P11-AC3** Given region `b`, when routed through ext_proc, then the request reaches cluster `b`.
- **P11-AC4** Given a 256 MiB write, when streamed through ext_proc, then memory in the ext_proc process stays under 32 MiB above baseline.

## Gate

`cargo xtask gate P11`: `ci` passes, 85% coverage for `tpx-extproc`, both backends pass the shared e2e suite, latency recorded, criteria traced.
