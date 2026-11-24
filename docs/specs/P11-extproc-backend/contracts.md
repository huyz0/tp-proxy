# P11 contracts

What P12 codes against. P11 changes no `tpx-core` contract, the resolver
proto or the capture record.

## `tpx-filter`

```rust
impl<R: Resolver + 'static> Filter<R> {
    pub fn routed_on(&self) -> Option<Route>; // the route once routed; None before, after a reply, or unmatched
}
```

## `tpx-extproc`

```rust
pub struct ExtProcActions;                       // EnvoyActions over ext_proc messages
pub const CREDENTIAL_HEADER: &str = "x-tpx-credential";
pub struct Stream<R>;                            // one gRPC stream, one Filter
impl<R: Resolver + 'static> Stream<R> {
    pub fn new(filter: Filter<R>, a: ExtProcActions, decision_header: bool) -> Self;
    pub fn on_message(&mut self, msg: ProcessingRequest, out: &mut Vec<ProcessingResponse>);
    pub fn on_wake(&mut self, out: &mut Vec<ProcessingResponse>);
    pub fn finished(&self) -> bool;
}
pub struct Service<R>;                           // tonic ExternalProcessor
pub fn start(config: &FilterConfig) -> Result<(Service<GrpcResolver>, impl Fn() -> String), String>;
pub async fn serve<R, G, Io, F>(service: Service<R>, incoming: G, shutdown: F) -> io::Result<()>;
pub fn bind_socket(path: &Path) -> io::Result<UnixListener>;
pub const MAX_MESSAGE: usize = 16 << 20;         // both directions
pub fn mode_for(route: Option<Route>, decision_header: bool) -> Option<ProcessingMode>; // the headers answer's mode_override
pub fn allowed_modes() -> Vec<ProcessingMode>;   // every mode mode_for can give: the filter's allowed_override_modes
```

| Route | `mode_override` (request headers always `SEND`, response trailers `SKIP`) |
| --- | --- |
| scanned (`Write`, `AsyncCopy`) | request body `STREAMED`, request trailers `SEND`; response headers `SEND` only with the decision header |
| mapped (`List`, `GetMetadata`) | response headers `SEND`, response body `BUFFERED` |
| any other, decision header on | response headers `SEND` |
| any other, decision header off | none: the configured mode (request headers only) |

Every field is set: `DEFAULT` in an override reads as `SEND` for headers.

| Brain call | ext_proc answer |
| --- | --- |
| `set_request_header`, `remove_request_header` | the last change per name, in the headers answer's `header_mutation`; a set to the current single value and a removal of an absent header are dropped |
| `set_filter_state("tpx.credential", key)` | a set of `x-tpx-credential` after every other change |
| `clear_route_cache` | `clear_route_cache: true` |
| `send_local_reply` | `ImmediateResponse` (status, `content-type`, body, details `tpx_local_reply`); the stream ends |
| `Stop` at request headers | no answer until the resolve wakes the stream |
| `Watermark` on a body chunk | no answer until `continue_decoding`; then one answer per held message, in order |
| `replace_request_body(Received)` | `body_mutation.body` for that chunk |
| `replace_request_body(Buffered)` | the whole held body in the first held chunk's answer, `clear_body` in the rest |
| response `:status` set in the body phase | `ImmediateResponse` with every response header the brain set; the upstream's other headers are dropped |

The binary: `tpx-extproc [--config FILE] [--socket PATH] [--metrics-addr HOST:PORT]`,
defaults `/run/tpx/extproc.sock` and `0.0.0.0:9902`. `--config` is the
module's filter config JSON.
