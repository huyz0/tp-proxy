# 0036. Capture records are zstd-compressed

Status: Accepted
Date: 2026-11-26
Plan task: P13.12 in [P13](../plan/phases/P13-capture-backpressure.md). Changes the producer settings in the [P09 contracts](../specs/P09-capture-bridge/contracts.md), which sent records uncompressed.

## Context

Huy asked on 2026-11-26 whether Kafka records could be batched or
compressed to cut cost, and left the choice to us. The bridge sent them
uncompressed, and librdkafka was built without zstd. Bodies over the
768 KiB inline cap already go to object storage and are not affected.

A write waits for the bridge's spool (ADR 0031), not for Kafka, so the
codec is not on a write's path while the sender keeps up. If the sender
falls behind, the spool fills and captured writes are slowed, then
refused (P16). The codec's speed is therefore a capacity question.

Measured with [spikes/p13-record-compression/bench.py](../../spikes/p13-record-compression/bench.py):

- **Bodies.** Synthetic write bodies: JSON, with vectors as 7-digit
  decimals plus a few attributes.
- **Batches.** Kafka compresses one batch per partition, so most cases
  join several bodies.
- **Machine.** One CPU of this host, with the C libraries.

| Body | zstd 1 | zstd 3 (its default) | lz4 | gzip 6 |
|---|---|---|---|---|
| one 1,536-d row, alone | 2.6× at 142 MB/s | 2.4× at 110 MB/s | 1.4× at 364 MB/s | 2.4× at 19 MB/s |
| 40 one-row 1,536-d writes | 2.7× at 177 MB/s | 2.6× at 104 MB/s | 1.5× at 312 MB/s | 2.6× at 12 MB/s |
| 500 writes of 1 KiB | 3.7× at 283 MB/s | 3.5× at 190 MB/s | 2.1× at 483 MB/s | 3.6× at 22 MB/s |
| one 1 KiB write, alone | 1.9× | 1.9× | 1.3× | 2.0× |
| 500 rows, attributes only | 7.2× at 523 MB/s | 7.3× at 394 MB/s | 3.7× at 1,018 MB/s | 6.8× at 104 MB/s |

Random-looking floats bound the ratio for vectors. Text and attributes
compress far better. The speeds for a single 1 KiB body measure the
script's per-call overhead, so they are left out.

## Decision

- **The codec.** The producer sets `compression.type=zstd` and
  `compression.level=1` (`COMPRESSION_DEFAULTS`). Level 1 was faster
  than zstd's default level 3 on every body here. It also compressed as
  well or better on all but attributes only, where it trails by 7.2× to
  7.3×.
- **Operators can override it.** Both settings come before the
  operator's `kafka` map, so an operator can choose another codec, or
  `none`. The level stays 1 unless the operator sets it too. The
  idempotence and ack settings still come last.
- **Builds.** librdkafka is built with zstd in the bridge, and in replay,
  which must read what the bridge writes.
- **`linger.ms` stays at 2 ms.** The sender already batches: each round
  queues up to 512 spooled records at once and waits for their acks.
  A longer linger would delay every round without adding records to
  its batches.

## Alternatives rejected

- **lz4.** It is two to three times faster, but saves about half as
  much. It remains the setting for a bridge that is short of CPU.
- **gzip.** About the same ratio as zstd, at a tenth of the speed or
  less.
- **A longer linger for bigger batches.** Ruled out by the round
  structure above.
- **Compressing claim-checked objects as well.** Those are the largest
  bodies, but replay and apply read them by URL and verify their SHA-256.
  Compressing them is a format change with its own migration, left for
  later.

## Consequences

- **Cost.** Kafka storage and network fall by about 2.5 to 2.7× for
  vector writes, and by more for text-heavy ones. These figures hold
  under load, where a round puts many records into each partition's
  batch. A lone record compresses less: about 1.9× for 1 KiB.
- **CPU.** Publishing costs about one core per 150 to 280 MB/s of inline
  records.
  - A proxy can accept more than that: 745 MiB/s of 20 KiB writes at its
    4-CPU ceiling (`docs/product/perf/capacity.md`).
  - So, at full write rate, a bridge needs cores for the codec, or the
    spool backs writes up.
  - A bridge that becomes CPU-bound sets `compression.type` to `lz4` or
    `none`. Its spool level and `tpx_bridge_refused_total{reason=spool_full}`
    show it.
- **Consumers.** Consumers outside this repo must support zstd, which
  means Kafka 2.1 or later. Every maintained client does.
