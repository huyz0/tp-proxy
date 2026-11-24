# Contracts

Three interfaces are owned here and implemented or read by someone else. Each
changes only with an ADR in the same commit.

## The resolver proto

`proto/tpx/resolver/v1/resolver.proto` (P05). Frozen at v1 from the first
commit that depends on it:

- field numbers are never reused, fields are never removed;
- a zero value is always the safe default;
- a breaking change is a new package, `tpx.resolver.v2`, served alongside v1.

The gRPC status mapping (refusal versus unavailability) is part of the
contract. See [architecture.md](../product/architecture.md).

## The capture record

The Kafka record shape (P09): key, headers, value, and the list of what is
never present. `tpx-version` is `1`; any change a v1 consumer cannot ignore
increments it.

## `tpx-core` traits and types

Every other crate depends on `tpx-core`. Changing a trait or a shared type
means, in one commit:

1. the trait or type;
2. every implementation;
3. every fake in `tpx-testkit`;
4. every call site;
5. the ADR.

Additive changes (a new optional method with a default, a new enum variant
behind `#[non_exhaustive]`) still need the fakes updated in the same commit.

## The injected encryption object

The serializer in `tpx-json` (P04, P08) is the only code that knows the shape of
`encryption`. The context field name is filter config, default
`encryption_context`, until turbopuffer publishes its name (ADR 0008).
