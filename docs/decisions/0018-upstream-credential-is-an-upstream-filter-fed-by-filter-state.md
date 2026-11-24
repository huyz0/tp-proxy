# 0018. The upstream credential is added by an upstream filter on the turbopuffer clusters, fed from filter state

Status: Accepted
Date: 2026-11-24
Plan question: Q3 in [P01](../plan/phases/P01-envoy-spike.md). Implements [0012](0012-the-upstream-credential-never-reaches-the-mirror-or-kafka.md).

## Context

ADR 0012 says the turbopuffer credential never reaches the mirror leg or
Kafka. Mirroring copies the downstream request headers. The gRPC access log
goes to the same bridge that writes to Kafka. P01 tested where the credential
can live on stock Envoy v1.37.0.

## Decision

- The module removes the client's `authorization` header and every
  configured credential header.
- The module puts the per-tenant credential in **filter state**
  (`set_filter_state_bytes("tpx.credential", …)`). It never goes in a request
  header or in dynamic metadata.
- Each turbopuffer cluster runs an upstream HTTP filter chain:
  `header_mutation` sets `authorization: Bearer
  %FILTER_STATE(tpx.credential:PLAIN)%`, then `upstream_codec`. The mirror
  cluster has no such filter.
- Single-key deployments may instead use `credential_injector` with a
  generic SDS secret as the upstream filter. No module involvement is needed.
- Access-log configuration never lists `authorization` or any credential
  header, and never lists `tpx.credential` in `filter_state_objects_to_log`.
  The bridge strips `authorization` as a second guard (ADR 0012).

Measured results (passing):

- P01-AC3 (`p01_ac3_mirror_has_no_credential`): the primary upstream received
  `Bearer <tenant key>`. The mirror received no `authorization`, and neither
  the tenant key nor the client token appeared in any of its headers. This
  held inline and after a resume. The SDS `credential_injector` variant also
  worked.
- P01-AC4 (`p01_ac4_access_log_fields`): with the credential in filter state,
  it appears in neither the entry's `metadata` nor its
  `filter_state_objects`. The probe config deliberately lists
  `authorization` in the logged headers, and through that header the entry
  *does* carry the injected credential, which is hazard 2 below.

## Consequences

Two hazards found by the probe, each pinned by an assertion so a change in
Envoy's behaviour shows up:

1. **Dynamic metadata reaches the bridge.** Envoy's gRPC access log puts every
   dynamic metadata namespace in `common_properties.metadata`. With the
   credential in metadata (the first design tried), the bridge received it in
   every log entry. Filter state is shipped only when it is listed.
2. **The upstream filter mutates the request header map the access log
   reads.** An access log that lists `authorization` records the injected
   tenant credential. The mirror is safe because the router copies the shadow
   request before the upstream filters run. That ordering is what AC3
   asserts. The access log is safe only by configuration, which P07's
   `deploy/envoy` config and the `xtask secrets` checks must enforce.

## Alternatives rejected

**Module sets `authorization` and the mirror policy removes it
(`request_headers_mutations` on `RequestMirrorPolicy`, available in v1.37).**
It depends on every mirror policy being configured correctly, and the
credential would sit in the downstream header map from the header phase on.
Kept only as a fallback.

**Dynamic metadata as the carrier.** It works for the upstream filter, but
it leaks to the access-log receiver (hazard 1).
