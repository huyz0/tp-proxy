# How to work in this repository

Read this before the other standards. It is the working agreement for every
session, including unattended ones.

## One task, one commit

A task is a commit is one coherent change that leaves the tree green: `cargo
xtask ci` passes. If a task cannot be finished in one green commit, split it
before writing code. Each commit being a known-good state is what makes
unattended work safe: a bad turn costs a revert, not a bisect.

The subject is `P07.3: lowercase summary`, naming the task in the phase's
`docs/specs/P07-*/tasks.md`, with a `Co-Authored-By:` trailer. The commit-msg
hook enforces both.

Work happens on a branch per phase and arrives on `main` through one pull
request per phase. Never push to `main`.

## The cycle

1. Read the phase file in `docs/plan/phases/` and its spec in `docs/specs/`. If
   the spec does not exist yet, write it first (the `spec` skill).
2. Take the top unfinished task in `tasks.md`.
3. Test first: write the failing test, run it, watch it fail for the reason you
   expect, implement, watch it pass (the `tdd` skill).
4. Review before committing (the `review` skill). Anything red means keep
   working.
5. Commit. Mark the task done in `tasks.md` in the same commit.
6. When every task is done, run `cargo xtask gate <phase>`, update the phase's
   status in `docs/product/roadmap.md` and `docs/plan/README.md`, run the
   quality reviewer, and open the pull request.

## Never

- Never claim a test or check passed without having run it. If you did not run
  it, say so.
- Never lower a threshold, delete a test, or add an exclusion to make a check
  pass. Thresholds change only with an ADR (ADR 0015).
- Never commit a tree you know is red, including "fixed in the next commit".
- Never change a `tpx-core` trait, the resolver proto or the capture record
  without updating every implementation, every fake and the ADR in the same
  commit ([contracts.md](contracts.md)).
- Never edit generated code. Change the source and regenerate. The agent hook
  blocks it.
- Never widen scope silently. Doing more than the task asked breaks one task,
  one commit as surely as doing less.

## Always

- State plainly what was left undone and why, in the commit message and in the
  thread. A task reported done that is not done is the most expensive failure,
  because everything after it builds on it.
- When the plan turns out to be wrong, stop, say so in the thread, and amend the
  plan in the pull request. Never route around it quietly.
- Prefer the smallest change that meets the acceptance criteria.

## Escalate rather than improvise

Stop and report when:

- The task needs a product decision the plan does not make.
- A contract change would touch another phase's crates.
- The gate stays red after three honest attempts. Rewriting a test to fit
  broken code is the failure this rule exists to prevent.
- An assumption in the plan is false, for example the Envoy SDK cannot do what
  the design needs (P01 exists to find these early).
