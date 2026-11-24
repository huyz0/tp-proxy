# P07: Filter brain and dynamic module, read routes end to end

**Goal.** A real request through stock Envoy and the `tpx` module reaches the
right physical namespace in the right region with the right credential, for every
route that does not need body changes. First integration point.

**Depends on.** P01 (mechanisms), P02 (harness), P06 (cache). **Unblocks.** P08, P11.

## Scope

- `tpx-filter`: per-request state machine `Start -> Resolving -> Routed -> Done`
  over an `EnvoyActions` trait (set and remove request headers, set path, set
  cluster and clear route cache, local reply, pause and resume hooks, body
  read and replace, response header and body access). Owns: classify, permission
  check, fingerprint lookup, resolve on miss, rewrite, credential application per
  ADR 0018, response mapping for list and metadata. Fully tested with
  `FakeActions`, `FakeResolver`, `FakeClock`.
- `tpx-module-sdk` and `tpx-module`: the SDK glue for Envoy v1.37 adapting
  callbacks to `EnvoyActions`, with the async-resume mechanism chosen in ADR 0016.
  A small Tokio runtime per filter config runs resolves; the worker thread never
  blocks on it. Responses for routes other than list and metadata are not buffered.
  Request headers are read once into a compact form, not copied per phase.
  Filter config (JSON in `filter_config`): resolver socket path, deadline, cache
  caps, credential header names to strip, context field name, admin settings.
- Observability: counters (requests by route and outcome, cache counters from
  P06, resolver latency histogram, local replies by code) exported per ADR 0019;
  `x-tpx-decision` response header (route, cache result, region; no tenant, no
  namespace) behind a config switch.
- `deploy/envoy/module.yaml` with header-matched routes per region and the
  upstream credential mechanism.
- Benches: query hit path instructions and allocations, recorded as the first budgets.

## Tasks

| ID | Task |
| --- | --- |
| P07.1 | `EnvoyActions` trait and `FakeActions` |
| P07.2 | State machine for header-only routes with fakes |
| P07.3 | Credential handling and header stripping |
| P07.4 | List and metadata response mapping in the filter |
| P07.5 | Module SDK glue and async resume |
| P07.6 | Module image and bootstrap config |
| P07.7 | e2e against minifugu and the mock: every read route, isolation tests |
| P07.8 | Counters, decision header, benches, budgets |

## Acceptance criteria

- **P07-AC1** Given tenant `acme` and logical `orders`, when the client queries `/v2/namespaces/orders/query` through Envoy, then minifugu receives `/v2/namespaces/t_acme__orders/query` and the client gets its rows.
- **P07-AC2** Given the client's `authorization: Bearer client-token`, when the request reaches the mock, then the mock sees the upstream key and never `client-token`.
- **P07-AC3** Given tenants `acme` and `globex`, when `globex` targets `orders`, then it reaches `t_globex__orders`, never `t_acme__orders`; list for `globex` never shows `acme` namespaces.
- **P07-AC4** Given an unknown route, when sent, then 404 `route_not_supported` and nothing reaches upstream.
- **P07-AC5** Given `x-tenant: refuse-x`, then 403 `tenant_refused`; given `boom-x` with no cached grant, then 503 `resolver_unavailable`.
- **P07-AC6** Given a resolver that takes 30 ms, when 100 requests for new tenants run on a one-worker Envoy, then cached-tenant requests interleaved with them add under 2 ms at p50 and p90 over a quiet run of the same loop, and none takes 15 ms, half of one held resolve (the worker is never blocked; ADR 0024).
- **P07-AC7** Given region `b` in the grant, when routed, then the request reaches cluster `b`.
- **P07-AC8** Given a cache hit, when benchmarked, then instructions and allocations are within the recorded budget.
- **P07-AC9** Given a query response of 10 MiB, when it passes the module, then it is not buffered (Envoy memory stays under 4 MiB above baseline).

## Gate

`cargo xtask gate P07`: `ci` passes, 95% coverage for `tpx-filter`, `xtask e2e read` passes on the module image, three-leg latency for a cache hit within the budgets in [../03-testing-and-performance.md](../03-testing-and-performance.md), criteria traced.
