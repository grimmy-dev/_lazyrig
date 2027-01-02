//! Model input and output: messages, steps and stream frames.

use std::time::{Duration, Instant};

use crate::id::JobId;

/// One block of a message.
#[derive(Clone, PartialEq, Debug)]
pub enum Part {
    /// Markdown text.
    Text {
        /// The text.
        text: String,
    },
    /// A tool call. Only the model writes one.
    Call(ToolCall),
}

/// A tool the model asks to run.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ToolCall {
    /// The provider's id. The result carries the same one.
    pub id: Box<str>,
    /// Tool name, not checked.
    pub name: Box<str>,
    /// Arguments as the model wrote them: JSON text, not checked.
    pub args: Box<str>,
    /// Provider data that must go back unchanged with the call, as JSON text. Gemini signs its calls here.
    pub extra: Option<Box<str>>,
}

/// What a call gave back.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ToolResult {
    /// Id of the call.
    pub call_id: Box<str>,
    /// Text for the model. A failed call says why.
    pub text: String,
}

/// A tool as the model sees it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ToolDef {
    /// Name to call it by.
    pub name: &'static str,
    /// When and how to use it.
    pub description: &'static str,
    /// JSON schema of the arguments.
    pub params: &'static str,
}

/// One message of a model call.
#[derive(Clone, PartialEq, Debug)]
pub enum Msg {
    /// From the user.
    User(Vec<Part>),
    /// From the model.
    Assistant(Vec<Part>),
    /// The results of the calls in the message before.
    Tool(Vec<ToolResult>),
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

impl UsageDelta {
    /// Adds the counts of another step.
    pub fn add(&mut self, step: Self) {
        self.input = self.input.saturating_add(step.input);
        self.output = self.output.saturating_add(step.output);
        self.cache_read = self.cache_read.saturating_add(step.cache_read);
        self.cache_write = self.cache_write.saturating_add(step.cache_write);
    }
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

    /// The tool calls, in model order.
    pub fn calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.parts.iter().filter_map(|part| match part {
            Part::Call(call) => Some(call),
            Part::Text { .. } => None,
        })
    }
}

/// Why the model stopped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StopReason {
    /// Reply finished.
    End,
    /// Waits for the results of its tool calls.
    ToolUse,
    /// Hit `max_output`.
    MaxTokens,
    /// Refused or filtered.
    Refusal,
}

/// Stands on both sides of a digest: one line at the end of a reply that says what the turn was about.
pub const DIGEST_MARK: char = '¤';

/// One decoded stream frame. Order: text deltas, the digest, calls, then `Usage` once, then `Done`.
#[derive(PartialEq, Debug)]
pub enum Frame {
    /// Text delta.
    Text(Box<str>),
    /// The digest of the reply, without its marks. It is not in the text.
    Digest(Box<str>),
    /// A whole tool call.
    Call(Box<ToolCall>),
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

/// A command or a subagent that runs in the background.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Running {
    /// Its id.
    pub id: JobId,
    /// The command or the name, on one line and cut when long.
    pub label: Box<str>,
    /// When it started.
    pub since: Instant,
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
    /// Longest wait for the first byte of a reply before the request is dropped and sent again. Once per call.
    pub silence: Duration,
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
            silence: Duration::from_secs(30),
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
