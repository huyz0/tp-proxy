---
name: spec
description: Turn a phase file from docs/plan/phases into a spec directory with acceptance criteria, contracts, a test plan and commit-sized tasks. Use at the start of every phase, before any code, and whenever work crosses a crate boundary or another phase will code against it.
---

# Write the spec first

Phases run in parallel threads that share no context. A spec is how two
threads working on different crates avoid disagreeing about an interface.

## Layout

```
docs/specs/P0x-<slug>/
  spec.md        problem, scope, acceptance criteria, open questions
  contracts.md   exact signatures this phase introduces or changes
  tests.md       the test plan, written before the code
  tasks.md       ordered, commit-sized tasks with status
```

Start from the phase file. Its scope, tasks and criteria are the floor, not a
suggestion; if they are wrong, say so in the thread and amend the plan in the
pull request.

## spec.md

**Problem.** What is missing and what goes wrong without it.

**Scope.** What is in, and explicitly what is out. The second list stops the
slow widening that breaks one task, one commit.

**Acceptance criteria.** One list item each, opening with the id in bold, in
given/when/then form:

```markdown
- **P08-AC2** Given a grant with a key, when a client write carries
  `encryption`, then the proxy replies 400 `encryption_is_managed` and nothing
  reaches turbopuffer.
```

`cargo xtask trace` reads exactly this shape: a line starting `- **PNN-ACN**`.
An id mentioned anywhere else is a reference, not a criterion. Criteria phrased
as implementation steps ("add a field") cannot be verified; rewrite them as
behaviour.

**Open questions.** Anything needing a human decision, listed rather than
guessed. If one blocks, stop after writing it and ask in the thread.

## contracts.md

Copy-pasteable Rust for every type, trait and function signature other crates
will use, and any wire shape. This is the file other threads read. If it
changes `tpx-core`, the resolver proto or the capture record, follow
docs/standards/contracts.md: every implementation, every fake and an ADR in the
same commit.

## tests.md

Per criterion, the test that proves it, and per tier what runs there. Name the
properties worth a `proptest` and their invariants. Say what is deliberately not
tested, and why.

## tasks.md

The phase file's tasks, ordered, with a status column. Each task is one green
commit (the `next-task` skill has the sizing rules). Mark a task done in the
same commit that does it.

## The gate

Add the phase's row to `GATES` in `xtask/src/gates.rs` as part of the phase,
matching the phase file's "Gate" section. Until it exists, `cargo xtask gate
P0x` fails.
