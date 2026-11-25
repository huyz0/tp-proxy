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
//!
//! The hazard that is not the handle's: Envoy runs a stream's reset
//! callback inline, inside `reset_http_stream`, and inside
//! `start_http_stream` when the stream fails as it starts
//! (`AsyncStreamImpl::reset` calls `onReset` synchronously). The SDK then
//! calls the filter again while the call that reset it still holds it.
//! [`swallow_reset`] makes that inner call return before it touches the
//! filter, and turns a start that failed inline into a refusal.
#![allow(unsafe_code)]

use std::cell::Cell;

use envoy_proxy_dynamic_modules_rust_sdk::EnvoyHttpFilter;

/// What the module is asking Envoy to do on this worker right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inline {
    Idle,
    Starting { failed: bool },
    Resetting,
}

thread_local! {
    static INLINE: Cell<Inline> = const { Cell::new(Inline::Idle) };
}

fn set(i: Inline) {
    INLINE.with(|c| c.set(i));
}

/// Whether a stream reset callback is Envoy answering the module's own
/// start or reset, inline: if so the filter must not see it. A start it
/// answers has failed.
pub(crate) fn swallow_reset() -> bool {
    INLINE.with(|c| match c.get() {
        Inline::Idle => false,
        Inline::Starting { .. } => {
            c.set(Inline::Starting { failed: true });
            true
        }
        Inline::Resetting => true,
    })
}

/// Run `start`, a `start_http_stream` call: its stream, or `None` when it
/// failed, inline or not.
pub(crate) fn start(start: impl FnOnce() -> Option<u64>) -> Option<u64> {
    set(Inline::Starting { failed: false });
    let stream = start();
    let failed = INLINE.with(|c| c.get()) == (Inline::Starting { failed: true });
    set(Inline::Idle);
    stream.filter(|_| !failed)
}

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

/// Abandon `stream`. Its reset callback, which Envoy runs inline, is
/// swallowed.
pub(crate) fn reset<EHF: EnvoyHttpFilter>(envoy: &mut EHF, stream: u64) {
    set(Inline::Resetting);
    // SAFETY: as in `data`; the inline callback is swallowed.
    unsafe { envoy.reset_http_stream(stream) };
    set(Inline::Idle);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_modules_own_calls_swallow_a_reset() {
        assert!(!swallow_reset());
        assert_eq!(start(|| Some(3)), Some(3));
        // Envoy reset it inline as it started: a refusal.
        assert_eq!(start(|| swallow_reset().then_some(4)), None);
        assert_eq!(start(|| None), None);
        set(Inline::Resetting);
        assert!(swallow_reset());
        set(Inline::Idle);
        assert!(!swallow_reset());
    }
}
