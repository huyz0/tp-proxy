# P18 spec: review fixes, the medium and low findings

## Problem

The review of 2026-11-26 left these after P14, P16 and P17 (IDs from the
report):

1. **Protocol edges.** Metadata `branching.parent` left with the physical
   name (M9). Turbopuffer routes had `timeout: 0s`, so a hung upstream
   held a stream, and under capture its budget, forever (M6). No 503
   said when to retry (L12). The bridge dropped bodies over 256 MiB that
   turbopuffer accepts (512 MB), so they were applied but never captured
   (M11). A capture stream the router answered locally as it started ran
   its headers and complete callbacks inline, which the module did not
   swallow, so the write waited out its timeout (M17).
2. **Diagnostics.** No access log, no resolver outcome by gRPC code, and
   an unknown `secret_ref` looked like any other bad grant (M13).
3. **Deploy hygiene.** The admin API listened on every address (M15); the
   Envoy version is repeated with no drift check (M16); no binary
   answers `--help` (L13).
4. **Hot path and tests.** Every captured chunk is copied and zero-filled
   (L1); cache contention across workers was never measured (M7); the
   review's tests for the tenant collision guard and a mutant are not in
   the tree (L8, L9).
5. **Docs.** Several pages still describe capture before P13 and miss
   bounds and sizing (M3, M8, M10, M14, M18, L3 to L6, L10 to L12).

## Design

- **Mapping.** `parent` names a namespace inside `branching` only.
- **Timeouts.** Every generated route waits 120 s for turbopuffer's whole
  response once the request is in (`UPSTREAM_TIMEOUT_SECS`), and every
  connection manager resets a stream silent for 60 s
  (`STREAM_IDLE_TIMEOUT_SECS`, above the 15 s ack hold). Past them the
  client gets Envoy's 504 or a reset. Huy chose this on 2026-11-26.
- **Retry-After.** `LocalReply` carries `retry_after`, `"1"` on every 503
  (`resolver_unavailable`, `capture_unavailable`) and nothing else; both
  backends send it. Huy chose this on 2026-11-26.
- **Bridge limit.** `max_body_bytes` defaults to 512 MiB, turbopuffer's
  own limit; the claim check streams such a body.
- **Inline callbacks.** Every capture stream callback that runs inside the
  module's own start or reset is swallowed, and a start that saw one is
  a refusal (ADR 0031, amended).
- **Diagnostics.** `tpx_resolver_outcomes_total{outcome}` counts each
  resolve a request waited on: `ok`, or the gRPC code by name.
  `tpx_grant_errors_total{reason}` counts grants the proxy could not
  serve: `no_credential`, `unroutable`. The testkit's `with_access_log`
  adds the guide's JSON access log (tenant, logical namespace, region,
  status, response code details, never a client header); it ships off,
  as Huy chose on 2026-11-26.
- **Admin.** The shipped configs bind admin to `127.0.0.1`; the
  testkit's stacks keep every address so the host can read it.

## Acceptance criteria

- **P18-AC1** Given metadata whose `branching.parent` names the tenant's
  physical namespace, when it is mapped, then the client sees the
  logical name; a `parent` outside `branching` is left alone.
- **P18-AC2** Given the shipped configs, then every route has a finite
  upstream timeout, every connection manager a stream idle timeout, and
  the admin API listens on localhost only.
- **P18-AC3** Given any local reply, then a 503 carries `Retry-After: 1`
  and no other status does, on both backends.
- **P18-AC4** Given the bridge's defaults, then a body turbopuffer accepts
  (512 MB) is under `max_body_bytes`.
- **P18-AC5** Given a capture stream that ends inside its start, then
  every callback Envoy runs inline is swallowed and the start is a
  refusal.
- **P18-AC6** Given a resolve a request waited on, then its outcome is
  counted by gRPC code; a grant without a usable credential is counted
  by reason; and with the access log on, each request is one line naming
  its tenant, namespace, region and status, the brain's reply told apart
  by its details, and no credential.
- **P18-AC7** Given a file that names the Envoy release, when it names any
  other version than `ENVOY_VERSION`, then `cargo xtask ci` fails naming
  the file and line.
- **P18-AC8** Given any shipped binary, when it is run with `--help`, then
  it prints its usage and exits 0; and the ext_proc image is built as one
  that links C.
- **P18-AC9** Given a captured write whose CMEK member sits in one chunk,
  then only that chunk is zeroed, and the copy for the bridge reuses one
  buffer per thread.
- **P18-AC10** Given two fingerprints whose map hashes collide, then they
  are two keys, and a grant cached for one namespace is never served for
  another.
