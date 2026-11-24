//! gRPC client for the resolver contract over a Unix socket. I/O allowed.

/// The generated `tpx.resolver.v1` messages, client and server.
#[allow(missing_docs, unreachable_pub, clippy::pedantic, clippy::all)]
pub mod proto {
    tonic::include_proto!("tpx.resolver.v1");
}

mod codec;

pub use codec::{
    DecodeRequestError, decode_request, decode_response, encode_request, map_status,
    route_from_proto, route_to_proto,
};
