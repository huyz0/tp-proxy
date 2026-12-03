# Cache contention

M7 of the review of 2026-11-26: each cache hit takes a few atomic
read-modify-writes on memory every Envoy worker shares, so one hot tenant
across many workers could cost more per hit than a single worker ever
shows. Measured by `cargo bench -p tpx-bench --bench contention` (P19),
on the shared four-vCPU sandbox on 2026-12-03. Wall clock, so recorded,
not gated.

Each thread runs 2,000,000 hits; the number is the slowest thread's
nanoseconds per hit, the median of five rounds.

## After P19.4

| Threads | One tenant | Each its own tenant | A cache per thread (control) |
|---|---|---|---|
| 1 | 207 | 188 | 184 |
| 2 | 633 | 223 | 204 |
| 4 | 1,557 | 222 | 260 |

Tenants that share nothing now cost what the control costs: a hit on a
warm thread writes no line another thread writes (with up to four caches
per thread and 16 counting threads; past 16, threads share counter
stripes). One hot tenant still
takes turns on its shard, unchanged within the noise.

## Before (P19.3)

| Threads | One tenant | Each its own tenant | A cache per thread (control) |
|---|---|---|---|
| 1 | 173 | 182 | 182 |
| 2 | 667 | 306 | 174 |
| 4 | 1,650 | 540 | 202 |

The control shares nothing and stays flat, so the host is not what
slows the others down: sharing is.

- **Every hit shared two things whatever the tenant.** The read lock on
  the key-header sets, taken on every lookup, wrote the lock's word; the
  hits counter, one atomic for the whole cache, was written too. At four
  threads that roughly tripled a hit (182 to 540 ns). With the lock gone
  the counter alone still cost 414 against 232 ns at four threads, so
  both had to go.
- **A hot tenant adds its own shard.** Every hit for it takes the same
  shard mutex, writes the slot's last-used time and clones the same
  grant's `Arc`, so its threads take turns: about eight times a single
  thread at four threads.

## What P19.4 changed

Huy chose to take the shared writes off a hit and stop there
(2026-12-03).

- The key-header sets change only when a resolver answer adds a new set.
  They are published as an `Arc` with a version; each thread keeps a copy
  for up to four caches (two filter configs on one worker, say) and
  takes the lock only when the version moved
  (`crates/tpx-cache/src/key_view.rs`).
- The four lookup tallies are striped: sixteen cache lines, threads
  taking them in turn, a snapshot summing them
  (`crates/tpx-cache/src/stats.rs`). Past sixteen threads some share a
  stripe, which still divides the traffic on any one line.

Neither changes what a lookup returns.

## What it means for latency

1.56 µs a hit on one hot tenant is about half a percent of the 300 µs
hit budget, and the three-leg record measures the whole hit, contention
included, on Envoy's one worker. A four-vCPU host cannot say how it
grows past four workers; if it kept doubling per doubling of threads,
32 workers on one tenant would spend around 15 µs a hit, still inside
the budget but no longer noise.

## What would remove the rest

For a hot tenant, a small per-worker cache in front of the shared one,
holding its own copy of the grant and checked against the shared cache's
invalidation epoch, would make a repeat hit touch no shared line at all.
It changes how invalidation and the stale window reach a worker, so it
would need its own ADR beside ADR 0006 and 0034. Not taken.

## Instructions

On one thread the change is in the noise: `cache_hit` went from 4,853 to
4,652 instructions and `cache_miss` from 8,625 to 8,746 (a miss now
checks the thread's copy before the lock), in the recorded baseline.
