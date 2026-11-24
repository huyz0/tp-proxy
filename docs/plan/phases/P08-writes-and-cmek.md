# P08: Writes, CMEK and context injection, copy and branch authorization

**Goal.** Every mutating route works end to end with streaming bodies, the
tenant's key and context injected, and no way for a client to choose a key or
reach another tenant's namespace.

**Depends on.** P04, P07. **Unblocks.** P09, P11.

## Scope

- Filter body handling for `Write`, `AsyncCopy`, `UpdateSchema`, `PatchMetadata`
  using the `tpx-json` scanner in streaming mode: insertion of the encryption
  object per the table in [../01-architecture.md](../01-architecture.md), refusal
  of client `encryption`, source rewriting for copy, branch and async copy,
  `source_api_key` stripping, `content-length` removal, refusal of compressed
  bodies (415), mid-stream violation handling (reset upstream, local 400 when the
  response has not started; otherwise the upstream error passes through).
- `DeleteNamespace`, `PatchMetadata`, `Recall`, copy and branch gated by grant permissions.
- The encryption serializer: one function, context field name from config,
  deterministic key order so captures are reproducible.
- e2e against minifugu (key without context) and the mock (all three grant cases).

## Tasks

| ID | Task |
| --- | --- |
| P08.1 | Encryption serializer and config |
| P08.2 | Streaming body path in the filter with fakes, including mid-stream violation |
| P08.3 | Copy, branch and async copy source mapping and permission checks |
| P08.4 | Compressed-body refusal and content-length handling |
| P08.5 | Module body callbacks in streaming mode |
| P08.6 | e2e: minifugu metadata shows the key; mock shows key and context; isolation for copy and branch |
| P08.7 | Benches: write scan per KiB, CMEK write latency budget |

## Acceptance criteria

- **P08-AC1** Given a grant with key K and context C, when the client writes rows, then the mock receives a body whose `encryption` is `{"mode":"customer-managed","key_name":K,"<context_field>":C}` and the rows unchanged.
- **P08-AC2** Given a grant with key K and no context, when written, then `encryption` has no context field; minifugu metadata shows `cmek.key_name = K`.
- **P08-AC3** Given a grant with no `kms`, when written, then the upstream body is byte-identical to the client's.
- **P08-AC4** Given a client body containing `encryption`, for every grant case, then 400 `encryption_is_managed` and the namespace is unchanged.
- **P08-AC5** Given `copy_from_namespace: "orders"` from tenant `acme`, then the upstream body names `t_acme__orders`; given a source that resolves to another tenant or an unmapped name, then 403 `source_not_permitted`; `source_api_key` never reaches upstream.
- **P08-AC6** Given a 256 MiB write, when streamed through, then it succeeds and Envoy memory stays under 32 MiB above baseline.
- **P08-AC7** Given `content-encoding: gzip` on a write, then 415.
- **P08-AC8** Given a grant without `allow_delete_namespace`, when the client deletes the namespace, then 403 and nothing reaches upstream.
- **P08-AC9** Given a 1 MiB write, when measured on the three-leg harness, then CMEK injection adds under 0.5 ms p50.

## Gate

`cargo xtask gate P08`: `ci` passes, coverage held, `xtask e2e write` passes, budgets met, prove mode shows the encryption-refusal and isolation checks fail when disabled, criteria traced.
