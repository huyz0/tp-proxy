# 0008. BYOK is injection only: the proxy injects the key and context and does no crypto

Status: Accepted
Date: 2026-11-24
Plan decision: D8 in [00-requirements.md](../plan/00-requirements.md)

## Context

turbopuffer supports customer-managed keys through the write field `encryption: {"mode":"customer-managed","key_name":...}` and performs the KMS work itself. It is adding an encryption context to its mutation API (Huy, 2026-11-24), name not yet published. Proxy-side envelope encryption was considered and dropped: it adds KMS calls to the write path and crypto inside Envoy.

## Decision

When the grant carries `kms`, the proxy injects `"encryption":{"mode":"customer-managed","key_name":"<key>","<context_field>":{...}}` right after a write body's opening brace, omitting the context field when the context is empty. When the grant has no `kms`, it injects nothing. A client-supplied `encryption` field is refused with 400 `encryption_is_managed`. The context field name is filter config, default `encryption_context`. The module makes no KMS calls and links no crypto (`xtask crypto-free`).

## Consequences

- The proxy's only BYOK code is a serializer, and its tests are byte-exact.
- When turbopuffer publishes the context field's real name, the default changes in config, not code.
- minifugu rejects the unknown context field, so tests of the context run against the mock (P02).
- Payload attributes are not encrypted with the tenant's key beyond what turbopuffer's CMEK provides.

## Alternatives rejected

**Envelope encryption in the proxy.** Encrypts attribute values with tenant keys independently of turbopuffer. Rejected because it puts KMS calls on the write path, crypto inside Envoy, and breaks filtering and search on encrypted attributes.

**Let clients send their own `encryption`.** No body rewrite needed. Rejected because a client could then choose any key, or none.
