# 0010. Write bodies are streamed through an incremental scanner; queries are headers-only

Status: Accepted
Date: 2026-11-24
Plan decision: D10 in [00-requirements.md](../plan/00-requirements.md)

## Context

Write payloads go up to 512 MB. Buffering a body to parse it costs memory per stream and adds latency proportional to size. The proxy needs only top-level keys of a write body: where the opening brace is, whether `encryption` is present, and the copy and branch sources.

## Decision

`tpx-json` provides an incremental scanner over top-level keys that passes chunks through as they are scanned and splices in the encryption object after the opening brace. Nothing buffers a whole write. Query routes are handled from headers alone. Responses pass through untouched except list and metadata, which are small, buffered, and have names mapped back.

## Consequences

- Memory per write stream is bounded by the scanner's state, not the body size.
- A violation found mid-stream resets the upstream request and sends a local 400 only if the response has not started.
- Injection changes the body length, so `content-length` is removed and the turbopuffer cluster speaks HTTP/2.
- Compressed write bodies are refused with 415, because scanning them would mean decompressing in the module.

## Alternatives rejected

**Buffer and parse with serde.** Simple and well tested. Rejected because it holds up to 512 MB per stream and delays the first upstream byte until the last client byte.

**Rewrite only queries and pass writes through.** No scanner. Rejected because CMEK injection and copy-source mapping are write-body rewrites.
