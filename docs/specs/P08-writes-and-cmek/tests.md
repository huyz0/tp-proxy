# P08 test plan

Tier 1 (`cargo xtask ci`): the brain through `FakeActions` (with its body
buffers), `FakeSpawner`, `FakeResolver` and `FakeClock`; every body is also
split at every byte or at random cuts so chunk boundaries cannot matter.
Docker tier (`cargo xtask e2e write`): the module image, the mock resolver,
minifugu (region `local`) and the mock (region `b`).

| Criterion | Test |
| --- | --- |
