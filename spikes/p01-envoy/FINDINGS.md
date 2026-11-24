# P01 findings: the Envoy v1.37.0 Rust SDK does what the design needs

**Verdict: nothing blocks the design.** All five questions in
[P01](../../docs/plan/phases/P01-envoy-spike.md) have their preferred answer.
The answer to Q3 comes with two configuration hazards that P07 and P09 must
respect. Both are written into ADR 0018 and pinned by the probe tests:

1. **Do not carry the credential in dynamic metadata.** Envoy's gRPC access
   log ships every dynamic metadata namespace to its receiver, and that
   receiver is the capture bridge. Use filter state instead. Upstream filters
   can read it, and the access log only ships it if it is listed.
2. **Never list `authorization` (or any credential header) in an access log.**
   The upstream filter that injects the credential edits the same request
   header map the access log reads, so a log that lists `authorization` sees
   the injected key.

Decisions: [0016](../../docs/decisions/0016-async-resume-uses-the-sdk-scheduler.md),
[0017](../../docs/decisions/0017-routing-and-streamed-body-rewrite-in-the-module.md),
[0018](../../docs/decisions/0018-upstream-credential-is-an-upstream-filter-fed-by-filter-state.md),
[0019](../../docs/decisions/0019-access-log-and-sdk-metrics.md).

## Setup

- Stock `envoyproxy/envoy:v1.37.0` (`3909deb1…/1.37.0/Clean/RELEASE/BoringSSL`),
  run with `--concurrency 1` (one worker).
- `envoy-proxy-dynamic-modules-rust-sdk` from git tag `v1.37.0`, with
  Rust 1.97 and clang. The built `.so` needs at most `GLIBC_2.34`, and the
  image ships 2.35.
- Every probe ran twice: once on the binary copied out of the image (so RSS
  can be read from `/proc`), and once inside the stock image with the module
  mounted (`ENVOY_DOCKER=1`). All 9 probes passed both ways.
- The host is a 4 vCPU cloud VM. Envoy, the client and the upstreams share
  those cores, so absolute latencies are inflated. The *differences* between
  legs are the numbers to use.

## Results by acceptance criterion

| AC | Result | Measured |
| --- | --- | --- |
| P01-AC1 | **Pass** | 32 concurrent requests, each paused 50 ms on the module runtime, all done in **56.6 to 58.0 ms** total (budget 150 ms). An unrelated request sent 10 ms into the pause was answered in **0.9 to 3.1 ms** and finished before any paused request resumed. |
| P01-AC2 | **Pass** | `x-tpx-cluster` plus `clear_route_cache` picks cluster `a` or `b`, both inline and after a resume. The rewritten `:path` is what reaches the upstream, over HTTP/2. |
| P01-AC3 | **Pass** | The primary leg receives `authorization: Bearer <tenant key>`. The mirror (bridge) receives no `authorization`, and neither the tenant key nor the client token appears in any header. The body is identical on both legs. A single-key deployment also works with `credential_injector` and an SDS secret. |
| P01-AC4 | **Pass** | The gRPC access-log entry carries `request_id`, `response_code` 200, `x-tpx-tenant`, `x-tpx-cluster` and `upstream_cluster`. SDK counters and histograms show up in `/stats` and `/stats/prometheus` (prefix `dynamicmodulescustom.`). |
| P01-AC5 | **Pass** | A 64 MiB body with 30 bytes inserted after the first `{` arrives exactly (length and SHA-256 match), with no `content-length`, over HTTP/2. Envoy's RSS grew **18 to 19 MiB** inline and **3 to 5 MiB** when the body arrived during a 50 ms pause (budget 32 MiB). |

Three extra probes:

- **Whole body buffered during a pause.** A body that arrived entirely while
  the headers were paused was injected in `on_scheduled`.
- **Client gone mid-pause.** 50 clients dropped their connections while
  paused. The late scheduler commits were discarded, Envoy kept serving, and
  nothing was forwarded upstream.
- **Responses pass through.** A 64 MiB response streamed through. When the
  upstream sent 4 chunks 100 ms apart, the first chunk reached the client at
  about 1.3 ms and the last at about 305 ms, so the response is not buffered.

### Where the AC5 memory goes

Envoy's own streaming window accounts for all of it. The module adds nothing
measurable. The mirror doubles it. Peak tcmalloc-allocated bytes above
baseline:

| Leg | 16 MiB body | 64 MiB body | 256 MiB body |
| --- | --- | --- | --- |
| router only (no module) | 11.7 MiB | 16.4 to 17.9 MiB | 17.6 MiB |
| module, no injection | 9.2 MiB | 15.6 to 17.1 MiB | 17.2 MiB |
| module + injection | 12.2 MiB | 16.1 to 17.4 MiB | 17.2 MiB |
| module + injection + mirror | 18.4 MiB | 30.6 to 33.9 MiB | 30.9 MiB |

Memory levels off at about 17 MiB (about 31 MiB with the mirror) however
large the body is, so the body streams and is never held whole. Setting
`per_connection_buffer_limit_bytes` to 64 KiB on the listener and clusters
changed nothing, so the window sits elsewhere in Envoy's HTTP/1-to-HTTP/2
path. **For P09:** every mirrored write costs a second window of about 15 MiB
while it is in flight. That is per concurrent large write, so the bridge's
read speed and the mirror cluster's limits matter. AC5's 32 MiB bound is
asserted on a route without the mirror. The mirrored figure is measured by
`p01_ac5_memory_breakdown` and not asserted.

## Latency (three-leg method, plus the two resume paths)

`cargo run --release --bin bench -- 20000 1`: one keep-alive connection,
closed loop, `GET /v2/namespaces/ns/query`, one-worker Envoy. The leg named
"envoy" is the router-only listener. Medians over 5 runs, in µs:

| Leg | p50 | p90 | p99 | Added over previous |
| --- | --- | --- | --- | --- |
| direct to upstream | 14 | 19 | 40 | |
| Envoy only | 183 to 215 | 247 to 324 | 420 to 800 | Envoy itself |
| Envoy + module, cache-hit path (path rewrite, 3 headers set, 6 removed, route re-match) | 213 to 242 | 326 to 421 | 670 to 882 | **+25 to 50 µs** p50 |
| Envoy + module, miss path with a 0 ms resolve (runtime task, then scheduler commit) | 313 to 363 | 500 to 720 | 890 to 1320 | **+80 to 120 µs** over the hit path |
| Envoy + module, Envoy HTTP callout to a resolver cluster (a real round trip) | 354 to 384 | 545 to 652 | 1070 to 1361 | +40 to 60 µs over the 0 ms scheduler path |

At 32 concurrent connections: Envoy only 18.8k req/s at p50 1.65 ms, the
hit path 14.6k req/s at 2.07 ms, the 0 ms resume 11.0k req/s at 2.74 ms.

How to read this:

- **The hit path costs tens of µs.** Some of that is this probe's
  allocations: it copies headers into `String`s and re-matches the route on
  every request. P07 should measure its own hit path against this number
  with `tpx-bench` before optimising.
- **The miss path's handoff costs about 100 µs on this VM.** That is two
  cross-thread wakeups: the worker wakes the runtime, then the runtime's
  commit wakes the worker. It is paid only on a cache miss, which already
  pays a resolver round trip. It is not worth optimising before P12.
- **An HTTP callout is not a faster miss path.** It includes a real round trip
  and still came out only slightly slower than a 0 ms runtime resolve. It
  stays a viable fallback, but it has no latency edge that would justify
  exposing the resolver as an Envoy cluster.
- `tokio::time::sleep(50ms)` overshoots by 2 to 2.6 ms (p50 about 2.3 ms, from
  the module's `tpx_probe_resume_overshoot_us` histogram), which is the
  timer's millisecond granularity. Resolver deadlines should be measured
  against a clock, not trusted to sub-ms precision.

## SDK and Envoy behaviour P07 must design around

- **While a stream is paused at the header phase, `on_request_body` must
  return `StopIterationAndWatermark`.** Envoy's filter contract says
  `Continue` from the data phase resumes the stopped headers too, which would
  forward the request before the resolve finished. The probe follows this
  rule, so the early-forward failure itself was not reproduced. With
  watermark, Envoy holds the early body under flow control, not against a
  hard buffer limit. That is why the paused AC5 run used *less* memory.
- **Body that arrived during the pause sits in the buffered body when
  `on_scheduled` runs.** Inject into it there (`get_buffered_request_body`,
  drain, append) before `continue_decoding`. Later chunks go through
  `on_request_body` as received chunks. The probe handles both cases, and AC5
  passes in both.
- **Inserting into a chunk means copying that one chunk.** The SDK can only
  drain from the front and append at the back. Only the chunk that holds the
  first `{` is copied, never the body.
- **Call `clear_route_cache` after the final `:path` and `x-tpx-cluster`
  are set**, including after a resume.
- **`on_scheduled` is only delivered if the filter is still alive.** A
  scheduler handle can be dropped from any thread.
- **`send_http_callout` needs `:method`, `:path` and `host`**, and the target
  must be a configured cluster.
- **SDK metrics need no admin path.** `define_counter` and `define_histogram`
  run in the config factory. The metrics show up under
  `dynamicmodulescustom.<name>` in `/stats`, and unprefixed in
  `/stats/prometheus`. Histograms show up after the stats flush
  (`stats_flush_interval`).
- **Build the module on a glibc no newer than 2.35.** A Debian bookworm
  builder (2.36) can produce a `.so` the image cannot load, so
  `module.Dockerfile` builds on the image's own Ubuntu 22.04 base.

## Not done here (by agreement with P00)

- `xtask images module` and `deploy/docker/module.Dockerfile`. The
  Dockerfile is `spikes/p01-envoy/module.Dockerfile`. Wiring it into xtask
  is a small follow-up after P00's PR merges. **The image build itself was
  not verified here:** this sandbox's Docker build cannot reach the internet
  (rustup and Docker Hub were refused or rate-limited). What *was* verified
  is that a `.so` built against glibc 2.34 or older loads and passes every
  probe inside the unmodified `envoyproxy/envoy:v1.37.0` image.
- The ADR index rows for 0016 to 0019 in `docs/decisions/README.md`. That
  file arrives with P00's PR, so the rows are a one-line follow-up.
- `cargo xtask gate P01`. The ADRs it checks exist with status Accepted, but
  the gate itself is P00's code.

## Reproduce

```bash
cd spikes/p01-envoy/module && cargo build --release
cd ../harness
cargo test --release -- --ignored --test-threads=1 --nocapture   # native, copies envoy out of the image
ENVOY_DOCKER=1 cargo test --release -- --ignored --test-threads=1 --nocapture   # inside the stock image
cargo run --release --bin bench -- 20000 1
```
