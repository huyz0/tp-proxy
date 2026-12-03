# P19 tasks

One task, one commit, every commit green.

| ID | Task | Status |
|---|---|---|
| P19.1 | Spec, phase file, gate row; the miss leg and its judge; the soak captures on both backends (M10) | done |
| P19.2 | Docker tests through Envoy for a pass-through path and a lost capture, on both backends (M12) | done |
| P19.3 | Cache contention bench and record (M7) | done |
| P19.4 | Take the key-set lock and the shared lookup counters off cache hits (M7) | done |
| P19.5 | Soak records with capture on both backends; the ext_proc memory step left open | done |
| P19.6 | Review fixes: key copies for up to four caches per thread, no panic at thread teardown, a lock-count test, tpx-cache in the gate's coverage, wording | done |
| P19.7 | Find the ext_proc soak memory step with capture on (heap profile across the step) and fix it, so the P19 gate passes | open |
| P19.8 | Move off the yanked pin-project-lite 0.2.18 (cargo deny) | done |
