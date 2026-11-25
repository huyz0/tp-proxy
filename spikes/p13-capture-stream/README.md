# P13.2 spike: capture on the SDK's side stream

Throwaway probe code for P13 (ADR 0031). **Results are in
[FINDINGS.md](FINDINGS.md).** Outside the workspace and every check.

| Path | What |
| --- | --- |
| `module/` | The probe cdylib (`libtpx_p13_probe.so`), driven by `x-cap*` headers |
| `envoy/probe.yaml` | Module listener, plain listener, the upstream and bridge clusters (h2c) |
| `harness/` | The bridge stand-in, an Envoy launcher, and the `probe` and `one` binaries |

## Run

Needs the Envoy binary at `../p01-envoy/harness/target/envoy-v1.37.0`
(copy it out of `envoyproxy/envoy:v1.37.0`).

```bash
(cd module && cargo build --release)
cd harness && cargo build --release
./target/release/probe all          # latency | refuse | down | slow | huge
FAST=1 ./target/release/probe latency
./target/release/one 10 20          # one 10 MiB write, bridge at 20 MiB/s
```
