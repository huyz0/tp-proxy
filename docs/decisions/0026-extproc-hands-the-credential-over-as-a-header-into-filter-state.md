# 0026. The ext_proc backend hands the credential over as a header, which Envoy turns into the same filter state

Status: Accepted
Date: 2026-11-24
Builds on: [0018](0018-upstream-credential-is-an-upstream-filter-fed-by-filter-state.md), [0017](0017-routing-and-streamed-body-rewrite-in-the-module.md), [0016](0016-async-resume-uses-the-sdk-scheduler.md). Phase: [P11](../plan/phases/P11-extproc-backend.md)

## Context

The module keeps the tenant's turbopuffer key out of the mirror and the
access log by putting it in filter state (`tpx.credential`), which only the
turbopuffer clusters' upstream `header_mutation` filter turns into
`authorization` (ADR 0018). An ext_proc server cannot set filter state. Its
`ProcessingResponse` carries header and body mutations, an immediate
response, and dynamic metadata. ADR 0018 already rejects dynamic metadata:
Envoy's gRPC access log ships every namespace of it to the bridge, and from
there to Kafka.

Three other points differ from the module and need a decision with it: how
a cache miss pauses, how Envoy is asked for only the phases a route needs,
and how a 502 built after the response headers is sent.

## Decision

- **The credential leaves the service as a request header,
  `x-tpx-credential`, and Envoy moves it into filter state before the
  router.** The listener's filter chain is `ext_proc`, then
  `set_filter_state` (`tpx.credential`, factory `envoy.string`, from
  `%REQ(x-tpx-credential)%`), then `header_mutation` removing
  `x-tpx-credential`, then the router. The turbopuffer clusters are the
  module's, with the same upstream filter reading
  `%FILTER_STATE(tpx.credential:PLAIN)%`. The mirror copies the request at
  the router, after the removal, so it never sees the header; nor does an
  access log, which formats at the end of the stream. The service sets the
  header after every change the brain asks for, so the brain's removal of a
  client's own `x-tpx-*` headers cannot remove it, and a client's forged
  `x-tpx-credential` is overwritten.
- **A miss awaits inside the stream's task.** Envoy waits for the answer to
  each message, so the service simply does not answer the request headers
  until the resolve wakes the stream: the brain's `Resume` is a Tokio
  `Notify` the stream's task selects on beside Envoy's next message. The
  ext_proc filter's `message_timeout` is set above the resolver deadline.
- **Phases are asked for per request.** The configured mode is request
  headers only, so a query costs one round trip (two with the decision
  header on, which asks for the response headers). The headers answer carries
  a `mode_override` for what the route needs (`STREAMED` request body and
  trailers for a scanned route; response headers and a `BUFFERED` response
  body for list and metadata; response headers for the decision header),
  and the filter's `allowed_override_modes` lists exactly those.
- **A 502 built in the response body phase is an immediate response.**
  When the brain replaces an unmappable list or metadata body (ADR 0023)
  the service sends an `ImmediateResponse` with the brain's status, body
  and the response headers the brain set; the upstream's other headers are
  dropped. The ext_proc API documents an immediate response as the way to
  override `:status`, so that is the one used, though Envoy may also accept
  a `:status` mutation.
- **A failed service fails the request.** `failure_mode_allow: false`: a
  request that cannot reach the service is 500, never forwarded unrewritten.

## Consequences

- Between the ext_proc filter and the `header_mutation` filter the key is a
  request header. Only filters in that span can read it, and the bootstrap
  generator puts none there; a filter inserted between them in a hand-edited
  bootstrap would see it. `tpx-testkit`'s generator orders the filters and
  its test pins the order.
- Envoy's `rejected_header_mutations` counter, not the service, shows a
  mutation Envoy refused. The default mutation rules allow every header the
  brain sets (`:path`, `x-tpx-*`), and the service never sets `:authority`,
  `:method` or `host`.
- The key crosses the Unix socket to Envoy in every routed request's answer.
  The socket is shared only with Envoy (and the resolver, which hands the
  key out in the first place).
- envoy-osproxy's ext_proc could not select a cluster per request: it
  re-emitted an unchanged `:path` with the string `value` field, and the
  cleared route cache matched an empty path. Here only changed headers go
  out, as `raw_value` overwrites, and the routes are header-matched with a
  catch-all 502, so a cleared cache lands on a region's cluster or the 502.

## Alternatives rejected

**Dynamic metadata.** Rejected by ADR 0018: the gRPC access log sends it to
the bridge.

**`authorization` set directly by the service.** Simplest, but the mirror
would copy it to the capture leg (ADR 0012), and any access log listing it
would print it.

**A credential injector with one SDS secret.** Works for one key, as ADR
0018 notes, but not per tenant.
