# Apply captured writes to turbopuffer

`tpx-apply` is a Rust library that takes the records the capture bridge
puts on Kafka and applies them to a turbopuffer cluster itself, without a
proxy in front of it: a replica cluster, a write-behind queue, a rebuild
job. For each record it asks your resolver again where the write goes,
which API key to send it with, and which KMS key and encryption context to
inject. Use [replay.md](replay.md) instead when the target sits behind a
tp-proxy: the replayer holds no turbopuffer key.

## What happens to a record

1. A claim-checked body is read from object storage and checked against
   its SHA-256.
2. The body is turned back into what the client sent: any `encryption` or
   `dest_encryption` member is removed, and copy sources are mapped to
   logical names (only when you enable copies; otherwise a record that
   copies or branches is skipped).
3. Your resolver is called with the target logical namespace, the
   record's route and request id, and headers: the ones your `Identity`
   gives, then `:method`, `:path`, `x-request-id` and `x-tpx-apply: 1`.
   Treat `x-tpx-apply` as a hint for logs only: clients of the proxy can
   send it too. To give apply traffic anything a client must not get,
   authenticate it by a credential in the `Identity`, such as a service
   token only the applier holds.
4. The grant must permit the route (and copies, for a write that names a
   source), and its tenant must be the record's unless you set
   `same_tenant = false` to apply one tenant's records into another's.
5. Each copy source is resolved with the same headers (`:path` still
   names the target, as behind the proxy) and must belong to the same
   tenant.
6. The body is rebuilt with the proxy's own scanner: sources physical, and
   the grant's `encryption` member (`dest_encryption` for an async copy)
   inserted first. No `kms` in the grant, no member; an empty context, no
   context field.
7. It is sent to the endpoint you configure for the grant's region, at the
   grant's physical namespace, with `Authorization: Bearer` the grant's
   inline `api_key` or the file you name for its `secret_ref`.

An unavailable resolver, 429, 502, 503, 504 and connection failures are
retried with doubling backoff, honouring `retry-after` given in
seconds. An unreadable claim-check object is not retried; the record
fails. turbopuffer's error text in a verdict has the key name and
context values replaced by `[redacted]`. A namespace delete
answered 404 counts as applied, since a repeat after a crash finds it gone.

## Ordering, repeats and checkpoints

`drive` takes any stream of entries (record, partition, offset, target)
from your own consumer, one target per record. It skips a request id
seen within the window
(capture is at least once), keeps one write in flight per target
namespace so each namespace's writes land in capture order, and hands your
sink, per partition, the offset of the first record not finished: commit
that, and a restart applies nothing it skipped. Applying is at least once:
plain upserts, patches and deletes by id are idempotent, and a verdict
lists the conditional members a record carried (`upsert_condition`,
`delete_by_filter` and the rest) so you can tell which were not.

## Wiring it

The crate-level example in `crates/tpx-apply/src/lib.rs` is compiled by
`cargo test`: it builds an `Applier` from the gRPC resolver client, the
HTTPS transport, a `HeaderIdentity`, a `CredentialFiles` map and the URL
claim reader, and drives a stream of entries.

Keep in mind:

- The process holds turbopuffer keys. Deploy it like the proxy, with the
  key files mounted read-only, not like the replayer.
- Each record costs one resolve, plus one per copy source. Wrap your
  `Resolver` in a cache if that is too many.
- Applied writes are not captured: they never pass the bridge.
- Set `context_field` to the proxy's `context_field` if you changed it.
