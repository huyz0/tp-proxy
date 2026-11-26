# tp-proxy user guide

tp-proxy sits between your services and turbopuffer. A client sends an
ordinary turbopuffer request with its own credential and a logical
namespace name. The proxy asks your resolver which tenant the request belongs
to, then:

- rewrites the namespace to the tenant's physical one (`orders` becomes
  `t_acme__orders`), and scopes `GET /v1/namespaces` to the tenant's prefix;
- replaces the client's credential with the tenant's turbopuffer key;
- injects the tenant's CMEK key name and encryption context into writes;
- refuses routes the tenant is not permitted (delete, patch metadata, copy,
  recall);
- optionally captures every mutation to Kafka, so it can be replayed into
  another tenant or region later.

The brain runs inside a stock Envoy v1.37.0, either as a dynamic module (the
default, lowest latency) or as an `ext_proc` gRPC service beside Envoy.

## Pages

1. [deploy.md](deploy.md): run it, from one region to several, module or
   ext_proc.
2. [resolver.md](resolver.md): write the resolver your deployment needs.
3. [capture.md](capture.md): capture mutations to Kafka with `tpx-bridge`.
4. [replay.md](replay.md): replay captured mutations with `tpx-replay`.
5. [apply.md](apply.md): apply captured mutations straight to turbopuffer
   with the `tpx-apply` library.
6. [operations.md](operations.md): metrics, failure behaviour, tuning and
   upgrades.
7. [errors.md](errors.md): every error the proxy answers with itself, and
   what a client should do.

Every configuration file these pages link lives under `deploy/` and is
loaded by a test (`cargo xtask e2e docs` for the Envoy configs, each crate's
own unit tests for the rest), so what you copy is what was run.

## What the proxy never does

- It never performs cryptography. The CMEK key is a name passed to
  turbopuffer, which does the encryption.
- It never logs or publishes a credential or a CMEK key name.
- It never sends a request upstream for a tenant it could not resolve: an
  unknown tenant is refused (403) and an unreachable resolver with nothing
  cached is unavailable (503).
