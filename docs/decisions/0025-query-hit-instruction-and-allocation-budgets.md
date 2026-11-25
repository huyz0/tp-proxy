# 0025. The filter's query-hit budgets are set from P07's first measurement

Status: Accepted
Date: 2026-11-24
Plan decision: D15 in [00-requirements.md](../plan/00-requirements.md), under [0015](0015-thresholds-are-constants.md); P07's gate and P07-AC8

## Context

ADR 0015 left `QUERY_HIT_INSTRUCTIONS` and `QUERY_HIT_ALLOCATIONS` as `None`
until P07 measured the hit path. P07 builds that path. It runs on the Envoy
worker for every request whose tenant is cached: copy the request headers,
classify, look up the cache, rewrite the path, set the cluster, tenant and
namespace headers, put the credential in filter state, and record the
metric.

Both measurements drive a real `Filter` through `tpx_filter::null::NullActions`.
`NullActions` hands out the request headers and does nothing else, so the
count covers only the brain's own work. Two things are not part of it:
what Envoy's C++ header map does when the module sets a header, and the
glue's own allocations per stream (the boxed `TpxFilter`, and the vector
of header views the SDK returns).

- **Instructions.** Measured with `cargo xtask bench` (cachegrind,
  rustc 1.97.0, valgrind 3.22) and recorded in
  `crates/tpx-bench/baselines/instructions.json`:

  | Case | Instructions |
  | --- | --- |
  | `filter_query_hit`: six request headers to `Continue` | 10,674 |
  | `filter_fixture`: building the `NullActions` and the `Filter` alone | 2,417 |
  | `cache_hit` (P06), included in the first | 4,855 |

  So the filter's own share is about 8,300 instructions. The cache lookup is
  more than half of that.
- **Allocations.** `crates/tpx-filter/tests/alloc.rs` counts 3 per hit. Two
  are the compact copy of the request headers (one byte buffer and one span
  table). The third is the rewritten `:path`.

## Decision

- `QUERY_HIT_INSTRUCTIONS = Some(11_800)`. This is the gross
  `filter_query_hit` count, fixture included, plus about 10%. It follows
  ADR 0022's reasoning: a toolchain bump alone should not fail the gate.
- `QUERY_HIT_ALLOCATIONS = Some(3)`. This is the measurement exactly,
  because an allocation count does not drift with the toolchain. The
  allocation test cannot import xtask, so it carries its own copy of the
  number, and an xtask test keeps the two copies equal.
- The P07 gate checks that `filter_query_hit` is within its budget, and
  that the three-leg record's added p50 and p99 are within
  `CACHE_HIT_ADDED_P50_US` and `CACHE_HIT_ADDED_P99_US`. `ci` runs the
  allocation test.

As ADR 0015 says, both budgets only go down without a new ADR.

## Consequences

- At around 10,000 instructions, the filter's work on a hit takes a few
  microseconds of worker time. In P07's first three-leg run on the shared
  sandbox, the module added 44 us at p50 over Envoy alone, and no measurable
  amount at p99. That 44 us includes Envoy's own work for the module and the
  route-cache clear.
- Removing the path allocation (writing the rewrite into a reused buffer)
  or merging the header copy into one buffer would each lower the
  allocation budget by one. P12 can do either if the harness shows it
  matters.

## Alternatives rejected

**Count through `FakeActions`.** Rejected because the fake copies every
header it is given into owned strings. That would double the allocation
count and add instructions that the module never runs.

**Budget the net count (hit minus fixture).** Rejected because the gate
compares single recorded cases. The fixture case is recorded next to the
hit so that a reader can subtract it.

## Amendment (P12.11): the hit allocates nothing

`QUERY_HIT_ALLOCATIONS` goes from 3 to 0, the new measurement exactly.

The three allocations were the request header copy (two buffers) and the
rewritten `:path`. Each now comes from a free list that belongs to the
thread (`tpx-filter/src/pool.rs`): a `thread_local` `Vec` behind a
`RefCell`, with no lock and no atomic. In the module, Envoy runs each
filter on one worker for its whole life, so a buffer goes back to the list
it came from. Under ext_proc, a stream's state can be dropped on another
tokio worker, and its buffers then join that thread's lists. That is still
correct and still bounded. A buffer goes back when the request's headers are
dropped. The header bytes are zeroed first, because they hold the client's
credential, and a test sees the wipe run. The wipe is one `memset` kept
by `black_box`. `zeroize`'s byte-at-a-time volatile writes cost about 250
instructions a hit.

Each list keeps at most 64 buffers, and none over 16 KiB. A kept buffer is
not shrunk and lives as long as its thread, so a thread holds at most
3 MiB (three lists of 1 MiB). With real headers of a few KiB it holds
far less. A larger header copy is freed and does not stay on the worker.
`tpx_route::rewrite_path_into` writes a namespace route's rewrite into the
reused buffer. A list route's rewrite (`rewrite_list_path`) still allocates
its own string, which no budgeted hit takes.

The first hit on a worker still allocates, as before. The allocation test
takes the least of five rounds of 1,000 hits, so it counts a warm worker.

Measured on the 2-CPU capacity split, two runs each of main and of this
change, cache-hit queries at saturation:

| Clients | main, requests/s | P12.11, requests/s | main p99 | P12.11 p99 |
|---|---|---|---|---|
| 16 | 19,304 / 17,986 | 18,860 / 17,672 | 1.9 / 2.3 ms | 2.1 / 2.0 ms |
| 64 | 22,461 / 18,603 | 22,672 / 22,590 | 6.1 / 8.0 ms | 5.7 / 6.0 ms |
| 256 | 22,228 / 20,568 | 22,035 / 22,395 | 20.7 / 22.1 ms | 20.4 / 24.6 ms |

Envoy alone varied by up to 15% between the same runs. The differences are
within that noise, and neither throughput nor p99 moved in one direction.
The mixed run (32 query clients and captured bulk writes) also matched
main: query p99 was 53.5 against 51.8 ms with 2 MiB writes, 22.7 against
24.9 ms with 19 MiB writes, and 12.6 against 14.3 ms with 97 MiB writes.
`filter_query_hit` went from 10,740 to 10,698 instructions, including the wipe.

## Amendment (P12.12): a write allocates once

A new budget, `WRITE_HIT_ALLOCATIONS = Some(1)`, covers a write on a
cache hit, from request headers to the body forwarded. It is held by
`tpx-filter/tests/alloc_write.rs`, which counts writes with the tenant's
key inserted and without, both whole and in eight body events. Before this
change, a warm write made 7 allocations, and 14 with the key.

What is now reused, all from the worker's own lists as in P12.11:

- The scanner's buffers. `tpx_json::ScanBuffers` holds them between
  bodies. `Scanner::reusing` takes them, and `Scanner::recycle` gives them
  back with every byte of their capacity zeroed (`tpx_json::wipe`). The
  scanner clears and refills its buffers within one body, so a shorter
  later event leaves the member, which names the tenant's key, or a held
  source past the buffer's length. A test checks that each buffer is zeroed
  over its whole capacity after such a body.
- The rebuilt body event of a write that gets the encryption member. It is
  zeroed when it goes back. An event only grows while it is built, so
  zeroing its length covers every byte it was given (`wipe_grown`). The
  header copy is wiped the same way.
- The source map's copy of the tenant id.

The encryption member is built once per worker for each key, context,
context field and member name:
- The worker keeps up to 64 members, replacing the oldest first. Their
  `Rc` counts are plain integers.
- A request finds its member by a cheap fingerprint (lengths and the
  key's last eight bytes) and then by comparing the `Kms` itself. So a
  rotated key, or a reused grant address, never matches the wrong bytes.
- A member over 4 KiB, from a very large context, is built for each write
  and not kept.
- A member is zeroed when it is dropped.
- The member is copied into the scanner's reused buffer, so the scanner
  owns nothing it would have to free.

A worker that writes for more than 64 CMEK tenants in rotation builds the
member each time, and the memo then costs more than it saves. The
allocation test measures this: 1 allocation per write over 48 tenants, and
8.6 over 100 tenants, against 14 before this change.

What a thread keeps, at most, replacing P12.11's figure:

| Lists | At most |
|---|---|
| Header bytes, header spans and rewritten paths | 1 MiB each |
| Tenant ids, 64 of 256 bytes | 16 KiB |
| Scanner buffer sets and rebuilt events, 16 of 64 KiB each | 1 MiB each |
| Members with their keys | about 512 KiB |

That totals about 5.5 MiB. A larger rebuilt event, from a large body event,
is freed and not kept.

The one allocation left is the scanner's box. Holding the scanner inline in
the filter makes every filter about 550 bytes larger, a query's too. That
cost a query hit about 140 instructions, more than one allocation costs a
write. So the box stays, and the budget is 1.

Instruction counts, against P12.11:

| Bench | P12.11 | P12.12 |
|---|---|---|
| `filter_write_1kib_cmek` | 21,110 | 17,983 |
| `filter_write_1kib` | 16,840 | 16,589 |
| `filter_query_hit` | 10,698 | 10,672 |

The same measurement as P12.11 was run: the 2-CPU capacity split, two runs
each of `main` and of this change, before the review's wipe and memo
changes, which added about 200 instructions to a CMEK write. Bulk writes
at saturation:

| Body | Clients | Envoy CPU per write, main | P12.12 | Writes/s, main | P12.12 | p99, main | P12.12 |
|---|---|---|---|---|---|---|---|
| 2 KiB | 64 | 118 / 88 us | 92 / 91 us | 16,383 / 21,877 | 21,085 / 21,216 | 7.4 / 6.3 ms | 5.8 / 7.2 ms |
| 19 KiB | 64 | 135 / 116 us | 121 / 114 us | 14,445 / 16,742 | 16,215 / 17,172 | 8.9 / 9.0 ms | 7.4 / 7.3 ms |
| 196 KiB | 32 | 360 / 303 us | 315 / 269 us | 4,580 / 5,638 | 5,570 / 3,673 | 14.2 / 11.0 ms | 10.9 / 17.2 ms |
| 2 MiB | 16 | 2.62 / 2.55 ms | 2.39 / 2.32 ms | 444 / 478 | 511 / 417 | 63 / 60 ms | 53 / 64 ms |
| 19 MiB | 4 | 23.8 / 22.6 ms | 21.6 / 21.1 ms | 39 / 44 | 45 / 38 | 153 / 190 ms | 131 / 192 ms |
| 97 MiB | 2 | 114 / 105 ms | 104 / 110 ms | 7 / 9 | 8 / 7 | 473 / 419 ms | 408 / 455 ms |

Throughput and p99 are within the noise of these runs, which moved Envoy
alone by up to 26% between them. Envoy's CPU per write is lower in both
runs for every body of 19 KiB or more. Cache-hit queries at 16, 64 and 256
clients matched `main`, at 20,197, 24,226 and 24,461 requests a second
against 19,906, 24,717 and 24,013. In the mixed run with captured writes,
query p99 was 54.8 against 59.0 ms with 2 MiB writes, 25.1 against
24.8 ms with 19 MiB, and 13.2 against 14.3 ms with 97 MiB. Nothing was
lost from the capture.
