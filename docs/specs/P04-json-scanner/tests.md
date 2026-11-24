# P04 test plan

Tier 1 and tier 6. Everything in `tpx-json` is driven by byte slices: no
runtime, no clock, no port.

| Criterion | Test |
| --- | --- |
| P04-AC1 | `tests::lexer::p04_ac1_valid_bodies_pass_through_unchanged_at_every_split`, and the `props` round trip |
| P04-AC2 | `tests::insert::p04_ac2_the_insertion_becomes_the_first_key` |
| P04-AC3 | `tests::insert::p04_ac3_an_empty_object_gets_the_insertion_without_a_comma` |
| P04-AC4 | `tests::keys::p04_ac4_a_late_forbidden_key_is_reported_after_earlier_chunks_went_out` |
| P04-AC5 | `tests::rewrite::p04_ac5_copy_source_object_is_mapped_and_its_api_key_dropped` |
| P04-AC6 | `tests::keys::p04_ac6_nothing_nested_or_quoted_looks_like_a_top_level_key` |
| P04-AC7 | `tests::lexer::p04_ac7_non_objects_and_broken_structure_are_invalid_body`, and the `scan_any` fuzz target |

## Every split point

Each corpus body is fed whole, as two chunks split at every index, and one byte
at a time; every chunking must give the same result (`tests::every_split`).
The corpus covers every lexical state: escapes of each kind, surrogate pairs,
non-ASCII keys, each scalar form at the top level, brackets and quotes inside
strings, the `Y`, `_`, `y` and DEL bytes that the fast skip's bit trick also
matches, and nesting to the depth limit.

## Properties (`proptest`)

- Any object `serde_json` serializes, compact or pretty, cut at up to eight
  random points: the output equals the input, and the key events name exactly
  the object's keys.
- The same with an insertion: the output parses and equals the object plus
  the inserted member.
- Any bytes at any cut: no panic.

## Fuzz (`cargo xtask fuzz`)

- `scan_any`: arbitrary bytes, arbitrary chunking, every rule, an insertion
  and a source map: no panic, and errors stick.
- `scan_roundtrip`: inputs `serde_json` accepts as an object, arbitrary
  chunking: with no rules the output equals the input; with an insertion the
  output parses and equals the input plus the insertion; a body with a
  top-level `encryption` is refused; the key events match the parsed keys in
  order, duplicates included; with the write rules every top-level copy and
  branch source in the output is mapped and carries no `source_api_key`, and
  every other member is unchanged.

## Not tested here

- The scanner inside Envoy, with real chunk sizes: P08.
- That turbopuffer refuses what the scanner passes inside nested values:
  tier 2 and 3, P08.
