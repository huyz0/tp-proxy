# Security

## Secrets

Secrets are the upstream turbopuffer API key, client credentials, resolver
`key_headers` values, `source_api_key`, and CMEK key names.

- Held in `tpx_core::SecretString` (P03), which implements neither `Display`
  nor a revealing `Debug`. The only way to the value is `expose()`, which is
  easy to search for.
- No `expose()` result reaches a formatting or logging macro (`xtask secrets`):
  not directly, and not through a variable bound from it in the same file.
- Never derive `Debug` on a type holding a secret.
- The static check reads one file at a time. It does not follow a destructured
  binding, a struct field set from `expose()`, or a getter that returns an
  exposed value and is then formatted. Review covers those, which is why the e2e
  scan with a positive control is the check that actually proves the property.
- The e2e suites search every component's logs and every Kafka record for
  the secrets that phase handles, with a positive control that finds one on
  purpose so a clean result means something: P02 the API key in Envoy's and
  the mock's logs, P07 the client token and CMEK key name, P09 the Kafka
  records.

## Tenant isolation

- One tenant per request; each namespace belongs to one tenant (ADR 0007).
- Copy, branch and async-copy sources map through the same tenant's grant; a
  source outside it is refused; `source_api_key` is always stripped (ADR 0009).
- A client-supplied `encryption` field is refused for every grant case (ADR
  0008). The proxy chooses the key, never the client.
- The upstream credential never reaches the capture stream or Kafka (ADR 0012).
- `List` is scoped by the tenant's `list_prefix`, so no tenant's prefix may be
  a prefix of another's (with `acme` and `acme2`, `acme` would list `acme2`'s
  namespaces). Resolvers end every prefix with a delimiter no tenant id
  contains, such as `__`. A grant whose physical namespace does not start with
  its prefix is refused at decode (`Grant::validate`).

Each property gets an e2e test and a prove-mode run that breaks it on purpose
and must see the test fail.

## Crypto boundary

The crates that run inside Envoy link no TLS stack, crypto provider, AEAD crate
or KMS client (`xtask crypto-free`). For the workspace crates the whole linked
tree is checked. The excluded module crates are checked by their direct
dependencies only until P07 gives them a lockfile to resolve offline. TLS is Envoy's; KMS calls are
turbopuffer's. A plain digest for cache fingerprints (`sha2`, D5) is not wire
crypto and is allowed.

## Supply chain

`cargo deny` runs in CI against `deny.toml`: permissive licences compatible with
Apache-2.0, crates.io only, no wildcards, no yanked crates, and one version of
each runtime-level crate (`tokio`, `hyper`, `http`, `tonic`, `prost`, `serde`,
`serde_json`, `bytes`).

## Untrusted input

Every size a client controls has a bound. Write bodies are streamed, never
buffered whole. The scanner and classifier are fuzzed.
