# P17 spec: review fixes, the remaining high findings

## Problem

The review of 2026-11-26 found:

1. **H6.** No code consumed `WatchInvalidations`, though the guide said
   the proxy drops a revoked grant at once. A revocation waited for the
   grant's TTL, and longer while the resolver was down.
2. **H7.** A 202's `Location` left the proxy with the physical
   namespace. A client that followed it polled a double-prefixed name,
   and learnt its tenant's naming scheme.
3. **H8.** The ext_proc backend refused a `capture` block: a deployment
   that chose it for crash isolation could not capture or replay.
4. **H9.** The bridge's `/ready` was a constant 200 even with its
   pipeline dead; ext_proc and Envoy had nothing a load balancer could
   probe.
5. **H10.** CI ran only the `mocks` tier; the tiers that hold tenant
   isolation, credential stripping and capture ran only by hand.
6. **H11.** Stock Envoy runs as uid 101 and could not connect to a
   resolver or ext_proc socket created by root, so the guide's
   `docker run` answered 503 to everything. Every Docker tier hid it by
   running Envoy as root.

## Design

- **Watch.** `GrpcResolver::watch_invalidations` runs on the resolver
  client's runtime and calls back with each tenant and namespace pushed.
  `UNIMPLEMENTED` ends it; a failed or ended stream is asked for again
  after a wait doubling from 100 ms to 10 s, reset once a stream carries a message.
  Both backends feed it to `Cache::invalidate`. Nothing on the request
  path changes: `invalidate` already bumps the epoch the hit path reads.

- **Location.** On a 202, the filter maps a `Location` whose
  `/namespaces/{name}` segment is the request's physical namespace to the
  logical one, on a path or an absolute URL. Other statuses, and a
  `Location` that names another namespace, pass as they are. One header
  read, on a 202 only. On ext_proc, an async copy and a request sent with
  `Prefer: respond-async` ask for their response headers; nothing else
  pays for it.

- **Health.** The bridge's pipeline tasks each hold a guard that marks
  it down when they end; `/live` and `/ready` read it, `/ready` the
  spool's room too, and the binary exits once it is down. ext_proc's side
  port answers `/live`, and `/ready` until SIGTERM. Envoy's `/healthz`
  is a `health_check` filter in front of the brain.

- **ext_proc capture** (ADR 0037). `--bridge HOST:PORT` names the
  bridge; the service keeps one HTTP/2 connection to it and runs each
  capture stream as a task, turning the bridge's answers into the
  brain's `CaptureEvent`s. A captured request streams its body and sends
  its response headers; each message Envoy sends during a hold is answered
  with one `override_message_timeout`, since Envoy restarts its timer per
  message. `Brain::new_shared_budget` keeps one
  budget for the process.

## Acceptance criteria

- **P17-AC1** Given a resolver that pushes an invalidation for a tenant's
  namespace, when the next request for it arrives, then it misses the
  cache and is resolved again, on both backends; a resolver that answers
  `UNIMPLEMENTED` ends the watch, and one that is down does not.
- **P17-AC2** Given a 202 whose `Location` names the operation under the
  request's physical namespace, when the client receives it, then it
  names the logical namespace, and polling it through the proxy reaches
  the operation.
- **P17-AC3** Given a running deployment, when a probe asks each piece
  whether it is healthy, then Envoy answers `/healthz` itself before the
  brain, the ext_proc service's `/ready` fails once it drains, and the
  bridge's `/live` and `/ready` fail once a pipeline task has stopped
  (and the bridge exits), `/ready` also while the spool is full.
- **P17-AC4** Given the stock Envoy running as uid 101, when it connects
  to the resolver and ext_proc sockets, then it is admitted: the ext_proc
  service sets its socket's mode (`--socket-mode`, default `0660`), and
  every Docker tier runs Envoy as uid 101.
- **P17-AC5** Given the ext_proc backend with a `capture` block and
  `--bridge`, when a tenant writes, then the write waits for the bridge
  as on the module (ADR 0031): one record per successful write, none for
  a refused one, no credential in any record, a 2xx held for the ack,
  Envoy told to wait past its message timeout, and the capture budget one
  for the process (ADR 0037).
- **P17-AC6** Given a pull request, when CI runs, then it runs the
  `read`, `write`, `isolation` and `capture` Docker tiers on both
  backends, and their `--prove` controls; the
  `extproc`, `docs` and `replay` tiers run nightly.
