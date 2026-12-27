//! Builds `ModelError` values. No key, header value or full body ever goes into one.

use std::time::Duration;

use lazyrig_core::provider::ProviderName;
use lazyrig_ports::ModelError;
use reqwest::header::{HeaderMap, RETRY_AFTER};

/// Most bytes of provider text kept in an error: it can echo the prompt into a log.
pub(crate) const DETAIL_MAX: usize = 512;

/// An `Http` error with `detail` cut to `DETAIL_MAX` bytes.
pub(crate) fn http_error(
    provider: &ProviderName,
    status: Option<u16>,
    detail: &str,
    retryable: bool,
    retry_after: Option<Duration>,
) -> ModelError {
    ModelError::Http {
        provider: provider.clone(),
        status,
        detail: cut(detail.trim(), DETAIL_MAX).into(),
        retryable,
        retry_after,
    }
}

/// The error for a non-2xx status. `message` is the provider's text, when the dialect found one.
pub(crate) fn status_error(
    provider: &ProviderName,
    status: u16,
    headers: &HeaderMap,
    message: &str,
) -> ModelError {
    if matches!(status, 401 | 403) {
        return ModelError::Auth {
            provider: provider.clone(),
            status,
        };
    }
    let retryable = matches!(status, 408 | 429 | 500..=599);
    http_error(
        provider,
        Some(status),
        message,
        retryable,
        retry_after(headers),
    )
}

/// `text` cut to at most `max` bytes, on a char boundary.
pub(crate) fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The `retry-after` header in seconds. The HTTP-date form is ignored.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let secs = headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(Duration::from_secs(secs))
}
