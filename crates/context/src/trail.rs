//! The steps of a running turn: how large they are, and what is dropped when they get too large.

use lazyrig_core::prompt::{Msg, Step, ToolResult};

use crate::{TOKEN_BYTES, part_bytes, tokens};

/// Stands for a tool result that was dropped.
pub(crate) const TRIMMED: &str = "(trimmed, call the tool again if you need it)";

/// How large the next prompt is.
#[derive(Default)]
pub(crate) struct Size {
    /// Tokens of the last step's prompt, as the provider counted them. `0` before the first step.
    prompt: usize,
    /// Bytes added since that prompt.
    added: usize,
}

impl Size {
    /// Counts a finished model step.
    pub(crate) fn step(&mut self, step: &Step) {
        let used = step.usage;
        self.prompt = [used.input, used.cache_read, used.cache_write]
            .iter()
            .fold(0, |sum: usize, &n| sum.saturating_add(n as usize));
        self.added = step.parts.iter().map(part_bytes).sum();
    }

    /// Counts the results of its calls.
    pub(crate) fn feed(&mut self, results: &[ToolResult]) {
        let bytes = results.iter().map(|result| result.text.len());
        self.added += bytes.sum::<usize>();
    }

    /// Over `limit` tokens, drops the oldest tool results, down to three quarters. `messages` is the whole prompt,
    /// and its steps start at `steps`. Never drops the last results: the model has not seen them.
    pub(crate) fn trim(&self, limit: usize, messages: &mut [Msg], steps: usize) {
        // The provider's count is exact for all it saw. Not every provider gives one.
        let size = match self.prompt {
            0 => tokens(messages),
            prompt => prompt + self.added / TOKEN_BYTES,
        };
        if size <= limit {
            return;
        }
        let mut over = size.saturating_sub(limit / 4 * 3);
        let newest = messages.len() - 1;
        for msg in &mut messages[steps..newest] {
            let Msg::Tool(results) = msg else { continue };
            for result in results.iter_mut().filter(|r| r.text.len() > TRIMMED.len()) {
                if over == 0 {
                    return;
                }
                over = over.saturating_sub((result.text.len() - TRIMMED.len()) / TOKEN_BYTES);
                TRIMMED.clone_into(&mut result.text);
            }
        }
    }
}
