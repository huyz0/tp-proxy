---
name: next-task
description: Pick the next thing to work on, or decompose a phase into commit-sized tasks. Use at the start of every working session, when asked what is next, or when a phase has no tasks.md yet.
---

# Pick the next task

## Read the state

1. `docs/product/roadmap.md` for which phases are done and which are unblocked.
2. The phase file in `docs/plan/phases/` and its spec in `docs/specs/`.
3. Run the gate: `cargo xtask gate P0x`. What fails is what is actually left,
   which is often not what `tasks.md` says.

## If tasks.md has an unfinished task

Take the top one. Order encodes dependencies that are not always written down,
so do not shop for a more interesting one further down. Check its criteria
still hold given what has been built; if not, fix them in the same commit and
say so.

## If there is no tasks.md

Write the spec first (the `spec` skill), then the tasks. Only decompose the
current phase; tasks written phases ahead are wrong by the time they are
reached.

## Sizing

One task is one commit is one change that leaves `cargo xtask ci` green.

- **Is it green on its own?** A trait without its fake fails the gate, so it is
  half a task.
- **One sentence without "and"?** Two verbs usually means two tasks.
- **Would reverting it undo one coherent thing?** If a revert leaves the tree
  broken, the split is wrong.

Each task gets an id (`P07.4`), a one-line description and its acceptance
criteria as behaviour.

When two tasks cannot be committed separately without a red tree, merge them and
say why in the commit message. Green outranks one-task-one-commit.

## Stop instead

Escalate in the thread rather than improvising when the next task needs a
product decision, a contract change touching another phase's crates, or rests on
a plan assumption that has turned out false (docs/standards/behavior.md).
