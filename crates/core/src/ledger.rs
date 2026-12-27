//! Ledger input. The store fills the conv id, schema version and timestamp.

use std::sync::Arc;

use crate::{prompt::UsageDelta, provider::ProviderName};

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

/// One line to append. The store rejects `usage` or `duration` on a `User` line.
#[derive(Clone, PartialEq, Debug)]
pub struct NewMessage {
    /// Conv to join.
    pub turn: Turn,
    /// Author.
    pub role: Role,
    /// Text, markers included.
    pub content: String,
    /// Assistant only.
    pub usage: Option<Usage>,
    /// Turn length in millis. Assistant only.
    pub duration: Option<u32>,
}
