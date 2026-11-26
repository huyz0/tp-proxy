//! The capture half of [`super::FakeActions`].

use crate::Strip;
use crate::actions::{BodyPart, CaptureStream};

use super::FakeActions;

/// A stream's headers, in order.
pub type Headers = Vec<(String, Vec<u8>)>;

/// Capture streams as the bridge would see them (ADR 0031).
#[derive(Debug, Default)]
pub struct FakeCapture {
    /// Each stream's cluster and headers, in the order opened.
    pub started: Vec<(String, Headers)>,
    /// Refuse to open streams, as Envoy does for an unknown cluster.
    pub refuse_start: bool,
    /// The handle of the stream last opened, until it is reset.
    pub open: Option<u64>,
    /// The body bytes sent, over every stream.
    pub body: Vec<u8>,
    /// The outcome trailer, once sent.
    pub trailers: Option<u16>,
    /// The streams the filter reset.
    pub resets: Vec<u64>,
}

impl FakeCapture {
    /// The value of header `name` on the stream last opened.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&[u8]> {
        let (_, h) = self.started.last()?;
        h.iter().find(|(n, _)| n == name).map(|(_, v)| &v[..])
    }
}

impl CaptureStream for FakeActions {
    fn capture_start(&mut self, cluster: &str, headers: &[(&str, &[u8])]) -> Option<u64> {
        self.mark("capture_start");
        if self.capture.refuse_start {
            return None;
        }
        let h = headers
            .iter()
            .map(|(n, v)| ((*n).to_owned(), v.to_vec()))
            .collect();
        self.capture.started.push((cluster.to_owned(), h));
        let id = self.capture.started.len() as u64;
        self.capture.open = Some(id);
        Some(id)
    }

    fn capture_body(&mut self, stream: u64, part: BodyPart, strip: &mut Strip) -> u64 {
        self.mark("capture_body");
        assert_eq!(self.capture.open, Some(stream), "body on a stream not open");
        let bytes: Vec<u8> = self
            .part(part)
            .iter()
            .flat_map(|c| strip.keep(c).concat())
            .collect();
        self.capture.body.extend_from_slice(&bytes);
        bytes.len() as u64
    }

    fn capture_trailers(&mut self, stream: u64, status: u16) {
        assert_eq!(
            self.capture.open,
            Some(stream),
            "trailers on a stream not open"
        );
        assert!(self.capture.trailers.is_none(), "trailers sent twice");
        self.capture.trailers = Some(status);
    }

    fn capture_reset(&mut self, stream: u64) {
        self.capture.resets.push(stream);
        if self.capture.open == Some(stream) {
            self.capture.open = None;
        }
    }
}
