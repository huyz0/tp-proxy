# Writing a resolver

The resolver is the one piece you write. It decides which tenant a request
belongs to and what that tenant may do. It is a gRPC server for
`tpx.resolver.v1.TenantResolver`, defined in
[proto/tpx/resolver/v1/resolver.proto](../../proto/tpx/resolver/v1/resolver.proto),
listening on a Unix socket the proxy shares (`/run/tpx/resolver.sock` by
default). The proto is frozen: fields are only ever added, and an absent
field always means the safe thing.

## Resolve

The proxy sends every request header (names lowercased), the logical
namespace from the path (empty for `GET /v1/namespaces`), the route, and the
request id for your logs. You answer with:

- `tenant_id`: who this is.
- `key_headers`: **required**. Every header your answer depended on, for
  example `authorization`, or `authorization` and `:authority` if the
  tenant depends on the host. The proxy hashes exactly these headers into a
  fingerprint and reuses your answer for any request with the same values,
  namespace and route class, so leaving one out lets two different callers
  share an answer. Two callers of one tenant may get different grants
  (another key, other permissions): each keeps its own (ADR 0034).
  The route classes are reads (query, explain, schema and metadata reads,
  cache warming, operation polls, list), mutations (writes, copies,
  deletes, schema updates, metadata patches, recall) and pass-through. An
  answer is reused across the routes of its class, so to make a caller
  read-only, refuse its mutations; to allow writes but not deletes, use
  `permissions`. A refusal is remembered for 5 s for that route only.
  The source namespace of a copy or branch is resolved with the write's
  route (`WRITE` or `ASYNC_COPY`), so answer it as a mutation.
- `fingerprint_ttl_seconds`: how long that reuse is allowed. Keep it below
  the credential's expiry.
- `grant`:
  - `physical_namespace`: the real namespace, `[A-Za-z0-9-_.]{1,128}`.
  - `list_prefix`: the tenant's physical prefix for list requests, required
    in any answer with no namespace (list and pass-through). End it with
    a delimiter (`t_acme__`) so that no tenant's prefix is a prefix of
    another's.
  - `region`: which Envoy cluster to send to, such as `aws-us-east-1`.
  - `upstream`: the turbopuffer key, preferably as `secret_ref`, the name of a
    key file the proxy mounts (see `credential_files` in
    [deploy.md](deploy.md)), or as an inline `api_key`.
  - `kms`: provider (`AWS` or `GCP`), key name, and an optional encryption
    context map. Leave it absent and no encryption fields are injected.
    With it, every write gets the `encryption` member, including a write
    that branches (`branch_from_namespace`). turbopuffer documents that a
    branch inherits its source's key and that branching to a different key
    is not supported; since a branch source must belong to the same tenant,
    the injected key is the source's own. Whether turbopuffer accepts the
    member on a branch is not verified (the mock accepts it). Check it on a
    real CMEK account before relying on branches; see
    [operations.md](operations.md).
  - `permissions`: the risky routes, all off by default (delete namespace,
    patch metadata, copy and branch, recall, and `allow_pass_through` for
    the operator's `pass_through` paths, which arrive with route
    `PASS_THROUGH` and no namespace, like list).
  - `ttl_seconds`: how long the grant may be cached, capped by
    `cache_ttl_cap_secs`.

## Client credentials and the turbopuffer key

Clients never hold a turbopuffer key. They authenticate to the proxy however
you choose (a JWT in `authorization`, an mTLS header, a custom header) and
your resolver turns that into a tenant and a grant. The proxy does not parse
or verify the client credential; it only acts on your answer:

- The client's `authorization`, and every header listed in
  `credential_headers`, is removed before the request goes upstream, on
  every route including pass-through. It never reaches turbopuffer, the
  capture stream, a Kafka record or a log.
- The grant's `upstream` key goes upstream as `authorization: Bearer <key>`,
  set by an upstream filter on the turbopuffer clusters from filter state
  (ADR 0018), so it is in no request header the module or a log sees, and
  never in a capture record (ADR 0012). On the ext_proc backend it is handed
  over as a header that Envoy moves into the same filter state and removes
  (ADR 0026).
- **`upstream` is required.** An answer with no credential, an empty
  `api_key` or `secret_ref`, or a `secret_ref` that `credential_files` does
  not hold is an unusable grant: the client gets 502 `invalid_grant`, and
  nothing is forwarded. The proxy never sends a request without the tenant's
  key, and never falls back to the client's own `authorization`. To refuse
  a caller, return a refusal status (below), not a grant without a key.

Name `authorization` in `key_headers` when the tenant depends on the token,
and keep `fingerprint_ttl_seconds` below the token's expiry, so an expired
JWT is sent to you again instead of answered from the cache. (While your
resolver is down, an expired fingerprint is still served stale for a short
window, so revoke a compromised token through `WatchInvalidations`.)

## Saying no

The gRPC status is part of the contract:

| Status | The client sees | Cached |
|---|---|---|
| `UNAUTHENTICATED`, `PERMISSION_DENIED`, `NOT_FOUND`, `INVALID_ARGUMENT` | 403 | Negatively, for a few seconds |
| Anything else, including `DEADLINE_EXCEEDED` | 503, or a stale grant if one is cached | Never |

So refuse with one of the four refusal statuses, and let real failures be
failures: the proxy keeps serving tenants it already knows from stale grants
while you are down.

## Invalidations

`WatchInvalidations` is optional. If you implement it, stream an
`Invalidation` whenever a tenant's grant changes (a key rotated, a
permission revoked), with an empty namespace for the whole tenant. Both
backends open the stream at start and keep it open. On each message they
drop every cached grant for it, for every caller, so the next request asks
you again instead of waiting for the TTL.

- Answer `UNIMPLEMENTED` if you do not offer it; the proxy then stops
  asking, and grants expire by their TTL only.
- A stream that fails or ends is asked for again, after a wait that
  doubles from 100 ms to 10 s. An invalidation sent while no stream is
  open is not seen, so keep TTLs short enough that a revocation missed
  that way and lasting a TTL is acceptable.
- A message with an invalid tenant or namespace is skipped.

## The socket

The proxy connects to your resolver's Unix socket as Envoy's user, uid 101
in the stock image. Connecting needs write permission on the socket, so
create it open to that user: mode 0666 in a directory shared only with
Envoy, or 0660 with a group Envoy is in. A socket only root can write makes
every request fail with `503 resolver_unavailable`.

## Budget

A resolve has `resolver_deadline_ms` (50 ms by default) end to end. Only the
first request for a fingerprint waits on you: concurrent requests for the
same new tenant share one call, and later ones hit the cache. Measured: 1,000
concurrent requests for a new tenant made exactly one resolver call.

## Testing yours

`tpx-mock-resolver` (in the release) is the resolver the proxy's own tests
use. Its tenant naming (`slow-<ms>-`, `region-<r>-`, `refuse-`, `boom-` and
more, documented in `crates/tpx-testkit/src/resolver.rs`) lets you try the
proxy's failure handling before yours exists.
