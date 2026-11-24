# P04 spec: streaming top-level JSON scanner and splicer

Source: [docs/plan/phases/P04-json-scanner.md](../../plan/phases/P04-json-scanner.md).

## Problem

A turbopuffer write can be hundreds of megabytes, and the proxy must still
insert the tenant's `encryption` object, refuse a client's own `encryption`,
and map copy and branch sources to the tenant's physical namespaces (ADR
0010). Holding the body to parse it would cost memory per stream equal to the
body and add the parse to every write's latency. So the body is scanned as it
streams: the scanner sees only the top level of the object, forwards each
chunk as soon as it is scanned, and changes bytes only at the few places it
must.

## Scope

In:

- `tpx-json`: `Scanner`, fed a chunk at a time, with `Rules` (forbidden and
  rewritten top-level keys), an optional insertion, and a `SourceMap` that
  maps copy and branch sources. `Output` carries the bytes to forward and the
  top-level keys whose values ended in the chunk. `ScanError` maps to the
  error table.
- cargo-fuzz targets in `fuzz/` and `cargo xtask fuzz`.
- Instruction-count benches for pass-through and insertion in `tpx-bench`, and
  the write-scan budget they set.
- The P04 row in the gate table.

Out:

- The shape of the `encryption` object and its serializer (P08.1). The scanner
  inserts whatever bytes it is given.
- Which logical names a tenant may copy from, and the permission checks
  (P08.3). The scanner calls the `SourceMap` and obeys its answer.
- Wiring into the filter and the module, `content-length` and compression
  (P08).
- A `tpx-route` fuzz target. `xtask fuzz` runs every target in `fuzz/`, so
  adding one later is a new file and a line in the target list.

## Acceptance criteria

Each criterion names the test that proves it in [tests.md](tests.md).

- **P04-AC1** Given any valid JSON object split at any byte boundary, when fed chunk by chunk with no policies, then the output equals the input byte for byte.
- **P04-AC2** Given an insertion and a body `{"upsert_rows":[...]}`, when scanned, then the output parses and has `encryption` as its first key with the rest unchanged.
- **P04-AC3** Given `{}` and an insertion, when scanned, then the output is `{<insertion without trailing comma>}`.
- **P04-AC4** Given a body whose last top-level key is `encryption`, when scanned with `forbid_keys`, then the scanner reports the violation when it reaches that key, after earlier chunks were already emitted.
- **P04-AC5** Given `"copy_from_namespace":{"source_namespace":"a","source_api_key":"k"}` and a mapping `a -> t_acme__a`, when scanned, then the output value is `{"source_namespace":"t_acme__a"}`.
- **P04-AC6** Given a string containing `{`, `}`, `"` escapes or a top-level-looking key inside a nested object, when scanned, then no false key event fires.
- **P04-AC7** Given a non-object, or a body whose structure is malformed (a bad top-level key, separator, number or literal, an unterminated string, unbalanced or mismatched brackets, trailing bytes, or an early end), when scanned, then `ScanError::InvalidBody`, never a panic (fuzzed).

## Decisions made while building

- **Strict at the top level, structural inside values (ADR 0021).** The
  plan's AC7 said "malformed JSON". The scanner checks the top level strictly
  (string keys, colons, commas, number and literal grammar, nothing after the
  brace), delimits top-level string values without validating their escapes
  or UTF-8, and, inside a top-level array or object, tracks only strings and
  brackets. A body like `{"a":[1,,2]}` therefore passes the scanner and is
  refused by turbopuffer instead. Full validation of every byte would cost
  several times the instructions on the bytes that dominate a write (vectors
  of numbers), and buys nothing for isolation: on any body a strict parser
  accepts, the scanner finds exactly the same top-level keys. AC7 is worded
  to match.
- **Keys are compared unescaped.** `"encryption"` is `encryption` to
  turbopuffer, so it is to the scanner. A key without a backslash or control
  byte is compared as UTF-8 directly; any other key is decoded by
  `serde_json`, which also refuses lone surrogates and bad escapes.
- **Insertion point.** The member goes in before the first token after the
  opening brace, not immediately after the brace, so whitespace between them
  is never buffered: `{ }` becomes `{ <insertion>}`. The scanner adds the
  comma unless the next token is `}`.
- **What a rewrite keeps.** A string source becomes the mapped name in place.
  An object source is re-serialized with `source_namespace` mapped and first,
  `source_api_key` dropped, and any other member kept as sent (by raw text, so
  numbers are not reformatted), in key order. `null` passes through. Any other
  value is `invalid_body`. Every top-level occurrence is rewritten, so a
  duplicate key cannot slip an unmapped source past.
- **A refused source is `source_not_permitted`.** That covers a name that is
  not a valid namespace and a name the `SourceMap` refuses.
- **Caps.** A top-level key over 1 KiB (raw) is `invalid_body`; a rewritten
  value over 64 KiB is `ValueTooLarge` (`invalid_body`), refused before more
  than the cap is held. Nesting deeper than 512 is `invalid_body`;
  `serde_json` refuses past 128, so no body a strict parser accepts hits it.
- **No copy on pass-through.** `Output::bytes` is the caller's own chunk
  unless the chunk holds the insertion point or part of a rewritten value;
  `Output::is_unchanged` says which, so the module copies only that chunk
  (ADR 0017). The scanner's buffers are reused across chunks, so passing rows
  through allocates nothing after the first chunks; an escaped key and a
  rewritten value allocate.
- **Errors stick.** After an error, every `feed` and `finish` returns it again,
  so a caller that keeps feeding cannot forward bytes past a violation.

## Open questions

- **Exact key matching.** Isolation assumes turbopuffer matches top-level keys
  exactly, as serde's derive does: `Encryption` and `encryption\u0000` are
  other keys and pass. P08's tier 2 and 3 tests should send `Encryption` to
  confirm turbopuffer refuses or ignores it.
- **Where turbopuffer policy lives.** `Rules::turbopuffer_write` and
  `ScanError::code` (which reads every forbidden key as `encryption`) put
  turbopuffer policy in `tpx-json`. P08 may move them to `tpx-filter`.

- **Other members of a copy source object.** turbopuffer documents
  `source_namespace`, `source_api_key` and `source_region`. The scanner keeps
  `source_region` and anything else; P08 decides whether a cross-region copy
  needs its own permission.
