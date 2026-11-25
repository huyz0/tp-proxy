//! The SDK's side-stream calls, the module's one use of `unsafe`
//! (ADR 0031).
//!
//! The SDK marks `send_http_stream_data`, `send_http_stream_trailers` and
//! `reset_http_stream` unsafe because they take a raw stream handle. In
//! Envoy v1.37.0 each looks the handle up in the filter's map of open
//! streams and does nothing for one it does not hold
//! (`DynamicModuleHttpFilter::sendStreamData` and its siblings in
//! `filter.cc`), so a stale handle is harmless. The filter passes only
//! handles `start_http_stream` returned, and forgets each once it ends.
#![allow(unsafe_code)]

use envoy_proxy_dynamic_modules_rust_sdk::EnvoyHttpFilter;

/// Send `data` on `stream`, never ending it: its trailers do (P13.2).
pub(crate) fn data<EHF: EnvoyHttpFilter>(envoy: &mut EHF, stream: u64, data: &[u8]) {
    // SAFETY: see the module doc; Envoy checks the handle.
    unsafe {
        envoy.send_http_stream_data(stream, data, false);
    }
}

/// Send the outcome trailer, which ends `stream`'s request.
pub(crate) fn trailers<EHF: EnvoyHttpFilter>(envoy: &mut EHF, stream: u64, status: &[u8]) {
    // SAFETY: as in `data`.
    unsafe {
        envoy.send_http_stream_trailers(stream, vec![("x-tpx-status", status)]);
    }
}

/// Abandon `stream`.
pub(crate) fn reset<EHF: EnvoyHttpFilter>(envoy: &mut EHF, stream: u64) {
    // SAFETY: as in `data`.
    unsafe { envoy.reset_http_stream(stream) };
}
