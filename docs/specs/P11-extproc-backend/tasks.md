# P11 tasks

One task, one commit, every commit green.

| ID | Task | Status |
| --- | --- | --- |
| P11.1 | Service skeleton and action adapter with unit tests | done |
| P11.2 | Streamed body mode and mode override per route | done |
| P11.3 | Cluster selection with route cache clearing | done |
| P11.4 | Run the P07 and P08 e2e suites against the ext_proc stack (parameterized by backend) | done |
| P11.5 | Three-leg latency for ext_proc, recorded for the backend comparison | done |

P11.1 is the crate: the adapter, the stream driver over every phase
(headers, a held body, trailers, responses, local replies), the gRPC
service, the metrics side port and the binary, all driven in tier 1 with
the fake resolver. P11.2 asks Envoy for the body and response phases per
route. P11.3 is the Envoy side: the bootstrap generator, the credential
filters and `deploy/envoy/extproc.yaml`, with ADR 0026.
