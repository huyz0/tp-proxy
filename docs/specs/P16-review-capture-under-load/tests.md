# P16 test plan

| Criterion | Test |
|---|---|

## Latency

- Admission reads one atomic more.
- Writes no longer wait for other writes in their namespace, so their
  latency can only drop.
- The budget does per-chunk integer accounting on the same per-worker
  structure; the ack deadline is one timer per captured write.
