# P04: Streaming top-level JSON scanner and splicer

**Goal.** A chunk-fed scanner that sees the top-level keys of a JSON object as
bytes stream past, lets the caller insert bytes after the opening brace, rewrite
small top-level values, and report violations, without ever holding the whole
body. This is what lets 512 MB writes stream through with CMEK injection.

**Depends on.** P03. **Unblocks.** P08.

## Design

- `Scanner::feed(&mut self, chunk: &[u8]) -> Result<Output, ScanError>` where
  `Output` is the bytes to forward now (the chunk, possibly with an insertion or a
  replaced value) plus events (`TopLevelKey { name, value_span }`).
- State machine over JSON lexical states, depth counter, string and escape state,
  carried across chunk boundaries. It validates structure enough to find
  top-level keys and fails on malformed input; it does not build a document.
- Policies supplied by the caller:
  - `insert_after_open: Option<Vec<u8>>` (the encryption object plus a comma, or
    no comma when the object is empty `{}`);
  - `forbid_keys: &[&str]` (`encryption`);
  - `rewrite_values: &[&str]` with a callback, for keys whose values are small
    (`copy_from_namespace`, `branch_from_namespace`); values over a cap (64 KiB)
    are an error; inside `copy_from_namespace` objects, `source_namespace` is
    rewritten and `source_api_key` removed.
- No allocation per chunk on the pass-through path; buffering only for a value
  being rewritten.

## Tasks

| ID | Task |
| --- | --- |
| P04.1 | Lexer state machine with chunk-boundary carry, tested with every split point of a corpus of bodies |
| P04.2 | Top-level key events and `forbid_keys` |
| P04.3 | `insert_after_open`, including `{}` and leading whitespace |
| P04.4 | `rewrite_values` for strings and small objects, `source_api_key` removal |
| P04.5 | cargo-fuzz targets: no panic on any input; for valid input, output parses and equals input plus the insertion |
| P04.6 | Benches: instructions per KiB for pass-through and for insertion |

The spec's [tasks.md](../../specs/P04-json-scanner/tasks.md) lands P04.1 to
P04.4 as one task (spec P04.1), and P04.5 and P04.6 as spec P04.2 and P04.3.

## Acceptance criteria

- **P04-AC1** Given any valid JSON object split at any byte boundary, when fed chunk by chunk with no policies, then the output equals the input byte for byte.
- **P04-AC2** Given an insertion and a body `{"upsert_rows":[...]}`, when scanned, then the output parses and has `encryption` as its first key with the rest unchanged.
- **P04-AC3** Given `{}` and an insertion, when scanned, then the output is `{<insertion without trailing comma>}`.
- **P04-AC4** Given a body whose last top-level key is `encryption`, when scanned with `forbid_keys`, then the scanner reports the violation when it reaches that key, after earlier chunks were already emitted.
- **P04-AC5** Given `"copy_from_namespace":{"source_namespace":"a","source_api_key":"k"}` and a mapping `a -> t_acme__a`, when scanned, then the output value is `{"source_namespace":"t_acme__a"}`.
- **P04-AC6** Given a string containing `{`, `}`, `"` escapes or a top-level-looking key inside a nested object, when scanned, then no false key event fires.
- **P04-AC7** Given a non-object or structurally malformed JSON (ADR 0021: top-level keys, separators, numbers and literals are checked strictly; strings and the inside of values only delimited), when scanned, then `ScanError::InvalidBody`, never a panic (fuzzed).

## Gate

`cargo xtask gate P04`: `ci` passes, 95% coverage for `tpx-json`, a 10-minute fuzz run per target with no findings, bench numbers recorded as budgets.
