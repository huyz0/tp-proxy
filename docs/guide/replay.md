# Replaying mutations

`tpx-replay` reads captured mutations from Kafka and sends them again,
through the proxy, as another tenant. Uses: copy a tenant's writes into a
new tenant or region, rebuild a namespace, or follow a tenant live.

It holds no turbopuffer key. It authenticates to the proxy as the target
tenant, so the proxy's resolver decides the target's namespace, key and CMEK
key exactly as for any client, and the source's encryption fields are
dropped from every record.

## A job

[deploy/replay/job.json](../../deploy/replay/job.json) copies tenant
`acme`'s `orders` namespace into `globex`'s `orders_copy`, from the start
of the topic to the offsets that exist when the job starts, then exits:

```bash
tpx-replay --config /etc/tpx/job.json          # run
tpx-replay offsets --config /etc/tpx/job.json  # print the topic's end offsets
```

- `target.headers` are sent as is; `target.secret_headers` name a file per
  header, for credentials (`authorization` and `cookie` are refused in plain
  `headers`).
- `start` is `"earliest"`, `{"timestamp": "2026-11-24T10:00:00.000Z"}` (UTC, milliseconds required) or
  `{"offsets": {"0": 120}}`, and applies only the first time: afterwards the
  job resumes from its consumer group, `tpx-replay.<job>`.
- `stop` is `"now"` (the end offsets read at start) or `"follow"` (until
  signalled).
- `on_failure` is `stop` or `skip`; `max_in_flight` and `rate_per_second`
  bound the load you put on the target.

Exit status: 0 at the stop point or on SIGTERM, 1 on a failure, 2 on a bad
config. On SIGTERM the job finishes what it started for up to 20 seconds,
then commits what finished and exits; anything abandoned is counted in the
summary and replayed by the next run.

## Limits

- Copy and branch requests replay only within the same tenant: the proxy
  refuses a copy whose source belongs to someone else. To copy a tenant
  that used copies, replay from the topic's start, which needs the topic's
  retention to cover it.
- Replayed writes are captured again. A following job whose source matches
  its own target loops; give them different tenants.
- After a crash or a failure stop, delivery is at least once; the job's
  request-id window drops recent duplicates.

[docs/product/replay.md](../product/replay.md) has the full contract and a
backfill recipe.
