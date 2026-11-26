# 0033. Apply writes captured records straight to turbopuffer, resolving each one again

Status: Accepted
Date: 2026-11-26
Plan task: P15.1 in [P15](../plan/phases/P15-apply.md). Amends [ADR 0013](0013-replay-goes-back-through-the-proxy.md): its rejected alternative is now offered beside it, as a library.

## Context

ADR 0013 sends replayed records back through a tp-proxy listener, so the
replayer needs no turbopuffer key and no tenant logic. That fits a replay
into a tenant behind the same proxy. It does not fit a consumer that has
no proxy in front of the cluster it writes to: a replica cluster, a
write-behind queue, a rebuild job running where no Envoy runs.

Huy asked on 2026-11-26 for a crate that applies the queued records to
turbopuffer itself and calls the resolver to rewrite the namespace and to
supply the API key, the KMS key and the encryption context. Since ADR
0032 a record carries no key name, so the key has to be resolved again
when the record is applied in any case.

## Decision

A library crate, `tpx-apply`, applies a `CaptureRecord` to turbopuffer
directly. For each record it:

- builds a resolve request from the record (route, target logical
  namespace, request id) and headers from an `Identity` the caller
  supplies, and asks the same `tpx_core::Resolver` the proxy uses;
- refuses the record unless the grant permits its route, and, by
  default, unless the grant's tenant is the record's;
- turns the record's body back into the client's body (the injected
  members removed, copy sources mapped to logical names, the replay rules
  of P10), then runs it through the proxy's own scanner and rules, with
  the grant's `encryption` (or `dest_encryption`) member built by
  `tpx_filter::encryption`, so a body applied here has the bytes the
  proxy would have sent. No `kms` in the grant inserts nothing;
- resolves each copy or branch source through the same identity and
  refuses a source of another tenant, as the filter does (ADR 0009);
- sends it to the grant's region's endpoint at the grant's physical
  namespace, with `Authorization: Bearer` the grant's key, inline or read
  from the file its `secret_ref` names.

Ordering, dedupe and checkpointing are the replayer's (P10), moved into
`tpx-apply` so both consumers share one copy: one write in flight per
namespace, a window of recent request ids, and a per-partition commit up
to the first unfinished record.

## Consequences

- A process using `tpx-apply` holds turbopuffer keys (the files its
  grants name, or inline keys over the resolver socket). It must be
  deployed like the proxy, not like the replayer.
- Apply traffic is not captured: it never passes the bridge. A consumer
  that applies into a namespace the proxy also captures does not loop.
- The proxy's mapping, permission and isolation rules run in a second
  place. They are the same code (`tpx-json` rules, `tpx-filter`'s
  encryption member, `Permissions::permits`), so the two cannot drift in
  what they write, only in what they check; the checks are listed in the
  P15 spec and tested there.
- Each record costs one resolve. There is no grant cache in front of it:
  a caller that needs one wraps its `Resolver`.
- Applying is at least once. A record applied and not yet committed is
  applied again after a crash; plain upserts, patches and deletes by id
  are idempotent, and conditional or by-filter writes are reported as
  such so an operator can tell.

## Alternatives rejected

- **Add a direct mode to `tpx-replay` only.** Gives a binary but no
  library, and a caller with its own Kafka consumer would have to run the
  replayer to apply a record. The replayer can gain a direct mode on top
  of this crate later.
- **Copy the replayer's lanes, checkpoint and claim code.** Two copies
  of the at-least-once rules drift. Moving them costs re-exports only.
- **Reuse the proxy's grant cache.** It is keyed by request-header
  fingerprints for client traffic and being reworked (review of
  2026-11-26); an apply job's resolves are few per namespace and can be
  cached by the caller.
