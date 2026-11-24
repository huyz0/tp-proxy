# 0015. Coverage, performance and secret-leak thresholds are constants; changing one needs an ADR

Status: Accepted
Date: 2026-11-24
Plan decision: D15 in [00-requirements.md](../plan/00-requirements.md)

## Context

An autonomous loop under pressure to pass a gate will lower a threshold if it can. pgprox made thresholds constants for this reason and found that it held. A threshold read from an environment variable or config file can be moved by any run.

## Decision

Every threshold lives as a constant in `xtask/src/budgets.rs`: per-crate coverage floors (95% pure, 85% shells), file size, latency, storm and tail budgets, and the instruction and allocation budgets once P07 and P08 measure them. Nothing reads a threshold from the environment. Changing a constant needs an ADR in the same commit. Instruction and allocation budgets, once set, only go down without an ADR.

## Consequences

- No run can loosen a gate, and a loosened gate is visible in review as a diff to one file plus an ADR.
- A threshold that turns out to be wrong costs an ADR to change, which is the point.
- The first measurement in P07 and P08 sets the instruction budgets, so those start as `None`.

## Alternatives rejected

**Configurable thresholds.** Flexible per environment. Rejected because flexibility is exactly what lets a gate erode unnoticed.
