# Performance results

Measured by the `scale` Docker tier (`cargo xtask e2e scale [--backend
extproc]`, P12) and the `perf` tier (P07, P11). The records are written to
`target/perf/` and judged by `cargo xtask gate P12` against
`xtask/src/budgets.rs`; ADR 0029 says how the sweep and soak are judged.

Every number here comes from the shared cloud sandbox: four vCPUs running
the load generator, Docker, the mock turbopuffer and Envoy's single worker
at once. A quiet host gives lower absolute numbers; what matters is the
difference between the legs, which share the host request by request.

## Capacity

Requests a second on a given number of CPUs, and write latency from one
row to 50,000: see [capacity.md](capacity.md).

## Concurrency sweep

See [sweep.md](sweep.md).

## Soak and resolver outage

See [soak.md](soak.md).

## Cold-start storm

1,000 concurrent requests for one new tenant, the resolver holding the
resolve 500 ms: 1 resolver call, every request routed (404 from the mock,
which holds no such namespace). Budget: exactly 1.
