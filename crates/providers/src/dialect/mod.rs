//! Wire formats, one module per `Dialect`. Dispatch is a `match`, so a new dialect does not compile until
//! every arm handles it.

mod chat_completions;

use lazyrig_core::{
    prompt::Frame,
    provider::{Dialect, ProviderName, ProviderRecord},
};
use lazyrig_ports::{ModelCall, ModelError};
use reqwest::header::HeaderMap;

use crate::{error::status_error, send::Request};

/// Builds the request for `call`, once per call, with no key in it.
pub(crate) fn encode(call: &ModelCall<'_>) -> Result<Request, ModelError> {
    match call.provider.dialect {
        Dialect::ChatCompletions => chat_completions::encode(call),
    }
}

/// Adds the key header to `headers`, marked sensitive.
pub(crate) fn authorize(
    dialect: Dialect,
    provider: &ProviderName,
    headers: &mut HeaderMap,
    key: &str,
) -> Result<(), ModelError> {
    match dialect {
        Dialect::ChatCompletions => chat_completions::authorize(provider, headers, key),
    }
}

/// The URL that lists the provider's models: a GET that costs nothing and needs the key.
pub(crate) fn models_url(record: &ProviderRecord) -> String {
    match record.dialect {
        Dialect::ChatCompletions => chat_completions::models_url(record),
    }
}

/// Maps a non-2xx reply to `Auth` or `Http`, with the provider's message when the body has one.
pub(crate) fn decode_error(
    dialect: Dialect,
    provider: &ProviderName,
    status: u16,
    headers: &HeaderMap,
    body: &[u8],
) -> ModelError {
    let message = match dialect {
        Dialect::ChatCompletions => chat_completions::error_message(body),
    };
    match message {
        Some(message) => status_error(provider, status, headers, &message),
        None => status_error(provider, status, headers, &String::from_utf8_lossy(body)),
    }
}

/// Decodes the SSE payloads of one attempt. Make a new one per attempt.
pub(crate) enum Decoder {
    /// `chat-completions` state.
    ChatCompletions(chat_completions::Decoder),
}

impl Decoder {
    /// A fresh decoder for `dialect`.
    pub(crate) fn new(dialect: Dialect, provider: ProviderName) -> Self {
        match dialect {
            Dialect::ChatCompletions => {
                Self::ChatCompletions(chat_completions::Decoder::new(provider))
            }
        }
    }

    /// Decodes one SSE data payload into zero or more frames.
    pub(crate) fn event(&mut self, data: &[u8], out: &mut Vec<Frame>) -> Result<(), ModelError> {
        match self {
            Self::ChatCompletions(d) => d.event(data, out),
        }
    }

    /// The body ended: pushes `Usage` and `Done`, or fails with `Truncated` when the step did not finish.
    pub(crate) fn end(&mut self, out: &mut Vec<Frame>) -> Result<(), ModelError> {
        match self {
            Self::ChatCompletions(d) => d.end(out),
        }
    }
}
