# Deploying tp-proxy

## Pieces

| Piece | Image or artifact | What it does |
|---|---|---|
| Envoy with the module | `tpx-module` image: stock `envoyproxy/envoy:v1.37.0` plus `libtpx_module.so` | Terminates client traffic and runs the brain in process |
| Your resolver | yours | Answers `tpx.resolver.v1.TenantResolver` on a Unix socket ([resolver.md](resolver.md)) |
| `tpx-extproc` (optional) | `tpx-extproc` image or binary | The brain as an ext_proc service, for when a custom Envoy build is not wanted |
| `tpx-bridge` (optional) | `tpx-bridge` image or binary | Captures mutations to Kafka ([capture.md](capture.md)) |

The release publishes the module `.so` for x86_64 and aarch64 against Envoy
v1.37.0, so you can also copy it into your own Envoy image and set
`ENVOY_DYNAMIC_MODULES_SEARCH_PATH` to its directory. A module built for one
Envoy version must not be loaded into another.

Each release pushes its images to `ghcr.io/huyz0/<name>:<version>` (for
example `ghcr.io/huyz0/tpx-module:0.1.0`), for x86_64 and aarch64, with
`<name>` one of `tpx-module`, `tpx-extproc`, `tpx-bridge`, `tpx-replay` and
`tpx-mock-resolver`. Until a release is tagged, build them from a checkout:
`cargo xtask images module` (or `extproc`, `bridge`, `replay`,
`mock-resolver`) builds `<name>:dev`. The examples below use the release
name; put `tpx-module:dev` in its place for a local build.

## One region, no capture

Start from [deploy/envoy/module-one-region.yaml](../../deploy/envoy/module-one-region.yaml).
It listens on port 10000, serves the Envoy admin API on 9901, and sends every
request to `aws-us-east-1.turbopuffer.com` over TLS.

The filter config is the JSON string inside the `filter_config` value:

```json
{"resolver_socket":"/run/tpx/resolver.sock","resolver_deadline_ms":50,
 "credential_files":{"tpuf-prod":"/etc/tpx/keys/tpuf-prod"}}
```

Mount three things into the Envoy container:

1. The config, at `/etc/envoy/envoy.yaml`.
2. A directory shared with the resolver at `/run/tpx`, where the resolver
   listens on `resolver.sock`.
3. Each turbopuffer API key your grants name, one file per key. A grant
   whose `secret_ref` is `tpuf-prod` is sent with the contents of
   `/etc/tpx/keys/tpuf-prod`. Prefer `secret_ref` over returning the key
   inline from the resolver: the key then never crosses the socket.

Every grant must name region `aws-us-east-1`. A grant for any other region
gets a 502 from the catch-all route, which is how a misconfigured resolver
shows up.

```bash
docker run -p 10000:10000 -p 9901:9901 \
  -v $PWD/deploy/envoy/module-one-region.yaml:/etc/envoy/envoy.yaml:ro \
  -v /run/tpx:/run/tpx \
  -v /srv/keys:/etc/tpx/keys:ro \
  ghcr.io/huyz0/tpx-module:0.1.0
```

The stock Envoy image runs Envoy as uid 101 (`envoy`), not root, so it
must be able to connect to the resolver's socket: connecting to a Unix
socket needs write permission on it. Have the resolver create the socket
open to uid 101 (mode 0666 in a directory only the two containers share,
or 0660 with a group Envoy has, via `ENVOY_GID`), or run Envoy as the
resolver's user with `-e ENVOY_UID=<uid>`. Envoy also reads the key files
in `/etc/tpx/keys`, so make them readable by uid 101. If it cannot connect,
every request gets `503 resolver_unavailable`.

## Several regions and capture

[deploy/envoy/module.yaml](../../deploy/envoy/module.yaml) adds a second
region (`gcp-us-central1`) and captures mutations to a `tpx-bridge` sidecar
on `127.0.0.1:9090`: the filter's `capture` block names the `tpx_bridge`
cluster, and the filter streams each mutation there itself (ADR 0031;
[capture.md](capture.md)). The listener also drops any client
`x-request-id` before Envoy assigns one, so the id in the access log and on
the record is Envoy's. To add a region, add a cluster named `tpuf_<region>` and a route
matching `x-tpx-cluster: <region>` before the catch-all. The file is
generated from `DEPLOY_REGIONS` in `crates/tpx-testkit/src/module_yaml.rs`;
adding a region there and regenerating keeps the routes in step.

If you do not run the bridge, remove the `capture` block from the filter
config, or use the one-region file as your base. With the block and no
bridge, every mutation fails with `503 capture_unavailable` after
`admit_timeout_ms`.

## The ext_proc backend

[deploy/envoy/extproc.yaml](../../deploy/envoy/extproc.yaml) is the same
two regions with the brain out of process. Run `tpx-extproc` beside Envoy,
sharing `/run/tpx`:

```bash
tpx-extproc --config /etc/tpx/config.json --socket /run/tpx/extproc.sock \
  --socket-mode 0666 --metrics-addr 0.0.0.0:9902
```

with [deploy/extproc/config.json](../../deploy/extproc/config.json) as its
config. The service reads the key files itself, so mount `/etc/tpx/keys`
into it rather than into Envoy. If the service is down, Envoy answers 500.

`--socket-mode` (octal, default `0660`) sets the socket's permissions
after it is bound. Envoy runs as uid 101 and needs write permission to
connect: use `0666` when `/run/tpx` is shared only by Envoy, the service
and the resolver, or keep `0660` and give Envoy the service's group.

To capture, add the `capture` block to the service's config and pass
`--bridge HOST:PORT`, the bridge's capture stream port (9090 by default):
the service streams each captured write to the bridge on its own HTTP/2
connection (ADR 0037), and Envoy needs no bridge cluster. The service then
holds a captured request past Envoy's `message_timeout` by asking Envoy to
wait, which `max_message_timeout: 60s` in the config allows. Its
`max_unacked_bytes` bounds the whole service, not one Envoy worker.

The ext_proc backend adds a gRPC round trip per request phase, so it costs
more latency than the module; [docs/product/perf](../product/perf/README.md)
has the measured difference. An async copy, or a request sent with
`Prefer: respond-async`, adds one more, for the response headers whose
`Location` the brain maps. Choose it when you cannot run a custom Envoy
image, or want to restart the brain without restarting Envoy.

## Filter config reference

The module's `filter_config` and the ext_proc `--config` file take the same
JSON. Every field has a default.

| Field | Default | Meaning |
|---|---|---|
| `resolver_socket` | `/run/tpx/resolver.sock` | Where the resolver listens |
| `resolver_deadline_ms` | 50 | How long one resolve may take before it counts as unavailable |
| `cache_capacity` | 100000 | Entries per cache map (grants, fingerprints, refusals) |
| `cache_ttl_cap_secs` | 300 | Upper bound on any TTL the resolver returns; also how long past that an entry may be served stale while the resolver is down ([operations.md](operations.md#when-things-fail)) |
| `credential_headers` | `[]` | Extra client headers to strip before the request goes upstream; `authorization` is always replaced |
| `credential_files` | `{}` | For each `secret_ref` a grant may name, the file holding that key |
| `context_field` | `encryption_context` | The name of the encryption context field inside the injected encryption member (ADR 0008), until turbopuffer publishes its own |
| `decision_header` | false | Add `x-tpx-decision` (route, cache result, region) to responses, for debugging |
| `runtime_threads` | 1 | Threads in the module's resolver runtime |
| `pass_through` | `[]` | Requests outside the route table to forward with their path unchanged instead of answering 404; see below |
| `capture` | absent | Capture mutations to the bridge; its fields are in [capture.md](capture.md). The ext_proc backend also needs `--bridge` |

### Pass-through paths

By default the proxy answers any request outside its route table with 404
`route_not_supported` and sends nothing upstream. `pass_through` lists the
ones to forward instead, each a method and a path: an exact path, or a
prefix ending in `/*` that matches one or more further segments.

```json
{"pass_through": [
  {"method": "GET", "path": "/v1/example"},
  {"method": "POST", "path": "/v1/example/*"}
]}
```

A matched request is resolved like a list request (the resolver sees route
`PASS_THROUGH` and no namespace) and needs `allow_pass_through` in the
tenant's grant, or it is 403. It goes to the grant's region with the
grant's turbopuffer key and its path unchanged. The client's credential
headers and any `x-tpx-*` header are removed as on every route. Nothing is
scanned, injected, mapped or captured (ADR 0030).

A rule can never match a namespace path: a rule whose first or second
segment is `namespaces` (in any case) fails the config load, and such a
request never matches, even under `/*`. A path segment may hold only
`A-Za-z0-9._~-`, so paths that need decoding (`%`), carry `;`, `:` or a
backslash, `.` or `..` segments, empty segments or a trailing slash never
match either. The query string and the body are forwarded unread: a
namespace named there is not checked against the tenant, so never allow an
endpoint that takes one.

Before adding a rule, check what the call reaches. It runs with the
tenant's turbopuffer key, so if tenants share a key or an organisation, an
account-level call such as API keys or billing shows every tenant's data.
A mutating call is not captured to Kafka, so replay cannot repeat it.
