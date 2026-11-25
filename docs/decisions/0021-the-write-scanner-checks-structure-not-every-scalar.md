# 0021. The write scanner checks the top level strictly and only the structure inside values

Status: Accepted
Date: 2026-11-24
Plan decision: refines D10 in [00-requirements.md](../plan/00-requirements.md) and [0010](0010-write-bodies-are-streamed-through-a-scanner.md); P04-AC7

## Context

Every write body streams through `tpx-json`'s scanner (ADR 0010). Most of a
write's bytes are rows inside `upsert_rows` or `patch_columns`, and most of
those are vectors of numbers. The scanner must find every top-level key, so it
must find where each top-level value ends, so it reads every byte. What it does
with each byte inside a value sets the cost of every write.

The plan's P04-AC7 asked for `invalid_body` on any malformed JSON, which means
validating the grammar of every number, literal, comma and colon in the rows.
A validating state machine costs several instructions per byte on those bytes.
Finding the end of a value needs only strings and brackets, which can be
skipped eight bytes at a time.

turbopuffer parses the body strictly and refuses malformed JSON with a 400, so
validation inside values is done upstream in any case.

## Decision

The scanner checks the top level of the object strictly: it must be an object,
keys are strings (compared after unescaping), colons and commas are where the
grammar puts them, each top-level number and literal follows the JSON grammar,
and nothing but whitespace follows the closing brace. Top-level string values,
like strings anywhere inside values, are only delimited: their escapes and
UTF-8 are left to turbopuffer. Inside a top-level array
or object it tracks only strings, escapes and brackets (matched by kind, to a
depth of 512), skipping other bytes with an eight-byte bit test. A value the
scanner rewrites is parsed strictly, with `serde_json`, because it is held
whole anyway.

P04-AC7 is worded accordingly: a non-object or a body whose structure is
malformed is `invalid_body`.

## Consequences

- A body such as `{"a":[1,,2]}` passes the scanner and is refused by
  turbopuffer as a 400, not by the proxy. The client sees a 400 either way; the
  message differs.
- Isolation does not depend on the relaxed part. For any body a strict parser
  accepts, the scanner finds exactly the top-level keys that parser finds, so a
  client cannot hide an `encryption` key or an unmapped copy source in a body
  turbopuffer would accept. The `scan_roundtrip` fuzz target checks this
  against `serde_json`.
- If turbopuffer ever accepted non-JSON extensions (comments, single quotes),
  that argument would need revisiting. Its API documents strict JSON.
- The argument also assumes turbopuffer matches keys exactly, as serde's
  derive does. A parser that matched case-insensitively (Go's
  `encoding/json`) or honoured aliases would read `Encryption` as
  `encryption`. P08's tier 2 and 3 tests check this.
- The cost per KiB of pass-through is what `scan_rows_per_kib` measures
  (P04.6), and P08 builds on it.

## Alternatives rejected

**Validate every byte.** Exactly the plan's first wording. Rejected because it
multiplies the per-byte cost of every write for errors turbopuffer already
reports, and adds nothing to isolation.

**Track only brackets and strings everywhere, top level included.** Cheaper
still, but then a key could be a number or a value could be missing, and the
scanner would have to guess where keys are. Top-level members are few, so
checking them strictly costs nothing measurable.

## Amendment (P12.9)

The skip is now a 32-byte block test past the first 32 bytes after the
last quote or bracket, and still eight bytes at a time before it
(`crates/tpx-json/src/structural.rs`). The decision is unchanged; the
measurements are in `docs/product/perf/capacity.md`.
