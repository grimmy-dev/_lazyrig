//! Model providers. A provider is data; a dialect is the code for one wire format. The transport sends a
//! ready request, retries before the first text and cuts the SSE stream into frames.

mod backoff;
mod client;
mod dialect;
mod digest;
mod error;
pub mod registry;
mod send;
mod sse;

pub use client::Client;
