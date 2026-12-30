//! How long to wait before the next attempt, and whether the wait fits the call's budget.

use std::time::{Duration, Instant};

use lazyrig_core::prompt::Retry;
use lazyrig_ports::ModelError;

/// The wait after a failed `attempt`: the server's hint, else full jitter under a doubling ceiling.
pub(crate) fn delay(retry: &Retry, attempt: u8, err: &ModelError) -> Duration {
    if let ModelError::Http {
        retry_after: Some(hint),
        ..
    } = err
    {
        return *hint;
    }
    let shift = u32::from(attempt.saturating_sub(1).min(16));
    let ceil = retry.base.saturating_mul(1 << shift).min(retry.cap);
    let ceil_ms = u64::try_from(ceil.as_millis()).unwrap_or(u64::MAX);
    Duration::from_millis(fastrand::u64(0..=ceil_ms))
}

/// True when waiting `wait` still leaves time in the request budget.
pub(crate) fn fits(wait: Duration, started: Instant, retry: &Retry) -> bool {
    started.elapsed() + wait < retry.request
}
