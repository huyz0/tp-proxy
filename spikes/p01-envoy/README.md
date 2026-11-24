# P01 spike: Envoy v1.37.0 dynamic-module SDK probes

Throwaway probe code for [P01](../../docs/plan/phases/P01-envoy-spike.md).
**Results are in [FINDINGS.md](FINDINGS.md)**, and the decisions are in ADRs
0016 to 0019 under `docs/decisions/`. Production code starts in P07, and
nothing here is a workspace member.

| Path | What |
| --- | --- |
| `module/` | The probe cdylib (`libtpx_p01_probe.so`), driven by `x-probe-*` headers. Its own Cargo project. |
| `envoy/probe.yaml` | Bootstrap template: module listener, router-only listener, two HTTP/2 region clusters with the credential upstream filter, an SDS `credential_injector` cluster, the mirror (bridge) cluster, a resolver cluster for the callout probe, gRPC ALS. |
| `harness/` | Recording upstream, ALS receiver, Envoy launcher, the probe tests (`tests/probe.rs`) and the latency bench (`src/bin/bench.rs`). |

## Run

Needs Rust, clang/libclang, and Docker (or `ENVOY_BIN` pointing at an Envoy
v1.37.0 binary).

```bash
(cd module && cargo build --release)
cd harness
cargo test --release -- --ignored --test-threads=1 --nocapture                   # Envoy binary copied from the image
ENVOY_DOCKER=1 cargo test --release -- --ignored --test-threads=1 --nocapture    # inside envoyproxy/envoy:v1.37.0
cargo run --release --bin bench -- 20000 1                                       # three-leg latency
cargo xtask images probe                                                         # (repo root) image with the probe baked in
```

The tests are `#[ignore]` because they start Envoy. They need
`--test-threads=1` because AC1 measures time and AC5 measures memory.
