# P14 spec: review fixes, isolation and durability

## Problem

The review of 2026-11-26 found, with failing tests:

1. **C1.** The cache stored one grant per `(tenant, logical namespace)`
   and pointed every caller's fingerprint at it. A resolver that answers
   two callers of one tenant differently (a read-only key and an admin
   key, per-team turbopuffer keys, per-user permissions) had its last
   answer served to both. The reader went upstream with the admin's key
   and its DELETE was allowed.
2. **H1.** The fingerprint ignored the route, so a grant answered for a
   read served a mutation the resolver would have refused. `Permissions`
   has no read-only switch, so refusing by route is how a resolver makes
   a read-only caller.
3. **M1.** A refusal was remembered for every route of the namespace, so
   a refused DELETE made the caller's reads 403 for five seconds.
4. **M2.** `insert_since` checked the invalidation epoch before storing
   and never after, so an invalidation landing in between was lost.
5. **C2.** A failed spool append left part of a frame on disk with the
   counters not advanced. The sender then failed every read, and a
   restart truncated the segment at the torn frame, deleting records the
   bridge had already acknowledged as spooled.
6. **C3.** The bridge listened on `0.0.0.0:9090` with no authentication,
   and takes tenant and namespaces from request headers, so anyone who
   could reach it could forge records that replay writes into a tenant.

## Design

ADR 0034 records the cache change; the rest are bug fixes within
existing ADRs.

- **One grant per fingerprint.** `FpEntry` holds the `Arc<CachedGrant>`,
  the fingerprint's and the grant's fresh times, and the refresh state.
  The separate grant map goes. A hit now takes one shard lock instead of
  two. Invalidation walks the fingerprint shards and drops every entry
  for the tenant (and namespace), which is O(entries) on a rare call.
- **Route classes.** `RouteClass::{Read, Mutate, PassThrough}` is hashed
  first in the fingerprint (encoding version 2). Within a class the
  grant's permissions decide route by route, as before. A copy or branch
  source is looked up under its write's route, as it is resolved.
- **Refusals per route.** The negative key hashes a tag per route instead
  of the class.
- **Epoch re-check.** After the insert, if the epoch moved, the entry
  just stored is removed (by generation, so a newer one stays).
- **Spool rollback.** `append` remembers the segment's length and frame
  count before the batch. On any write or `sync_data` error it truncates
  the file back, resets the counters and reopens the writer, then
  returns the error. The batch's records are answered `failed`, as
  before. Nothing changes on the success path.
- **Loopback.** `mirror_listen` defaults to `127.0.0.1:9090`, and the
  shipped `deploy/bridge/config.json` says so explicitly. An operator
  who needs another address sets it, and the capture guide says the port
  must only be reachable from Envoy. `admin_listen` stays on every
  interface: it serves only `/metrics` and `/ready`, which the kubelet and
  Prometheus reach by the pod's address. The Docker tiers run the bridge
  in its own container, so the testkit sets `mirror_listen` to
  `0.0.0.0:9090` unless a test names one.

## Latency

- A cache hit takes one shard lock where it took two, and the digest
  hashes one more byte inside the same SHA-256 block: no added latency.
- A caller's first mutation after a read is now one resolve instead of a
  hit, and likewise for each extra caller of a tenant. That is a miss per
  caller, class and namespace per TTL, on the miss path only.
- The spool and bridge changes are off the request path.

## Acceptance criteria

Each criterion is declared, in the bold form `cargo xtask trace` reads,
in the commit that adds its test.

- **P14-AC1** Given a resolver that gives two callers of one tenant
  different grants for one namespace, when they alternate, then each
  request goes upstream with its own caller's key and permissions.
- **P14-AC2** Given a caller whose read was answered and cached, when it
  sends a mutation, then the resolver is asked again and its refusal
  stands; within one route class the cached answer still serves.
- **P14-AC3** Given a refusal of one route, when the same caller sends
  another route of that namespace, then it is not refused from the cache.
- **P14-AC4** Given grants of several callers for one namespace, when it
  is invalidated, then every one is dropped, and an answer asked for
  before the invalidation is not stored.
- **P14-AC5** Given a spool append that fails part way through a batch
  (the disk fills), when the bridge goes on and later restarts, then the
  records spooled before and after it read back in order and none of the
  failed batch does.
- **P14-AC6** Given a bridge config that names no `mirror_listen`, and
  the guide's config, when the bridge starts, then it takes capture
  streams on loopback only.
