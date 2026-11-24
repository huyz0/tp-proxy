---
name: adr
description: Write an architecture decision record. Use when making a choice that is expensive to reverse, when changing a threshold in xtask/src/budgets.rs, when changing a tpx-core contract, the resolver proto or the capture record, or when a future reader would otherwise ask why it is done this way.
---

# Architecture decision record

An ADR captures why, while the alternatives are still live. Later the code
shows what was chosen and nothing shows what was rejected, which is what the
next person needs.

## When

- A choice that is expensive to reverse.
- Any threshold change in `xtask/src/budgets.rs` (ADR 0015). Same commit.
- Any change to a `tpx-core` trait, the resolver proto or the capture record.
- Rejecting the obvious approach for a non-obvious reason.

Not for choices with a conventional default, or anything a code comment covers.

## Where

`docs/decisions/NNNN-kebab-case-title.md`, the next number, never reused. Add a
row to `docs/decisions/README.md`. A superseded record stays and gets
`Status: Superseded by [NNNN](NNNN-....md)`.

## Shape

`cargo xtask adrs` checks for the status line and the four sections.

```markdown
# NNNN. Title as a statement

Status: Accepted
Date: YYYY-MM-DD

## Context
## Decision
## Consequences
## Alternatives rejected
```

## Each section

**Context.** The forces, with the numbers that mattered: "512 MB writes
buffered per stream" is the argument in one line.

**Decision.** Active voice, present tense. "The module never dispatches the
main request", not "we decided it should probably not".

**Consequences.** Both directions. The costs accepted are the useful part,
because the next person will hit them.

**Alternatives rejected.** Each with its real advantage and why it lost. An
alternative described as having no upside was never considered.

## The test

Someone who disagrees, reading it in a year, understands why a reasonable
person chose otherwise.
