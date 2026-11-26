# P15 contracts

Nothing in `tpx-core`, the resolver proto or the capture record changes.
`tpx-apply` is a consumer of all three.

## What the resolver is asked

| Field | Value |
|---|---|
| `headers` | the caller's `Identity` headers for the record, then `:method` and `:path` as a client would send them to the proxy for the target, `x-request-id` (the record's), `x-tpx-apply: 1` |
| `logical_namespace` | the target logical namespace (the record's own unless the caller retargets) |
| `route` | the record's route |
| `request_id` | the record's request id |

`HeaderIdentity` is the provided `Identity`: fixed headers (values held as
secrets, so a service token can be one) and, optionally, the record's
tenant id under a header name the caller picks (`x-tenant` for the mock
resolver). A resolver can tell apply traffic by `x-tpx-apply`.

## What turbopuffer is sent

| | |
|---|---|
| Method and path | the route's, with the grant's physical namespace (`tpx_route::rewrite_path` of the logical path) |
| `authorization` | `Bearer <key>`: the grant's inline `api_key`, or the trimmed contents of the file `credential_files[secret_ref]` names, read on each use so a rotated file takes effect |
| `content-type` | the record's, when it has one |
| Body | the scanned body: sources physical, the grant's member inserted first |

Never a header from the identity, never the client's `authorization`.

## Verdicts

`Verdict::Applied { status, attempts, conditional }`, `Skipped(Skip)`
(`Duplicate`, `DependsOnSource`) or `Failed(Failure)`. Failures, each with
the `as_str` name the report uses:

| Failure | `as_str` |
|---|---|
| `NotAppliable` | `not_appliable` (a dead letter or non-2xx record) |
| `ClaimUnreadable` / `ClaimMismatch` | `claim_check_unreadable` / `claim_check_mismatch` |
| `InvalidBody` | `invalid_body` |
| `UnmappedSource` | `unmapped_source` |
| `Refused(Refusal)` | `resolver_refused` |
| `InvalidGrant(GrantDefect)` | `invalid_grant` |
| `ResolverUnavailable` | `resolver_unavailable`, after the last attempt |
| `NotPermitted` | `not_permitted` |
| `OtherTenant` | `other_tenant` (the grant's or a source's tenant is not the record's or the target's) |
| `NoCredential` | `no_credential` (an empty inline `api_key`, or a `secret_ref` with no readable file of at most 4 KiB) |
| `NoEndpoint` | `no_endpoint` (no endpoint for the grant's region) |
| `Rejected { status, error }` | `rejected` |
| `RetriesExhausted { status }` | `retries_exhausted` |

No verdict carries a key, a key name, a context value or a body.
`Rejected.error` is turbopuffer's message, cut to 256 bytes, with the
grant's key name and every context value replaced by `[redacted]`, since
a CMEK error can echo them.

## Driver checkpoint

`Sink::checkpoint(&BTreeMap<partition, offset>)`: per partition seen, the
offset of the first record not finished, as `tpx-replay` commits it.
