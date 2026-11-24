# P04 tasks

One task, one commit, every commit green.

The plan lists the scanner as four tasks (P04.1 lexer, P04.2 key events and
`forbid_keys`, P04.3 `insert_after_open`, P04.4 `rewrite_values`). They are one
state machine whose states and output assembly each later step changes, so
splitting them would mean writing three throwaway intermediate scanners. They
land as one task here, with each plan task's tests in its own module
(`tests::lexer`, `tests::keys`, `tests::insert`, `tests::rewrite`). The plan's
P04.5 and P04.6 follow as P04.2 and P04.3.

| ID | Task | Status |
| --- | --- | --- |
| P04.1 | Scanner: lexer with chunk-boundary carry tested at every split point, top-level key events, `forbid_keys`, insertion after the opening brace (including `{}` and leading whitespace), rewrite of copy and branch sources with `source_api_key` removal (plan P04.1 to P04.4) | done |
| P04.2 | cargo-fuzz targets and `xtask fuzz`: no panic on any input; for valid input, output parses and equals input plus the insertion (plan P04.5) | done |
| P04.3 | Benches: instructions per KiB for pass-through and for insertion, the write-scan budget, the P04 gate row (plan P04.6) | done |
| P04.4 | Review: redacting `Debug` on `Scanner` and `Output`, empty insertion, fuzzing the rewrite rules and duplicate keys in order, bench bodies all validated, doc claims narrowed to what the code checks | done |
| P04.5 | `xtask fuzz` builds for the toolchain's host, since a prebuilt cargo-fuzz defaults to musl, and reports a build failure as one | done |

The spec, contracts and test plan land with P04.1.
