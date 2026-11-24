# 0014. Test against minifugu and our own mock; real turbopuffer only later

Status: Accepted
Date: 2026-11-24
Plan decision: D14 in [00-requirements.md](../plan/00-requirements.md)

## Context

There is no turbopuffer account in development (R7); production is turbopuffer BYOC enterprise. minifugu is a keyless turbopuffer emulator in Rust that records CMEK keys and rejects unknown fields. It has no Docker image and no encryption context field.

## Decision

Contract tests run against minifugu, built into an image by `xtask images` (P02). Exact-request, fault and latency tests run against `tpx-mock-tpuf`, an axum server built from turbopuffer's OpenAPI spec, which validates every request against the spec and supports the encryption context. A smoke suite against the BYOC deployment comes later and is outside every gate.

## Consequences

- Every gate runs without credentials or network access to turbopuffer.
- minifugu is the strict check (rejects unknown fields) and the mock the lenient one (ignores them, like real turbopuffer), so both behaviours are covered.
- Behaviour of real turbopuffer that neither models is found only by the later smoke suite.

## Alternatives rejected

**A turbopuffer test account.** The real behaviour. Rejected for now because none is available in development, and gates must not depend on credentials or an external service.
