# P08 tasks

One task, one commit, every commit green.

| ID | Task | Status |
| --- | --- | --- |
| P08.1 | Encryption serializer and config | done |
| P08.2 | Streaming body path in the filter with fakes, including mid-stream violation | done |
| P08.3 | Copy, branch and async copy source mapping and permission checks | done |
| P08.4 | Compressed-body refusal and content-length handling | done |
| P08.5 | Module body callbacks in streaming mode | done |
| P08.6 | e2e: minifugu metadata shows the key; mock shows key and context; isolation for copy and branch | done |
| P08.7 | Benches: write scan per KiB, CMEK write latency budget | done |

The spec, contracts and test plan land with P08.1. The `EnvoyActions` body
methods change the module glue's build, so P08.2 updates
`tpx-module-sdk` in the same commit; P08.5 is what proves the glue in
Envoy (the 256 MiB stream and the body during a pause).
