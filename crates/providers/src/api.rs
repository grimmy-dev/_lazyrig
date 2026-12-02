//! The seam each wire format implements: encode a call, decode its events and its errors.

use bytes::Bytes;
use lazyrig_core::prompt::Frame;
use lazyrig_ports::{ModelCall, ModelError};
use reqwest::header::HeaderMap;

/// A request body and the headers it needs, built once per call.
pub(crate) struct Encoded {
    /// Request body. Each attempt clones it, which is a refcount bump.
    pub body: Bytes,
    /// Extra headers, such as the key and the content type.
    pub headers: HeaderMap,
}

/// One wire format.
pub(crate) trait ProviderApi: Send + Sync {
    /// Builds the request for a call, before any attempt.
    fn encode(&self, call: &ModelCall<'_>) -> Result<Encoded, ModelError>;

    /// A fresh decoder for one attempt.
    fn decoder(&self) -> Box<dyn Decoder>;

    /// Maps a non-2xx reply to `Http` with `retryable` and `retry_after` set, or to `Auth`.
    fn decode_error(&self, status: u16, headers: &HeaderMap, body: &[u8]) -> ModelError;
}

/// Decodes the SSE payloads of one attempt.
pub(crate) trait Decoder: Send {
    /// Decodes one SSE data payload into zero or more frames.
    fn event(&mut self, data: &[u8], out: &mut Vec<Frame>) -> Result<(), ModelError>;

    /// The body ended: pushes `Usage` and `Done`, or fails with `Truncated` when no end came.
    fn end(&mut self, out: &mut Vec<Frame>) -> Result<(), ModelError>;
}
