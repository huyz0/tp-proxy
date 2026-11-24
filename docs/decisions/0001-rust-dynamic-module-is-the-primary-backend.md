# 0001. A Rust dynamic module is the primary backend; ext_proc is a second transport

Status: Accepted
Date: 2026-11-24
Plan decision: D1 in [00-requirements.md](../plan/00-requirements.md)

## Context

The proxy must run in a stock Envoy (R1) and add no measurable latency on a cache hit (R2). Envoy offers five extension points that can rewrite a request. envoy-osproxy measured the same filter logic as a dynamic module at about 0 ms over Envoy alone and as ext_proc at about +2.3 ms p50, the cost of a gRPC round trip per request phase. proxy-wasm copies every body chunk across the sandbox boundary, which matters for 512 MB writes. Lua and ext_authz cannot rewrite request bodies, and CMEK injection is a body rewrite.

## Decision

The filter brain (`tpx-filter`) is a pure state machine over an `EnvoyActions` trait. The primary backend is a Rust dynamic module (`tpx-module`, a cdylib over `tpx-module-sdk`) loaded by a stock Envoy v1.37. ext_proc (`tpx-extproc`, P11) drives the same brain over gRPC for operators who want crash isolation. The module and its SDK glue are excluded from the Cargo workspace, because the SDK needs libclang and pins an Envoy ABI, so `cargo xtask ci` stays pure Rust.

## Consequences

- Near-zero added latency, and one brain tested once for both transports.
- A module panic takes down an Envoy worker, so library code denies `unwrap`, `expect` and `panic` through the workspace lints, and the release profile aborts rather than unwinding across the C ABI.
- The module is tied to an Envoy version through the SDK's ABI hash. Upgrading Envoy means rebuilding the module.
- Two crates live outside the workspace and are covered by e2e rather than tier 1 tests.

## Alternatives rejected

**ext_proc only.** Process isolation and no ABI coupling, and a crash cannot touch Envoy. Rejected as primary because the +2.3 ms per request is several times the cache-hit budget; kept as the second backend.

**proxy-wasm.** Portable across proxies and sandboxed. Rejected because bodies are copied across the sandbox, and the Rust SDK's async support is weaker than the native SDK's.

**Lua or ext_authz.** Simple to deploy. Rejected because neither can rewrite a request body, so CMEK injection is impossible.
