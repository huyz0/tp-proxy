# P01: Envoy SDK spike

**Goal.** Prove, on stock `envoyproxy/envoy:v1.37.0` with the Rust dynamic-modules
SDK pinned to the same tag, the four Envoy mechanisms the design depends on, and
record each result in an ADR. This phase writes throwaway probe code under
`spikes/` plus the decisions; production code starts in P07.

**Depends on.** P00. **Unblocks.** P07, P09.

## Questions to answer

| # | Question | Preferred answer | Fallback if not |
| --- | --- | --- | --- |
| Q1 | Can a module return `StopIteration` from request headers, complete work on another thread, and resume the stream (scheduler or equivalent callback)? | Yes, via the SDK scheduler | Use the SDK's HTTP callout to the resolver exposed as an Envoy cluster (resolver gains an HTTP or gRPC-over-Envoy front); if neither works, ext_proc becomes primary for misses and the thread escalates |
| Q2 | Can the module set `x-tpx-cluster`, clear the route cache, and have header-matched routes pick a region cluster? | Yes (envoy-osproxy does this) | Dynamic forward proxy with `:authority` |
| Q3 | Can the upstream credential be applied so the **mirror leg never carries it**? | Upstream HTTP filter on the turbopuffer cluster only (for example `header_mutation` or `credential_injector` as an upstream filter, fed from dynamic metadata the module sets, or a static SDS secret for single-key deployments) | Mirror-specific header removal if v1.37 supports it; the bridge strips `authorization` as a second guard in every case |
| Q4 | Do Envoy's gRPC access logs carry `x-request-id`, response code, and our `x-tpx-*` request headers, and can the module emit counters through the SDK (or must it serve a reserved admin path)? | Yes, and SDK metrics | Reserved `/_tpx/metrics` on an admin listener |
| Q5 | Can the module pass request body chunks through while scanning (no full buffering), insert bytes into the first chunk, and remove `content-length` with an HTTP/2 upstream? | Yes | Buffer write bodies up to a cap and refuse larger ones with 413, recorded as a known limit |

## Tasks

| ID | Task |
| --- | --- |
| P01.1 | Module image build (`deploy/docker/module.Dockerfile`, Rust plus clang, then `envoyproxy/envoy:v1.37.0`, `ENVOY_DYNAMIC_MODULES_SEARCH_PATH`), `xtask images module` |
| P01.2 | Probe Q1 with a 50 ms sleep on the module runtime, measured with the three-leg method |
| P01.3 | Probe Q2 and Q5 against a recording upstream |
| P01.4 | Probe Q3 and Q4 with a mirror cluster and an access-log gRPC receiver |
| P01.5 | ADRs 0016 to 0019 recording each answer, with the measured numbers |

## Acceptance criteria

- **P01-AC1** Given a request whose handling pauses for 50 ms off the worker, when 32 such requests run concurrently on a one-worker Envoy, then all complete in under 150 ms total and the worker serves an unrelated request during the pause.
- **P01-AC2** Given `x-tpx-cluster: b`, when a request passes the probe module, then it reaches cluster `b`.
- **P01-AC3** Given a mirrored write, when the mirror arrives at the probe bridge, then it has no `authorization` header, while the primary upstream received one.
- **P01-AC4** Given a request, when its access-log entry arrives, then it carries the request id, status, and `x-tpx-tenant`.
- **P01-AC5** Given a 64 MiB streamed body, when it passes the probe module with 30 bytes inserted after the first `{`, then the upstream receives exactly the original plus those bytes and Envoy's memory stays under 32 MiB above baseline.

## Gate

`cargo xtask gate P01`: ADRs 0016 to 0019 exist with status Accepted and each
names its measured result; the probe tests are recorded as passing in the ADRs
(they run with `--ignored` and Docker). If Q1 has no workable answer, the phase
ends by escalating, not by picking a fallback silently.
