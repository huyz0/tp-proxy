---
name: review
description: Review a change against this repository's standards before committing, and before every pull request. Use after implementing a task, before each commit, or when asked to review a diff, a crate or a pull request in tp-proxy.
---

# Review before committing

Before, not after: the same problems cost more once committed.

## Run the checks first

```bash
cargo xtask check-crate <crate>
cargo xtask coverage <crate>
cargo xtask ci
```

Anything red means keep working. The rest is what the checks cannot see.
Before a pull request, also run the read-only `quality-reviewer` agent
(`.claude/agents/quality-reviewer.md`) on the branch's diff and act on its
GATING findings.

## Correctness

- [ ] No panic reachable from client bytes. A malformed body must not take down
      an Envoy worker.
- [ ] Every size a client controls has a bound before anything is allocated.
- [ ] Every client-visible failure maps to a row of the error table in
      `docs/product/architecture.md`, in turbopuffer's error shape.
- [ ] Unknown routes are refused, not passed through.

## Security

- [ ] No secret can reach a log, metric label, error variant, capture record or
      the mirror leg. Check every new `expose()`.
- [ ] Nothing new derives `Debug` on a type holding a secret.
- [ ] Tenant isolation holds on every route touched: path, list prefix, copy and
      branch sources.
- [ ] A client cannot choose or suppress its encryption key.

## Architecture

- [ ] Sans-I/O held: new logic in a pure crate needs no socket and no real clock
      to test.
- [ ] No network I/O blocks an Envoy worker; a miss pauses and resumes.
- [ ] Nothing new in a shipped crate links TLS, crypto or a KMS client.
- [ ] A contract change came with every implementation, every fake and an ADR.

## Tests

- [ ] Tests came first and were seen failing.
- [ ] They assert behaviour, not private fields.
- [ ] Every acceptance criterion touched is traced by id.
- [ ] No wall-clock sleeps, no bound ports in tier 1.
- [ ] Fakes behave like the real thing.

## Docs

- [ ] Every doc claim touched still matches the code, including
      `docs/product/architecture.md`.
- [ ] A metric or log field named in a doc is actually emitted.

## The commit

- [ ] Subject `P0x.N: lowercase summary`, `Co-Authored-By:` trailer.
- [ ] The body says why, not what the diff shows.
- [ ] Scope matches the task, and the task is marked done in `tasks.md`.
- [ ] Anything left undone is stated plainly, in the message and the thread.
