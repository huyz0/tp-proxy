# tp-proxy

A multi-tenant proxy for [turbopuffer](https://turbopuffer.com), built as an
extension of a stock [Envoy](https://www.envoyproxy.io/).

- **Tenant routing.** A pluggable resolver turns request headers into a tenant
  and maps each logical namespace to a physical one; the proxy rewrites the path,
  swaps the client credential for the upstream API key, and picks the region.
- **BYOK.** When the resolver returns an AWS KMS or GCP Cloud KMS key and an
  encryption context, the proxy injects them into turbopuffer writes as
  customer-managed encryption, and refuses client attempts to choose a key.
- **Capture and replay.** Successful mutations are captured to Kafka without
  adding latency, and can be replayed into other namespaces or clusters.
- **Latency first.** A Rust dynamic module; a cache hit never leaves the Envoy worker.

Status: planning. The implementation plan is in [docs/plan/](docs/plan/README.md).

## License

Apache License 2.0. See [LICENSE](LICENSE).
