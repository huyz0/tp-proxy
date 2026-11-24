# Replaying captured writes

`tpx-replay` reads the mutations the capture bridge wrote to Kafka and sends
them again, **through the proxy**, under another identity. The proxy maps
each namespace, swaps in the target's credential and injects the target's
CMEK key and context, so a replay never carries the source's key and the
replayer never holds a turbopuffer key at all.

The config, the report format and the exit codes are in
[the P10 contracts](../specs/P10-replay/contracts.md). This page is the
operator's view: what a job does, how to run one, and the backfill recipe.

## Running a job

```bash
docker run --rm \
  -v ./replay.json:/etc/tpx/replay.json:ro \
  -v ./globex-token:/run/secrets/globex-token:ro \
  -v tpx-bridge:/var/lib/tpx-bridge:ro \
  tpx-replay:dev
```

The image's default command is `--config /etc/tpx/replay.json`. Mount the
claim-check location the bridge writes to (a file path, or give the job
`s3://` or `gs://` credentials in its environment) when records larger than
the bridge's inline cap are in range.

A job is a Kafka consumer group, `tpx-replay.<job>`, that holds every
partition of the topic. Its committed offsets are the checkpoint:

- A new job begins at `start`: `"earliest"`, a timestamp, or offsets.
- A job with committed offsets resumes from them and ignores `start`.
- `stop: "now"` ends at the offsets the topic had when the job started;
  `stop: "follow"` runs until SIGTERM or SIGINT.
- A stop reads nothing more, lets what is in flight finish (retries
  included, for at most 20 s after a signal), and commits before exiting. After the end of `stop: "now"`
  or a signal, running the same job again applies nothing twice. After a
  failed record, the restart sends it again together with any later
  record of the same partition that another namespace's lane had already
  applied. After a crash, writes since the last commit (offsets are
  committed every second) are sent again. Upserts, patches and deletes by
  id converge; conditional and by-filter writes may not.
- After a signal, writes still in flight 20 s later are abandoned and left
  uncommitted (the summary counts them as `abandoned`), so the restart
  sends them again: one may have reached turbopuffer, so the restart is
  at-least-once for those. The default 30 s grace of Kubernetes and
  `docker stop -t 30` cover the 20 s plus the final commit. A kill before
  the commit is a crash.

Order is kept per target namespace: one write in flight for each, up to
`max_in_flight` namespaces at once. A 429, 502, 503, 504 or a connection
error is retried with backoff (honouring `retry-after`) before the next
record of that namespace is sent.

Exit status 0 means the job reached its stop position or was signalled; 1
means a record failed and `on_failure` is `stop`, Kafka failed while
running, or the final commit failed; 2 means the config, Kafka or the
proxy address could not be set up. An unreachable proxy shows up as
records failing `retries_exhausted`, and exit 1. A restart after exit 1 begins at the
failed record, so fix the cause or rerun with `"on_failure": "skip"`.

## What is and is not replayed

- Writes, `delete_namespace`, schema updates and metadata patches are
  replayed. Every top-level `encryption` and `dest_encryption` member is
  removed, so the proxy injects the target's; every other member is sent
  exactly as captured.
- `copy_from_namespace`, `branch_from_namespace` and async copies depend on
  the state of their source, so they are skipped unless `copies.enabled`,
  and then their source is renamed through `copies.sources`.
- A conditional write, or a patch or delete by filter, can evaluate
  differently on the target. It is applied and marked `conditional` in the
  report with the target's `rows_*` counts.
- A claim-checked record is read from its object and checked against its
  SHA-256. A mismatch or an unreadable object fails the record.

## Backfill: rebuild a namespace for the same tenant

Use this to rebuild a namespace into a new name, or into another region's
cluster, without needing the topic to hold its whole history.

1. Record the topic's end offsets, before the copy:

   ```bash
   tpx-replay offsets --config job.json > offsets.json
   ```

2. Copy the source into the target through the proxy, as the tenant:

   ```bash
   curl -X POST "$PROXY/v2/namespaces/orders_rebuilt" \
     -H "authorization: Bearer $TOKEN" \
     -d '{"copy_from_namespace": "orders"}'
   ```

3. Replay from the recorded offsets with
   `"start": {"offsets_file": "offsets.json"}` and the source mapped to the
   new namespace.

Writes captured between step 1 and step 2 are in the copy and are replayed
too. Upserts and deletes by id are idempotent, so the overlap is harmless.

**The copy only works within one tenant.** The proxy maps a copy source
through the requesting tenant and refuses a source that belongs to another
tenant. To build a namespace for a different tenant, replay from the start
of the topic instead, which needs the topic's retention to cover the
namespace's whole history.

## Do not replay into your own source

Replayed writes are captured like any other write, so the target can be
replayed in turn. A `follow` job whose selector also matches its target
replays its own output forever. Keep the source selector and the target
apart: a different tenant, or target names outside the selected set.
