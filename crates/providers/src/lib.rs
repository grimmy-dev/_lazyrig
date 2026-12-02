//! Model providers. The transport sends a ready request, retries before the first text and cuts the SSE
//! stream into frames; a wire format encodes the call and decodes its events.

#![expect(dead_code, reason = "no client calls the transport yet")]

mod api;
mod backoff;
mod send;
mod sse;
