# P18 tasks

One task, one commit, every commit green.

| ID | Task | Status |
|---|---|---|
| P18.1 | Spec, phase file, gate row | done |
| P18.2 | Protocol edges and diagnostics: branching.parent, route and idle timeouts, Retry-After, admin on localhost, bridge body limit, inline start callbacks, resolver outcomes, grant errors, opt-in access log (M6, M9, M11, M13, M15, M17, L12) | done |
| P18.3 | Review tests and build checks: Envoy pin drift check, `--help` on every binary, extproc image links C, captured chunk scratch, cache collision guard, mutant triage (M16, L1, L8, L9, L13) | done |
| P18.4 | Docs pass: ordering, cache cold on config update, perf evidence, resolver outage bound, capture alerts and superseded ADRs, record encryption pointer, P12 tag status, sizing, upgrade order, image names, README, client error reference (M3, M8, M10, M14, M18, L3, L4, L5, L6, L10, L11, L12) | done |
| P18.5 | Review fixes: the access log drops client-sent `x-tpx-*` headers before any filter, only the proxy's own 503s promise Retry-After and a safe retry, source resolves count their outcome, data and trailer sends swallow inline callbacks, the capture scratch buffer is bounded, sharper metric tests | done |
| P18.6 | Cover the host's capture accessors, which only the out-of-workspace module and the ext_proc service called, so tpx-filter holds its 95% floor | done |
| P18.7 | Gate passed: P18 marked done | done |
