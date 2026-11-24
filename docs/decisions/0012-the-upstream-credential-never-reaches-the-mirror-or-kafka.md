# 0012. The upstream credential never reaches the mirror leg or Kafka

Status: Accepted
Date: 2026-11-24
Plan decision: D12 in [00-requirements.md](../plan/00-requirements.md)

## Context

Envoy's request mirroring copies headers. If the module sets the upstream API key on the request before the router mirrors it, the bridge receives the key, and from there it could reach Kafka and every consumer.

## Decision

The upstream credential is set only on the turbopuffer cluster's leg, using a mechanism P01 fixes (for example a credential injector on the cluster, or a header the mirror policy strips). The mirror carries `x-tpx-*` identity headers and never `authorization`, a configured credential header, or `source_api_key`. The capture record's "never present" list is part of its contract.

## Consequences

- The bridge and replayer hold no turbopuffer keys, which keeps them simple to run and audit.
- The e2e suite consumes every capture record and searches for the test API key, with a positive control.
- The mechanism depends on what P01 finds the SDK and Envoy config can do.

## Alternatives rejected

**Strip the credential in the bridge.** Easy. Rejected because the key would still cross the mirror leg and sit in the bridge's memory and logs.
