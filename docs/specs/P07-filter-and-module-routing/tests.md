# P07 test plan

Tier 1 (`cargo xtask ci`): the brain through `FakeActions`, `FakeSpawner`,
`FakeResolver` (testkit) and `FakeClock`; a resolve finishes when the test
runs the spawner. No socket, no real sleep. Docker tiers (`cargo xtask e2e
read`, `perf`): the module image, minifugu, the mock and the mock resolver.

| Criterion | Test |
| --- | --- |
