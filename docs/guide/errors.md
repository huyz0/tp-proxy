# Errors clients see

The proxy answers some requests itself. Its bodies have turbopuffer's
shape, `{"status":"error","error":"<code>: <message>"}`, and never name a
tenant, a physical namespace, a key or a region. Anything else a client
gets is turbopuffer's own answer, passed through unchanged.

| Status | Code | When | What the client should do |
|---|---|---|---|
| 400 | `encryption_is_managed` | A write sent its own `encryption` member: the proxy sets it from the tenant's grant | Leave `encryption` out |
| 400 | `invalid_body` | A write's body is not a JSON object | Fix the body |
| 403 | `tenant_refused` | The resolver found no tenant for the request's credential | Check the credential; the refusal is cached for a few seconds |
| 403 | `operation_not_permitted` | The tenant may not use this route (delete, patch metadata, copy, recall) | Ask the operator for the permission |
| 403 | `source_not_permitted` | A copy or branch names a source namespace outside the tenant | Copy within the tenant |
| 404 | `route_not_supported` | The method and path are not in the proxy's route table nor a `pass_through` rule | Use a supported route |
| 415 | `compressed_body_not_supported` | A write was sent with a `content-encoding`: the proxy must read the body to rewrite it | Send writes uncompressed |
| 502 | `invalid_grant` | The resolver's grant names a region the proxy has no cluster for, a key it does not hold, or no namespace for the request | An operator problem ([operations.md](operations.md#when-things-fail)) |
| 502 | `upstream_response_invalid` | A namespace list or metadata answer could not be mapped back to the tenant's names | Retry; report it if it persists |
| 503 | `resolver_unavailable` | The resolver did not answer within its deadline and nothing usable was cached | Retry after `Retry-After` |
| 503 | `capture_unavailable` | Capture is on and the bridge could not take the write (down, or its spool is full, or it stopped answering before the body was all upstream). turbopuffer did not apply the write | Retry after `Retry-After` |
| 503 | (Envoy's or turbopuffer's) | Envoy found no healthy turbopuffer endpoint or its connection reset, or turbopuffer itself was unavailable | Retry only if the operation is idempotent: a write may have been applied |
| 504 | (Envoy's) | turbopuffer did not answer within 120 s | Retry if the operation is idempotent; a write may have been applied |
| 500 | (Envoy's) | ext_proc backend only: the ext_proc service is down | Retry |

The proxy's own 503s, `resolver_unavailable` and `capture_unavailable`,
carry `Retry-After: 1`, and a write that got one of them was not applied,
so it is always safe to retry. Any other 503 comes from Envoy or
turbopuffer and promises neither.

With the `decision_header` filter option on, each response also carries
`x-tpx-decision` naming the route, the cache result and the region, for
debugging ([deploy.md](deploy.md#filter-config-reference)).
