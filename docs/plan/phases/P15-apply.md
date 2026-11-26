# P15: Apply captured writes to turbopuffer

**Goal.** A library crate that takes the records capture puts on Kafka and
applies them to a turbopuffer cluster itself, asking the resolver for each
one where it goes, with which API key, and with which KMS key and
encryption context.

**Depends on.** P10, P13. **Unblocks.** nothing.

Asked for by Huy on 2026-11-26 ("a crate to help apply the queue request to
TP, it should also call to a resolver to modify namespace or inject api
key, encryption context and kms key if required"). ADR 0033.

## Scope

- `crates/tpx-apply`, a library. The replayer's pure parts (body reshape,
  claim checks, lanes, checkpoint, backoff) move into it, and `tpx-replay`
  re-exports them.
- Per record: claim check, resolve through `tpx_core::Resolver`, route
  permission and tenant checks, body rebuilt with the proxy's scanner and
  encryption member, copy sources resolved in the same tenant, sent with
  the grant's key to the grant's region.
- A driver over any stream of records: dedupe by request id, one write in
  flight per namespace, a checkpoint per partition.
- An HTTPS transport, and tier 1 tests against the mock turbopuffer and
  the fake resolver.

Out: a binary, a Kafka consumer of its own (callers bring theirs, or the
replayer gains a direct mode later), a grant cache.

## Tasks

| ID | Task |
| --- | --- |
| P15.1 | Spec, ADR 0033, gate row |
| P15.2 | `tpx-apply` crate: the replayer's pure parts moved into it, re-exported by `tpx-replay` |
| P15.3 | The per-record apply: resolve, checks, body, sources, credential, endpoint, send with retry |
| P15.4 | The driver: dedupe, lanes, checkpoint |
| P15.5 | The HTTPS transport, the mock tier, the guide, review fixes |

## Acceptance criteria

See [the spec](../../specs/P15-apply/spec.md).

## Gate

`cargo xtask gate P15`: `ci` passes, `tpx-apply` holds its coverage floor,
criteria traced.
