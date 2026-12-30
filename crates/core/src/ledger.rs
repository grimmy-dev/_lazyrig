//! Ledger input. The store fills the conv id, schema version and timestamp.

use std::sync::Arc;

use crate::{
    id::{ConvId, ToolId},
    prompt::UsageDelta,
    provider::ProviderName,
};

/// Who wrote a ledger line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// The user, including steers.
    User,
    /// The model, one line per turn.
    Assistant,
}

/// Which conv a new line joins.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Turn {
    /// Start a conv; the store mints its id.
    New,
    /// Join the last conv.
    Same,
}

/// Tokens one assistant line used.
#[derive(Clone, PartialEq, Debug)]
pub struct Usage {
    /// Provider of the model.
    pub provider: ProviderName,
    /// Bare model id, shared with the turn.
    pub model: Arc<str>,
    /// Counts summed over the turn.
    pub counts: UsageDelta,
}

/// One summary that stands for the oldest turns of a session.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ArchiveFold {
    /// The oldest turn in it.
    pub first: ConvId,
    /// The newest turn in it.
    pub upto: ConvId,
    /// How many turns it stands for.
    pub turns: u32,
    /// What they were about.
    pub text: Box<str>,
}

/// One step of the model's plan.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TodoItem {
    /// What to do, on one line.
    pub text: Box<str>,
    /// It is finished.
    pub done: bool,
}

/// The plan as the model and the user see it: `[x]` is done and `[>]` is the step at hand. `None` when nothing
/// is left to do.
#[must_use]
pub fn todo_lines(items: &[TodoItem]) -> Option<String> {
    let active = items.iter().position(|item| !item.done)?;
    let lines = items.iter().enumerate().map(|(i, item)| {
        let mark = match item.done {
            true => 'x',
            false if i == active => '>',
            false => ' ',
        };
        format!("{} [{mark}] {}", i + 1, item.text)
    });
    Some(lines.collect::<Vec<_>>().join("\n"))
}

/// One finished tool call to record.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ToolRecord<'a> {
    /// Tool name as the model wrote it.
    pub name: &'a str,
    /// Its JSON arguments.
    pub args: &'a str,
    /// It gave an error back.
    pub failed: bool,
    /// How long it ran, in millis.
    pub duration: u32,
    /// Size of the text it gave back.
    pub bytes: usize,
    /// The whole output, when the tool kept it.
    pub output: Option<ToolId>,
}

/// One line to append. The store rejects `digest`, `usage` or `duration` on a `User` line.
#[derive(Clone, PartialEq, Debug)]
pub struct NewMessage {
    /// Conv to join.
    pub turn: Turn,
    /// Author.
    pub role: Role,
    /// Text, markers included.
    pub content: String,
    /// What the turn was about, in one line. Assistant only.
    pub digest: Option<Box<str>>,
    /// Assistant only.
    pub usage: Option<Usage>,
    /// Turn length in millis. Assistant only.
    pub duration: Option<u32>,
}
