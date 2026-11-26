# Requirements and decisions

Recorded 2026-11-24 from the design thread. Each decision says why, so a later
phase can tell whether it still holds.

## Requirements

| ID | Requirement |
| --- | --- |
| R1 | Run as an extension of a **stock Envoy** (no fork, no rebuild). Ship config plus a loadable artifact. |
| R2 | **Performance and latency must be very good.** A cache-hit request must add no measurable latency over Envoy alone. |
| R3 | Redirect each request to another namespace based on a **tenant lookup**. The proxy rewrites the namespace in the path and swaps the client credential for the upstream turbopuffer API key. |
| R4 | The tenant is derived from **request headers**, sometimes by non-trivial parsing. The proxy does not parse it: it passes headers to a pluggable resolver. |
| R5 | **BYOK.** The lookup may return an AWS KMS key ARN or a GCP Cloud KMS key resource id, plus an **encryption context**. The proxy injects both into turbopuffer writes. If the resolver returns no key, the proxy sets neither key nor context. |
| R6 | **Capture mutating traffic to Kafka** so it can be replayed into other namespaces or clusters later. |
| R7 | Test with **minifugu** or our own **mock**. There is no turbopuffer account in the development setup; the production deployment is turbopuffer **BYOC enterprise**. |
| R8 | Apache-2.0 licensed. |

## Facts the design rests on

| Fact | Source |
| --- | --- |
| Every turbopuffer route names exactly one namespace in its path; there is no multi-namespace endpoint. Multi-query (`queries`, up to 16) runs on one namespace. | [OpenAPI spec](https://github.com/turbopuffer/turbopuffer-openapi/blob/main/openapi.yml), [query docs](https://turbopuffer.com/docs/query) |
| Routes: `POST /v2/namespaces/{ns}` (write), `POST /v2/namespaces/{ns}/query`, `POST /v2/namespaces/{ns}/explain_query`, `DELETE /v2/namespaces/{ns}`, `GET /v1/namespaces` (list, `prefix`, `cursor`, `page_size`), `GET`/`POST /v1/namespaces/{ns}/schema`, `GET /v2/namespaces/{ns}/metadata`, `PATCH /v1/namespaces/{ns}/metadata`, `GET /v1/namespaces/{ns}/hint_cache_warm`, `POST /v1/namespaces/{ns}/_debug/recall`, `POST /v2/namespaces/{ns}/async` (async copy), `GET /v1/namespaces/{ns}/operations/{token}`. Export (`GET /v1/namespaces/{ns}`) is omitted from the spec. | OpenAPI spec |
| Namespace names match `[A-Za-z0-9-_.]{1,128}`. Auth is `Authorization: Bearer <key>`. Base URL is `https://{region}.turbopuffer.com`. Errors are `{"status":"error","error":"..."}`. | [write docs](https://turbopuffer.com/docs/write), [API overview](https://turbopuffer.com/docs/api-overview), OpenAPI spec |
| Writes can carry `copy_from_namespace` (with `source_namespace`, `source_api_key`, `source_region`) and `branch_from_namespace`, each naming one source. Write payloads go up to 512 MB. | write docs |
| CMEK is the top-level write field `encryption: {"mode":"customer-managed","key_name":...}`. The key is fixed by the first upsert. Queries need no key. CMEK does not affect performance. | [encryption docs](https://turbopuffer.com/docs-md/encryption.md) |
| turbopuffer is adding an **encryption context** to its mutation API. Its final name and shape are not published. | Huy, 2026-11-24 |
| HTTP compression is supported but turbopuffer's clients disable it by default. | API overview |
| minifugu is a keyless turbopuffer emulator in Rust (MIT, v0.2.2, `cargo install minifugu`, listens on `127.0.0.1:8787`, `MINIFUGU_LISTEN`, `MINIFUGU_DATA_DIR`). It accepts any non-empty bearer token, records a CMEK key in metadata as `{"cmek":{"key_name":...}}`, rejects a changed key with 400, rejects unknown write fields with 400 `unsupported write field` (checked in P02; this row said 422), and does exact rather than approximate vector search. No Docker image. | [minifugu](https://github.com/Symbolic-ai/minifugu), [API coverage](https://github.com/Symbolic-ai/minifugu/blob/main/docs/api-coverage.md) |

## Decisions

| ID | Decision | Why |
| --- | --- | --- |
| D1 | **Rust dynamic module** is the primary backend; **ext_proc** is a second transport over the same brain. | envoy-osproxy measured the module at about 0 ms over Envoy and ext_proc at about +2.3 ms. proxy-wasm copies bodies across a sandbox; Lua and ext_authz cannot rewrite bodies. |
| D2 | The filter **transforms and lets Envoy forward**; it never dispatches the main request itself. | Keeps Envoy's pooling, retries, TLS and load balancing (envoy-osproxy ADR-002). |
| D3 | A cache hit never leaves the Envoy worker; a miss **pauses the stream and resumes asynchronously**. The module never `block_on`s network I/O on a worker. | envoy-osproxy blocks the worker in every phase, which is only safe because its lookups are in memory. Ours are network calls. |
| D4 | Tenant resolution is a **gRPC service over a Unix socket** to a resolver sidecar, behind a Rust trait so an in-process resolver can replace it. The proxy owns the `.proto` and freezes it at v1. | pgprox ADR-0003 and ADR-0017; R4 needs pluggable parsing. |
| D5 | The resolver returns **`key_headers`**, the header names its answer depended on. The proxy caches a **fingerprint** (SHA-256 of those header values, the namespace and the route class) to that answer's **grant**: one per caller, never shared within a tenant (ADR 0034; it was one grant per `(tenant, logical namespace)`). | Without it the proxy cannot cache before calling the resolver (R2, R4). Works like HTTP `Vary`. |
| D6 | Cache: singleflight, stale-while-revalidate, negative cache for refusals only, TTL `min(resolver ttl, credential expiry, cap)`, bounded with eviction, optional push invalidation. | pgprox's grant cache, plus the parts it lacks. |
| D7 | **One tenant per request; each namespace belongs to exactly one tenant.** No splitting of mixed-tenant writes. | Confirmed by Huy. turbopuffer batches are per namespace. |
| D8 | **BYOK is injection only.** The proxy injects `encryption: {mode, key_name, <context field>}` from the grant, refuses a client-supplied `encryption`, and sets nothing when the grant has no key. The context field name is config. No KMS calls and no crypto in the module. | R5; turbopuffer does the KMS work; the context is coming in its API. |
| D9 | Copy, branch and async copy sources are mapped through the **same tenant's grant**; a source outside the tenant is refused; `source_api_key` is always stripped. | They are the only cross-namespace fields. |
| D10 | Write bodies are **streamed** through an incremental top-level JSON scanner; nothing buffers a whole write. Queries are headers-only. Responses pass through except list and metadata, which map names back. | 512 MB writes, R2. |
| D11 | **Capture** (superseded in P13 by [ADR 0031](../decisions/0031-captured-writes-wait-for-the-bridge.md): each captured write streams to the bridge and waits for its record, about 1.4 ms) uses Envoy request mirroring on mutating routes to a **bridge** sidecar, plus Envoy's gRPC access log to the same bridge. The bridge publishes a write only after its outcome is 2xx. Kafka key is the physical namespace. | Zero added write latency; failed writes never replayed. envoy-osproxy ADR-005 plus the outcome join it lacks. |
| D12 | The upstream credential **never reaches the mirror leg or Kafka**. | Mirroring copies headers. |
| D13 | **Replay** sends records back through the proxy with the target's identity. | The replayer then holds no turbopuffer keys and no tenant logic, and each target gets its own namespace mapping and CMEK key. |
| D14 | Test against minifugu and our own mock built from the OpenAPI spec; real turbopuffer only later against the BYOC deployment. | R7. |
| D15 | Coverage, performance and secret-leak thresholds are **constants**; changing one needs an ADR. | pgprox rule; stops gates eroding under an autonomous loop. |

## Out of scope for v1

- Splitting writes that mix tenants (D7).
- Envelope encryption inside the proxy (dropped with D8). Encrypting Kafka records with tenant keys was planned as a bridge-side option in P09, off by default; it waits, per [ADR 0028](../decisions/0028-durability-level-2-and-record-encryption-wait.md), and is not built.
- A shared namespace with a tenant attribute; it rules out per-tenant keys.
- FIPS builds of the module. The module links no crypto; Envoy's own FIPS build covers TLS.
