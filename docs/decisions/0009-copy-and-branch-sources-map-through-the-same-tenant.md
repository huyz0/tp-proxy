# 0009. Copy, branch and async-copy sources map through the same tenant's grant

Status: Accepted
Date: 2026-11-24
Plan decision: D9 in [00-requirements.md](../plan/00-requirements.md)

## Context

Writes can carry `copy_from_namespace` and `branch_from_namespace`, and async copy names a source in its body. These are the only fields in the API that name a second namespace, so they are the only cross-tenant risk beyond the path. `copy_from_namespace` can also carry `source_api_key` and `source_region`.

## Decision

Each source namespace is resolved through the same tenant's grant and rewritten to its physical name. A source outside the tenant is refused with 403 `source_not_permitted`. `source_api_key` is always stripped. Copy and branch require the grant permission `allow_copy_and_branch`.

## Consequences

- A tenant cannot read another tenant's data through a copy.
- Cross-region copies use the proxy's upstream credential, never a client-supplied key.
- Resolving the source may need a second grant lookup, which can miss the cache.

## Alternatives rejected

**Pass sources through unchanged.** No extra lookup. Rejected because it lets any tenant copy from any namespace whose physical name it can guess.

**Forbid copy and branch entirely.** Simplest. Rejected because both are useful within a tenant.
