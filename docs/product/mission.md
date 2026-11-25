# Mission

tp-proxy lets many tenants share turbopuffer safely. Each tenant sees its own
logical namespaces; the proxy maps them to physical ones, swaps the tenant's
credential for the upstream key, injects the tenant's own KMS key into every
write, and records every successful mutation so it can be replayed elsewhere.
It runs as a module inside a stock Envoy and adds as close to nothing to
latency as Envoy allows.

## Who it is for

Operators running turbopuffer (BYOC enterprise in production) behind their own
identity system, whose tenants require customer-managed keys.

## What it must never do

- Let one tenant read, write, list, copy from, branch from or delete another
  tenant's namespace.
- Let a client choose its encryption key, or write without the tenant's key
  when the tenant has one.
- Put a credential, a key name or a `key_headers` value in a log, a metric, a
  Kafka record or the capture stream.
- Publish a mutation to Kafka that turbopuffer did not accept.
- Block an Envoy worker on network I/O, or panic inside Envoy.
- Buffer a whole write body in memory.
- Require a forked or rebuilt Envoy.

## What it deliberately does not do

- Split writes that mix tenants.
- Encrypt data itself. turbopuffer does the KMS work; the proxy injects.
- Hold tenant logic. The resolver, supplied by the operator, does.

See [00-requirements.md](../plan/00-requirements.md) for the requirements and
the decisions behind each line.
