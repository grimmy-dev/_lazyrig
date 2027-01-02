//! What the user configured.

use std::sync::Arc;

use lazyrig_core::provider::ProviderRecord;

use crate::NotSaved;

/// How much an agent may do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limits {
    /// Model calls in one turn.
    pub steps: usize,
    /// Subagents of one session at the same time.
    pub subagents: usize,
}

/// The user's settings, read fresh each turn. The config crate implements it.
pub trait Settings: Send + Sync {
    /// The declared providers. A copy, so a reload mid-turn does not change the running turn.
    fn providers(&self) -> Arc<[ProviderRecord]>;

    /// The system prompt: how to work, with the instructions of the project.
    fn system(&self) -> Arc<str>;

    /// How much an agent may do.
    fn limits(&self) -> Limits;

    /// Whether a rule of the user forbids `subject` for `tool`. It wins over every yes.
    fn is_denied(&self, tool: &str, subject: &str) -> bool;

    /// Whether the user allowed `arg` for `tool` before. `arg` is the `always` of the question.
    fn is_allowed(&self, tool: &str, arg: &str) -> bool;

    /// Allow `arg` for `tool` from now on. Blocking: it writes a file, and can wait for another process.
    ///
    /// # Errors
    /// [`NotSaved`] when it counts only until this run ends.
    fn remember(&self, tool: &str, arg: &str) -> Result<(), NotSaved>;
}
