# 0030. Pass-through paths are operator rules, served under the tenant's grant

Status: Accepted
Date: 2026-11-25
Plan task: P12.13 in [P12](../plan/phases/P12-performance-and-hardening.md). Adds `Route::PassThrough`, `Permissions::allow_pass_through`, the proto's `PASS_THROUGH = 14` and `allow_pass_through = 5`, and the filter config's `pass_through`.

## Context

The route table covers every namespace endpoint in turbopuffer's OpenAPI
spec, and anything else gets a local 404 `route_not_supported`. The need is
for other paths to be forwarded as they are, chosen by configuration:
an endpoint turbopuffer adds before the table learns it, or an account-level
call an operator wants to expose. Forwarding a request means choosing who
it is authenticated as, which credential goes upstream, and which region it
reaches, and none of those can come from the client: the client's
credential is the proxy's, not turbopuffer's, and `x-tpx-*` headers are
always the filter's own.

## Decision

- The filter config gains `pass_through`, a list of `{method, path}` rules.
  A path is exact (`/v1/billing`) or a prefix ending in `/*`
  (`/v1/billing/*`, one or more further segments). The default is empty, so
  nothing changes for an existing deployment. A malformed rule fails the
  config load.
- A pass-through rule can never match a namespace path. A rule whose first
  or second segment is `namespaces`, in any case, is refused at load, and
  such a request never matches, even under `/*`. Segments hold only
  unreserved characters (`A-Za-z0-9._~-`), so nothing an upstream might
  decode or split on gets through.
  Those paths go through the route table or get the 404.
- The resolver does any auth translation: it reads the client's headers
  and returns the grant whose credential goes upstream.
- Rules are checked only after the route table refuses a request. A routed
  request pays nothing for them, and an empty list costs one length check
  on the 404 path.
- A request that matches a rule is classified `Route::PassThrough`, with no
  namespace. It is resolved the way `List` is: the resolver gets the
  request headers, route `PASS_THROUGH` and an empty namespace, and answers
  with the tenant-level grant. The grant must permit it through the new
  `allow_pass_through`, which is false in the zero value, so a resolver
  written before this ADR grants nothing new. A missing permission is 403
  `operation_not_permitted`.
- The request is forwarded with its `:path` unchanged, to the grant's
  region, with the grant's credential in `tpx.credential` (ADR 0018). The
  client's `authorization`, every `credential_headers` entry and every
  `x-tpx-*` header are removed, as on every route. There is no body scan,
  no CMEK injection, no response mapping and no capture: the filter sets
  no `x-tpx-route`, so Envoy never mirrors it.
- The metric label and the decision header name it `pass_through`.

## Consequences

- A tenant reaches a pass-through path with its own turbopuffer key. If
  tenants share a key or an organisation, an account-level call such as an
  API key or billing endpoint is shared across them. The proxy cannot see
  what such a call returns, so whether a rule is safe is the operator's
  judgement, and `allow_pass_through` lets the resolver give it to some
  tenants only. The user guide says this beside the field.
- The query string and body are forwarded unread. A namespace named there
  (a `?namespace=` parameter, a source in a body) is not checked against the
  tenant, so a rule must not allow an endpoint that takes one.
- A mutating pass-through request is not captured, so replay does not see
  it. A new mutating namespace endpoint belongs in the route table.
- The grant cache keys tenant-level grants by headers alone, so `List` and
  `PassThrough` share an entry. The resolver's tenant-level answer must
  carry `list_prefix` either way, as decode requires for any route without
  a namespace.

## Alternatives rejected

**Forward the client's `authorization` untouched.** Literally "as is", but
clients would then need real turbopuffer keys, and the proxy would forward
a credential it does not control and cannot attribute to a tenant.

**One fixed operator key per rule, no resolve.** Simplest, but anyone who
can reach the proxy could call the path with the operator's key, with no
tenant check at all.

**A permission per rule.** Finer, but every rule would need a proto field.
One permission plus the operator's list covers the need; a resolver that
wants finer control can refuse by tenant.
