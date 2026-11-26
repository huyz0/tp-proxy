//! gRPC client for the resolver contract over a Unix socket. I/O allowed.

/// The generated `tpx.resolver.v1` messages, client and server.
#[allow(missing_docs, unreachable_pub, clippy::pedantic, clippy::all)]
pub mod proto {
    tonic::include_proto!("tpx.resolver.v1");
}

mod client;
mod codec;
mod redact;

pub use client::{
    DEFAULT_BACKOFF_INITIAL, DEFAULT_BACKOFF_MAX, DEFAULT_DEADLINE, GrpcResolver, ResolverConfig,
    StartError, WATCH_RETRY_INITIAL, WATCH_RETRY_MAX, WatchEnd,
};

pub use codec::{
    DecodeRequestError, decode_invalidation, decode_request, decode_response, encode_request,
    encode_response, map_status, route_from_proto, route_to_proto,
};
