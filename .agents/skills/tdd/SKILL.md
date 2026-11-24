---
name: tdd
description: Write a failing test first, watch it fail, then implement. Use when adding any behaviour to a tp-proxy crate, fixing a bug, or when a task's acceptance criteria describe observable behaviour. The 95% coverage floor for the pure crates depends on it.
---

# Test first

The pure crates hold 95% line coverage from tier 1 tests alone. That is
reachable when tests come first and not when they come last, because tests
written afterwards cover what was easy to test rather than what matters.

## The cycle

1. **Write the failing test.** Name it after the behaviour:
   `refuses_client_encryption_field`, not `test_scan`. If it proves an
   acceptance criterion, put the id in the name (`p08_ac2_refuses_...`) or in a
   doc comment (`/// P08-AC2: ...`). `cargo xtask trace` checks this.
2. **Run it and watch it fail.** Not a formality. A test that passes before the
   code exists tests nothing. Check it fails for the reason you expect.
3. **Implement the smallest thing that passes.** The next test drives the
   general case.
4. **Run it and watch it pass.**
5. **Refactor with the test green.**

## What to test here

The pure crates are state machines and transforms. Drive them with values and
assert on outputs:

```rust
let mut f = Filter::new(config, &cache, &clock);
let actions = f.on_request_headers(&headers);
assert_eq!(actions.path(), Some("/v2/namespaces/t_acme__docs/query"));
assert!(actions.removed("authorization"));
```

- Envoy is `FakeActions` from `tpx-testkit`, never a real Envoy in tier 1.
- Time is `FakeClock`. A test that sleeps is a bug.
- The resolver is `FakeResolver`, which behaves like the mock resolver's
  prefixes (`refuse-*`, `boom-*`, `nokms-*`, `noctx-*`).
- Never bind a port in tier 1. The shells test with `tokio::io::duplex`.

## Property tests

Use `proptest` where the input space is large and the invariant simple:

- the scanner passes any valid JSON object through unchanged when it injects
  nothing, and injects exactly once when it does;
- the route classifier is total: every `(method, path)` gets a route or a 404;
- the cache never holds more than its bound, and never serves past a
  credential's expiry.

## Before committing

```bash
cargo xtask check-crate <crate>
cargo xtask coverage <crate>
```

If coverage is short, write tests. Never lower the floor, never add an
exclusion, never delete a failing test (docs/standards/behavior.md).
