# Architecture (living)

This is the living copy of [docs/plan/01-architecture.md](../plan/01-architecture.md).
The plan records what was intended; this file records what is true. A pull
request that changes behaviour described here updates this file in the same
pull request, and the quality reviewer checks the two agree with the code.

## Components

```mermaid
flowchart LR
  client([client]) -->|JWT, mTLS or custom headers| envoy
  subgraph pod[proxy pod]
    envoy[stock Envoy v1.37 + tpx module]
    resolver[resolver sidecar]
    bridge[capture bridge]
  end
  envoy -->|cache miss only, gRPC over UDS| resolver
  envoy -->|rewritten request, HTTPS| tpuf[(turbopuffer region)]
  envoy <-->|capture stream per mutation: body, status, spooled ack| bridge
  bridge --> kafka[(Kafka)]
  bridge -.->|bodies over the inline cap| objstore[(object storage)]
  tpuf -->|CMEK calls| kms[(tenant KMS key)]
  replayer[replayer] -->|reads| kafka
  replayer -->|re-sends with target identity| envoy
  applier[tpx-apply caller] -->|reads| kafka
  applier -->|resolves each record| resolver
  applier -->|writes with the grant's key, HTTPS| tpuf
```

| Component | Process | Owns |
| --- | --- | --- |
| `tpx` dynamic module | inside Envoy | route classification, cache lookup, namespace rewrite, credential swap, region selection, CMEK injection, copy/branch authorization, list and metadata name mapping |
| ext_proc service | sidecar (optional) | the same brain over gRPC, for crash isolation |
| resolver sidecar | sidecar, user-provided | headers to tenant, grant and `key_headers`; reference mock in this repo |
| capture bridge | sidecar | receives a capture stream per mutation, spools its record to disk before acknowledging it, produces to Kafka |
| replayer | separate deployment | consumes Kafka, retargets, re-sends through the proxy |
| `tpx-apply` | library, in the caller's process | applies records straight to turbopuffer: resolves each again, injects the grant's key and CMEK member, holds turbopuffer keys (ADR 0033) |

## Request flow in the module

1. **Request headers.** Classify `(method, path)` into a `Route` (see the route
   table below). Unknown route: local reply 404. Compute the fingerprint for each
   known `key_headers` set and look up the cache.
   - Hit with a fresh or stale grant: continue on the worker (step 3). A stale
     grant schedules a background refresh.
   - Miss: return `StopIteration`, send the resolve on the module's runtime,
     and resume through the SDK scheduler when it completes (ADR 0016). While
     paused, the body phase returns `StopIterationAndWatermark`. Singleflight joins concurrent misses for the same key.
2. **Resolve outcome.** Refused: 403 (cached negatively). Unavailable with no
   grant: 503 (not cached).
3. **Rewrite.** Replace the namespace segment of `:path` with the physical
   namespace; for list, force `prefix` to the tenant's physical prefix. Remove
   the client's `authorization` and any configured credential headers. Put the
   upstream credential in filter state, never in a header or dynamic metadata;
   an upstream filter on the turbopuffer clusters turns it into `authorization`
   (ADR 0018). Set
   `x-tpx-cluster: <region>` and clear the route cache so Envoy picks the
   region cluster. Set `x-tpx-tenant`, `x-tpx-logical-ns` and `x-tpx-physical-ns`
   for the access log and the capture stream (never secrets), and on
   captured routes `x-tpx-route`. On a captured route with `capture`
   configured, open a capture stream to the bridge and hold the request
   until the bridge takes it, within the worker's unacknowledged-bytes
   budget; past `admit_timeout_ms`, answer 503 `capture_unavailable`
   (ADR 0031).
4. **Request body** (write routes only). Feed chunks through the incremental
   scanner (P04): inject the encryption object before the first token after the opening brace if
   the grant has a key; refuse a client `encryption` key; rewrite
   `copy_from_namespace` / `branch_from_namespace` sources; strip
   `source_api_key`. Chunks pass through as they are scanned. A violation found
   mid-stream resets the upstream request and sends a local 400 if the response
   has not started. Because injection changes the length, the module removes
   `content-length`; the turbopuffer cluster speaks HTTP/2. On a captured
   route each chunk, as forwarded, also goes on the capture stream, less
   the injected member (ADR 0032), and
   the body is held while more than `stream_window_bytes` of it is unread
   by the bridge.
5. **Response.** On a captured route, send the upstream status as the
   capture stream's trailers and hold a 2xx until the bridge acknowledges
   the record as spooled. Bodies pass through untouched, except list (strip the tenant prefix from
   each `id`, drop ids outside it) and metadata (map the name back), which are
   small and buffered.

## Route table

| Route | Method and path | Body handling | Captured |
| --- | --- | --- | --- |
| `Write` | `POST /v2/namespaces/{ns}` | streamed scan and splice | yes |
| `AsyncCopy` | `POST /v2/namespaces/{ns}/async` | scan for source | yes |
| `Query` | `POST /v2/namespaces/{ns}/query` | none | no |
| `ExplainQuery` | `POST /v2/namespaces/{ns}/explain_query` | none | no |
| `DeleteNamespace` | `DELETE /v2/namespaces/{ns}` | none | yes |
| `GetSchema` / `UpdateSchema` | `GET` / `POST /v1/namespaces/{ns}/schema` | none | update only |
| `GetMetadata` | `GET /v1/namespaces/{ns}/metadata` or `GET /v2/namespaces/{ns}/metadata` (turbopuffer documents v1) | response name mapping | no |
| `PatchMetadata` | `PATCH /v1/namespaces/{ns}/metadata` | none | yes |
| `HintCacheWarm` | `GET /v1/namespaces/{ns}/hint_cache_warm` | none | no |
| `Recall` | `POST /v1/namespaces/{ns}/_debug/recall` | none | no |
| `PollOperation` | `GET /v1/namespaces/{ns}/operations/{token}` | none | no |
| `List` | `GET /v1/namespaces` | prefix forced, response mapped | no |
| `PassThrough` | a `pass_through` rule in the filter config, never a namespace path (ADR 0030) | none, path unchanged | no |
| anything else | | local 404 | no |

`DeleteNamespace`, `PatchMetadata` and `Recall` can be disabled per tenant through
grant permissions, and `PassThrough` needs `allow_pass_through`. `Export` is refused until it is in the spec.

## Resolver contract (`proto/tpx/resolver/v1/resolver.proto`)

Frozen at v1 from the first commit that depends on it: field numbers never
reused, fields never removed, zero values are the safe default, a breaking change
is `v2`.

```proto
syntax = "proto3";
package tpx.resolver.v1;

service TenantResolver {
  rpc Resolve(ResolveRequest) returns (ResolveResponse);
  // Optional. The proxy keeps working if this is unimplemented.
  rpc WatchInvalidations(WatchRequest) returns (stream Invalidation);
}

message Header { string name = 1; bytes value = 2; }

message ResolveRequest {
  repeated Header headers = 1;        // all request headers, lowercased names
  string logical_namespace = 2;       // empty for List and PASS_THROUGH
  Route route = 3;
  string request_id = 4;              // x-request-id, for correlation only
}

message ResolveResponse {
  string tenant_id = 1;
  repeated string key_headers = 2;    // REQUIRED: every header the answer depended on; pseudo-headers
                                      // such as :authority (Envoy's form of Host) are allowed
  uint32 fingerprint_ttl_seconds = 3; // bounded by credential expiry
  Grant grant = 4;
}

message Grant {
  string physical_namespace = 1;      // must match [A-Za-z0-9-_.]{1,128}
  string list_prefix = 2;             // tenant's physical prefix, for List and PASS_THROUGH (required for both); must not be a prefix of
                                      // another tenant's (end it with a delimiter, e.g. t_acme__)
  string region = 3;                  // selects the Envoy cluster
  Credential upstream = 4;
  Kms kms = 5;                        // absent: no encryption fields injected
  Permissions permissions = 6;
  uint32 ttl_seconds = 7;
}

message Credential {
  oneof source {
    string secret_ref = 1;            // name of a secret Envoy mounts (preferred)
    bytes api_key = 2;                // held as a non-printable secret
  }
}

message Kms {
  KmsProvider provider = 1;           // UNSPECIFIED is rejected
  string key_name = 2;                // AWS key ARN or GCP key resource id
  map<string, string> encryption_context = 3; // empty: context field omitted
}

enum KmsProvider { KMS_PROVIDER_UNSPECIFIED = 0; AWS = 1; GCP = 2; }

message Permissions {
  bool allow_delete_namespace = 1;
  bool allow_patch_metadata = 2;
  bool allow_copy_and_branch = 3;
  bool allow_recall = 4;
  bool allow_pass_through = 5;       // ADR 0030
}

enum Route { ROUTE_UNSPECIFIED = 0; WRITE = 1; QUERY = 2; /* ...one per row of the route table */ }

message WatchRequest {}
message Invalidation { string tenant_id = 1; string logical_namespace = 2; } // empty namespace: whole tenant
```

gRPC status mapping: `UNAUTHENTICATED`, `PERMISSION_DENIED`, `NOT_FOUND` and
`INVALID_ARGUMENT` are refusals (403, negatively cached for 5 s). Everything
else, including `DEADLINE_EXCEEDED`, is unavailability (503, never cached). The
resolve deadline is configurable in milliseconds (default 50 ms).

## Injected encryption object

| Grant | Injected after the opening `{` of a write body |
| --- | --- |
| key and context | `"encryption":{"mode":"customer-managed","key_name":"<key>","<context_field>":{<context>}},` |
| key only | `"encryption":{"mode":"customer-managed","key_name":"<key>"},` |
| no `kms` | nothing |

`<context_field>` comes from filter config (default `encryption_context`) until
turbopuffer publishes the real name. The serializer is the only code that knows
the shape (`tpx_filter::encryption`).

An async copy's body is a `CopyFromNamespaceRequest`, not a write: the same
object goes in as `dest_encryption`, a client `dest_encryption` or
`encryption` is 400 `encryption_is_managed`, the top-level `source_namespace`
is mapped like a write's copy source, and a top-level `source_api_key` is 403
`source_not_permitted` (it cannot be removed once its key has been forwarded;
the proxy reads every source with the tenant's own key).

## Capture record

Kafka topic per environment (default `tpx.mutations`), key = physical namespace.

| Part | Content |
| --- | --- |
| key | physical namespace |
| headers | `tpx-version` (`1`), `request-id`, `tenant-id`, `logical-ns`, `physical-ns`, `region`, `route`, `method`, `captured-at` (RFC 3339, from the bridge's injected clock), `status` (upstream HTTP status), `content-type`, optional `claim-check` (object URL), optional `body-sha256`; on the dead-letter topic (default `tpx.mutations.dlq`) also `dead-letter-reason` |
| value | the request body as forwarded upstream (after rewrite), without the injected `encryption` or `dest_encryption` member (ADR 0032), or empty with a `claim-check` header when over the inline cap (default 768 KiB, under a broker's default 1 MiB message limit) |
| never present | `authorization`, any configured credential header, `source_api_key`, the resolver's `key_headers` values |

## Error mapping

All local replies use turbopuffer's error shape `{"status":"error","error":"<code>: <message>"}` with `content-type: application/json`.

| Condition | Status | Code |
| --- | --- | --- |
| unknown route or method | 404 | `route_not_supported` |
| resolver refused | 403 | `tenant_refused` |
| resolver unavailable and no cached grant | 503 | `resolver_unavailable` |
| permission missing for route | 403 | `operation_not_permitted` |
| client sent `encryption` | 400 | `encryption_is_managed` |
| copy or branch source outside the tenant | 403 | `source_not_permitted` |
| compressed body on a write route | 415 | `compressed_body_not_supported` |
| body is not a JSON object | 400 | `invalid_body` |
| physical namespace invalid (resolver bug) | 502 | `invalid_grant` |
| list or metadata response the proxy cannot map back (ADR 0023) | 502 | `upstream_response_invalid` |
| captured write the capture bridge cannot take within `admit_timeout_ms` (ADR 0031) | 503 | `capture_unavailable` |

Upstream errors, including 429, pass through unchanged.

## Repository layout

```text
tp-proxy/
  AGENTS.md  CLAUDE.md  README.md  LICENSE  NOTICE
  Cargo.toml  rust-toolchain.toml  rustfmt.toml  clippy.toml  deny.toml
  .githooks/            pre-commit, commit-msg (call xtask)
  .claude/              settings.json (hooks call xtask), agents/quality-reviewer.md
  .agents/skills/       tdd, spec, adr, next-task, review (Agent Skills format)
  .github/workflows/    ci.yml (xtask ci, and the e2e job for the Docker tiers), release.yml
  docs/
    plan/               this plan
    product/            mission.md, architecture.md (living), roadmap.md (phase status)
    standards/          behavior.md, rust.md, testing.md, security.md, observability.md, contracts.md
    decisions/          ADRs, NNNN-title.md
    specs/              one directory per phase: spec.md, contracts.md, tests.md, tasks.md
    guide/              user docs (P12)
  proto/tpx/resolver/v1/resolver.proto
  crates/
    tpx-core/           pure types, traits, errors, SecretString, Clock; no I/O
    tpx-route/          route classifier, path and list rewrite, response name mapping; pure
    tpx-json/           incremental top-level JSON scanner and splicer; pure, fuzzed
    tpx-cache/          fingerprint and grant cache; pure apart from tokio sync
    tpx-filter/         the brain: per-request state machine over an EnvoyActions trait
    tpx-resolver/       tonic UDS client for the resolver contract (I/O allowed)
    tpx-extproc/        ext_proc backend binary
    tpx-bridge/         capture bridge binary
    tpx-replay/         replayer binary
    tpx-apply/          applies captured records straight to turbopuffer (library)
    tpx-mock-tpuf/      mock turbopuffer server (axum)
    tpx-mock-resolver/  prefix-driven mock resolver (UDS)
    tpx-testkit/        Docker harness helpers, test client, log scan, FakeResolver
    tpx-bench/          latency summaries and judges (dev only)
    tpx-module-sdk/     Envoy dynamic-module glue (workspace-excluded)
    tpx-module/         the cdylib (workspace-excluded, panic = "abort")
  deploy/
    envoy/              bootstrap configs: module, ext_proc, capture, multi-region
    compose/            local stack: envoy, resolver, bridge, redpanda, minifugu, mock
    docker/             module, minifugu and mock-tpuf images
  fuzz/                 cargo-fuzz targets for tpx-json and tpx-route
  xtask/                the single task runner: ci, gate, coverage, bench, e2e, images
```

Dependency rule (checked by `xtask arch`): `tpx-core` depends on nothing internal;
`tpx-route`, `tpx-json`, `tpx-cache` depend only on `tpx-core`; `tpx-filter`
depends on those four; binaries and the module depend downward only; no library
crate names a socket type or reads the real clock.
