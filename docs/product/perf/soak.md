# Soak and resolver outage

P12-AC2 and P12-AC3: 30 minutes of mixed traffic, with the resolver
stopped for two minutes in the middle. Measured by the `scale` tier
(`p12_ac2_ac3_a_soak_with_a_resolver_outage_is_recorded`, which records
`target/perf/soak.json` and `soak-extproc.json`) and judged by
`cargo xtask gate P12` against `SOAK_SECONDS` (1,800) and
`SOAK_MEMORY_GROWTH_PCT` (5). [ADR 0029](../../decisions/0029-the-sweep-is-judged-below-saturation-and-the-soak-by-its-record.md)
says how the record is judged.

The numbers are from the P12 gate run that passed on 2026-11-25, on the
shared 4-vCPU sandbox.

## How it runs

- 200 requests a second for 1,800 s from eight workers over eight cached
  tenants. One request in five is a write with the tenant's CMEK key, and
  the rest are queries. The module run captures every write to Kafka.
- One probe a second for a tenant never seen before, so that the cache
  keeps taking in new entries and sweeping expired ones.
- The resolver is stopped from 600 s to 720 s.
- Memory is the container cgroup's anonymous memory (`memory.stat` `rss`
  on cgroup v1, `anon` on v2), sampled every 10 s. Page cache is left out
  because the kernel reclaims it on demand. Growth is the end value
  against the value after warm-up.

## Results

| | Module | ext_proc |
|---|---|---|
| Requests | 360,008 | 360,008 |
| Errors outside the outage | 0 | 0 |
| Writes accepted | 72,000 | 72,000 |
| Capture: published, dropped, dead letters, gaps | 72,008, 0, 0, 0 | not captured |
| New-tenant probes during the outage answered 503 | 120 of 120 | 120 of 120 |
| New-tenant probes outside the outage, any other answer than routed | 0 | 0 |
| Envoy memory, warm to end | 17.5 to 18.0 MB (+2.9%) | 15.9 to 16.0 MB (+0.1%) |
| ext_proc memory, warm to end | | 13.1 to 13.2 MB (+1.3%) |

Both backends are within the 5% growth budget, and cached tenants saw no
error while the resolver was down.

The module's Envoy still rises slowly, by about 17 KB a minute after
warm-up. The ext_proc run has the same Envoy with no cache inside it and
stays flat, so the rise comes from the module's side of the process: the
tenant cache and the capture producer, which only the module run
carries. At this rate a day adds about 25 MB. That is within budget for a
30-minute soak but worth a longer soak (or a heap profile of the module)
before it is called flat over days.

## What it took to get here

The first soak runs grew past the budget. Three causes were found and
fixed, and ADR 0029's second amendment records them:

- docker stats counts active page cache, which grew on the network
  bridge with traffic but is not held memory. The soak now reads
  anonymous memory from the cgroup.
- A cache shard never removed expired entries, so a stream of new tenants
  grew it to its capacity. A shard now sweeps its dead slots whenever it
  grows past its live entries by an eighth.
- musl's malloc in the ext_proc binary kept about 320 bytes for every new
  tenant. ext_proc now links mimalloc, and stays at about 13 MB.

## With capture on both backends (P19)

P19 re-ran the soak with ext_proc capturing too (it captures since P17),
on 2026-12-03, same host and load.

| | Module | ext_proc |
|---|---|---|
| Errors outside the outage | 0 | 0 |
| Capture: published, dropped, dead letters, gaps | 72,008, 0, 0, 0 | 72,008, 0, 0, 0 |
| New-tenant probes during the outage answered 503 | 120 of 120 | 120 of 120 |
| Envoy memory, warm to end | 17.3 to 18.1 MB (+4.9%) | 16.2 to 16.2 MB (+0.3%) |
| ext_proc memory, warm to end | | 13.7 to 15.6 MB (+14.0%) |
| Bridge memory, warm to end | 1.16 to 1.17 MB (+1.4%) | 1.16 to 1.18 MB (+1.2%) |

**The ext_proc run is over budget, and the cause is not found.** Its
memory steps up once by 2 to 3 MB and then stays flat, within about
0.3 MB, for the rest of the run:

- Three 30-minute runs with capture grew 28.7%, 14.4% and 14.0%; the
  step came during the outage in two of them and at about 410 s in the
  other.
- The same run with capture off grew 1.2%; its spike during the outage
  came back down.
- An eight-minute run passes (-4.3%), and so does one with the bridge
  throttled to 5% of a CPU for 30 s: a slow bridge alone does not cause
  it.

So it is held by ext_proc's capture path after some event a short run
does not reach. It is a one-time step, not growth with time or traffic,
but the soak's purpose is to say memory is flat, and it does not. The
next step is a heap profile of ext_proc across the step.

The module's Envoy is at +4.9%, inside the budget by a small margin. Its
curve rises from 300 s to 660 s and is flat after, so it looks like the
cache reaching its steady size (an entry lives up to 360 s), not a leak.
