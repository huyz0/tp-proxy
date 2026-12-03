# Cache contention

M7 of the review of 2026-11-26: each cache hit takes a few atomic
read-modify-writes on memory every Envoy worker shares, so one hot tenant
across many workers could cost more per hit than a single worker ever
shows. Measured by `cargo bench -p tpx-bench --bench contention` (P19),
on the shared four-vCPU sandbox on 2026-12-03. Wall clock, so recorded,
not gated.

Each thread runs 2,000,000 hits; the number is the slowest thread's
nanoseconds per hit, the median of five rounds.

| Threads | One tenant | Each its own tenant | A cache per thread (control) |
|---|---|---|---|
| 1 | 173 | 182 | 182 |
| 2 | 667 | 306 | 174 |
| 4 | 1,650 | 540 | 202 |

The control shares nothing and stays flat, so the host is not what
slows the others down: sharing is.

- **Every hit shares two things whatever the tenant.** The read lock on
  the key-header sets, taken on every lookup, writes the lock's word; so
  does the hits counter. At four threads that roughly triples a hit
  (182 to 540 ns). Removing the counter alone changed nothing measurable,
  so the lock is the likely cause (not measured on its own).
- **A hot tenant adds its own shard.** Every hit for it takes the same
  shard mutex, writes the slot's last-used time and clones the same
  grant's `Arc`, so its threads take turns: about nine times a single
  thread at four threads (173 to 1,650 ns).

## What it means for latency

1.65 µs a hit is about half a percent of the 300 µs hit budget, and the
three-leg record measures the whole hit, contention included, on
Envoy's one worker. A four-vCPU host cannot say how it grows past four
workers; if it kept doubling per doubling of threads, 32 workers on one
tenant would spend around 15 µs a hit, still inside the budget but no
longer noise.

## What would remove it

- The key-header sets change only when a resolver answer adds a new set:
  a version number read without writing, and a per-thread copy of the
  sets, would take the shared lock off every hit.
- For a hot tenant, a small per-worker cache in front of the shared one,
  holding its own copy of the grant and checked against the shared
  cache's invalidation epoch, would make a repeat hit touch no shared
  line at all. It changes how invalidation and the stale window reach a
  worker, so it would need its own ADR beside ADR 0006 and 0034.
