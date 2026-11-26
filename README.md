# tp-proxy

A multi-tenant proxy for [turbopuffer](https://turbopuffer.com), built as an
extension of a stock [Envoy](https://www.envoyproxy.io/).

- **Tenant routing.** A pluggable resolver turns request headers into a tenant
  and maps each logical namespace to a physical one; the proxy rewrites the path,
  swaps the client credential for the upstream API key, and picks the region.
- **BYOK.** When the resolver returns an AWS KMS or GCP Cloud KMS key and an
  encryption context, the proxy injects them into turbopuffer writes as
  customer-managed encryption, and refuses client attempts to choose a key.
- **Capture and replay.** Successful mutations are captured to Kafka (about
  1.4 ms on a captured write, nothing on reads), and can be replayed into
  other namespaces or clusters.
- **Latency first.** A Rust dynamic module; a cache hit never leaves the Envoy worker.

Status: feature complete for 0.1.0 (phases P00 to P18 done; the release
tag is not yet cut). To run it, start with the user
guide in [docs/guide/](docs/guide/README.md). The implementation plan is in
[docs/plan/](docs/plan/README.md), and [AGENTS.md](AGENTS.md) is the entry
point for contributors and agents.

## Development

```bash
scripts/setup-hooks.sh   # once per clone: pre-commit runs cargo xtask ci
cargo xtask ci           # every per-commit check
cargo xtask gate P00     # a phase's completion gate
```

## License

Apache License 2.0. See [LICENSE](LICENSE).
