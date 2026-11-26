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
//! The hazard that is not the handle's: Envoy runs a stream's callbacks
//! inline. `reset_http_stream` runs its reset callback; a stream that ends
//! as `start_http_stream` starts it runs its reset, or its headers, data
//! and complete when the router answers locally (no healthy host, a
//! circuit breaker: `AsyncStreamImpl::sendHeaders` runs the router
//! synchronously, M17 of the review). The SDK then calls the filter again
//! while the call that started or reset it still holds it.
//! [`swallow_inline`] makes every such inner call return before it touches
//! the filter, and turns a start that ended inline into a refusal.
//!
//! Sending data or trailers is not known to run a callback inline in
//! v1.37.0 (the router picks its upstream at headers, and writes flush on
//! the event loop), but nothing in the SDK promises it, and the filter is
//! held then too. So [`data`] and [`trailers`] swallow inline callbacks as
//! [`reset`] does (P18, from the review of P18). A stream that did end
//! inside one is then never reported: the filter's ack timeout bounds the
//! wait, and the write goes on counted `capture_lost`, rather than the
//! filter being entered twice.
#![allow(unsafe_code)]

use std::cell::Cell;

use envoy_proxy_dynamic_modules_rust_sdk::EnvoyHttpFilter;

/// What the module is asking Envoy to do on this worker right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inline {
    Idle,
    Starting { failed: bool },
    Resetting,
    Sending,
}

thread_local! {
    static INLINE: Cell<Inline> = const { Cell::new(Inline::Idle) };
}

fn set(i: Inline) {
    INLINE.with(|c| c.set(i));
}

/// Whether a stream callback (headers, data, trailers, complete, reset)
/// is Envoy answering the module's own start or reset, inline: if so the
/// filter must not see it. A start it answers has failed.
pub(crate) fn swallow_inline() -> bool {
    INLINE.with(|c| match c.get() {
        Inline::Idle => false,
        Inline::Starting { .. } => {
            c.set(Inline::Starting { failed: true });
            true
        }
        Inline::Resetting | Inline::Sending => true,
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
    set(Inline::Sending);
    // SAFETY: see the module doc; Envoy checks the handle, and an inline
    // callback is swallowed.
    unsafe {
        envoy.send_http_stream_data(stream, data, false);
    }
    set(Inline::Idle);
}

/// Send the outcome trailer, which ends `stream`'s request.
pub(crate) fn trailers<EHF: EnvoyHttpFilter>(envoy: &mut EHF, stream: u64, status: &[u8]) {
    set(Inline::Sending);
    // SAFETY: as in `data`.
    unsafe {
        envoy.send_http_stream_trailers(stream, vec![("x-tpx-status", status)]);
    }
    set(Inline::Idle);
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
    fn only_the_modules_own_calls_swallow_a_callback() {
        assert!(!swallow_inline());
        assert_eq!(start(|| Some(3)), Some(3));
        // Envoy reset it inline as it started: a refusal.
        assert_eq!(start(|| swallow_inline().then_some(4)), None);
        assert_eq!(start(|| None), None);
        set(Inline::Resetting);
        assert!(swallow_inline());
        set(Inline::Idle);
        assert!(!swallow_inline());
    }

    /// P18-AC5: a callback Envoy ran inside a data or trailers send is
    /// swallowed too, and the worker is idle again after each.
    #[test]
    fn p18_ac5_a_callback_inside_a_send_is_swallowed() {
        use envoy_proxy_dynamic_modules_rust_sdk::MockEnvoyHttpFilter;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let mut envoy = MockEnvoyHttpFilter::new();
        let swallowed = Arc::new(AtomicUsize::new(0));
        let (d, t) = (Arc::clone(&swallowed), Arc::clone(&swallowed));
        envoy
            .expect_send_http_stream_data()
            .returning(move |_, _, _| {
                d.fetch_add(usize::from(swallow_inline()), Ordering::Relaxed);
                true
            });
        envoy
            .expect_send_http_stream_trailers()
            .returning(move |_, _| {
                t.fetch_add(usize::from(swallow_inline()), Ordering::Relaxed);
                true
            });
        data(&mut envoy, 1, b"x");
        assert!(!swallow_inline(), "idle after data");
        trailers(&mut envoy, 1, b"200");
        assert!(!swallow_inline(), "idle after trailers");
        assert_eq!(swallowed.load(Ordering::Relaxed), 2);
    }

    /// P18-AC5: a stream the router answers locally as it starts runs its
    /// headers and complete inline; every one is swallowed and the start
    /// is a refusal, so the filter retries rather than waits.
    #[test]
    fn p18_ac5_a_stream_that_ends_inside_its_start_is_a_refusal() {
        let mut seen = 0;
        let got = start(|| {
            // headers, data, complete: each swallowed.
            for _ in 0..3 {
                seen += usize::from(swallow_inline());
            }
            Some(5)
        });
        assert_eq!((got, seen), (None, 3));
        assert!(!swallow_inline(), "idle again");
    }
}
