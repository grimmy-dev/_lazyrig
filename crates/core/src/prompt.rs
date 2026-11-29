//! Model input and output: messages, steps and stream frames.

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
    /// Step token counts.
    Usage(UsageDelta),
    /// End of step.
    Done(StopReason),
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
