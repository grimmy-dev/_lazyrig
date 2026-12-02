//! Model input and output: messages, steps and stream frames.

use std::time::Duration;

/// One block of a message.
#[derive(Clone, PartialEq, Debug)]
pub enum Part {
    /// Markdown text.
    Text {
        /// The text.
        text: String,
    },
}

/// One message of a model call.
#[derive(Clone, PartialEq, Debug)]
pub enum Msg {
    /// From the user.
    User(Vec<Part>),
    /// From the model.
    Assistant(Vec<Part>),
}

/// Token counts of one step or one turn. `u32` keeps `Frame` at 24 bytes. Add with
/// `saturating_add`; long-run totals are `u64` in the store.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct UsageDelta {
    /// Prompt tokens, cache excluded.
    pub input: u32,
    /// Reply tokens, thinking included.
    pub output: u32,
    /// Prompt tokens read from cache.
    pub cache_read: u32,
    /// Prompt tokens written to cache.
    pub cache_write: u32,
}

/// One model step, folded from its stream in arrival order.
#[derive(Default, Debug)]
pub struct Step {
    /// Reply blocks in model order.
    pub parts: Vec<Part>,
    /// Step token counts.
    pub usage: UsageDelta,
}

impl Step {
    /// Appends a text delta, joining it to the last text part.
    pub fn push_text(&mut self, delta: &str) {
        if let Some(Part::Text { text }) = self.parts.last_mut() {
            text.push_str(delta);
        } else {
            self.parts.push(Part::Text {
                text: delta.to_owned(),
            });
        }
    }
}

/// Why the model stopped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StopReason {
    /// Reply finished.
    End,
    /// Hit `max_output`.
    MaxTokens,
    /// Refused or filtered.
    Refusal,
}

/// One decoded stream frame. Order: deltas, then `Usage` once, then `Done`.
#[derive(PartialEq, Debug)]
pub enum Frame {
    /// Text delta.
    Text(Box<str>),
    /// An attempt failed before any text; the client waits `after`, then tries again.
    Retrying {
        /// The attempt that failed, from 1.
        attempt: u8,
        /// Wait before the next attempt.
        after: Duration,
        /// Why the attempt failed.
        reason: RetryReason,
    },
    /// Step token counts.
    Usage(UsageDelta),
    /// End of step.
    Done(StopReason),
}

/// Why an attempt is tried again.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RetryReason {
    /// HTTP 429.
    RateLimit,
    /// HTTP 503 or 529.
    Overloaded,
    /// Another retryable HTTP status.
    Server,
    /// No reply or no bytes in time.
    Timeout,
    /// The connection failed.
    Network,
}

/// Retry and timeout bounds of one model call.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Retry {
    /// Most attempts, the first one included.
    pub attempts: u8,
    /// Backoff ceiling of the first retry; it doubles per retry.
    pub base: Duration,
    /// Largest backoff ceiling.
    pub cap: Duration,
    /// Whole budget from the first send to the response head, waits included.
    pub request: Duration,
    /// Longest gap between two body chunks.
    pub idle: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            attempts: 4,
            base: Duration::from_secs(1),
            cap: Duration::from_secs(30),
            request: Duration::from_secs(120),
            idle: Duration::from_secs(120),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_text_joins_deltas_into_one_part() {
        let mut step = Step::default();
        step.push_text("a");
        step.push_text("b");
        assert_eq!(
            step.parts,
            [Part::Text {
                text: "ab".to_owned()
            }]
        );
    }
}
