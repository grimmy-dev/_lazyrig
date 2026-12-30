//! The ledger of one entity. The agent writes to it and never reads it.

use lazyrig_core::{
    id::ConvId,
    ledger::{ArchiveFold, NewMessage, ToolRecord},
};

use crate::LedgerError;

/// Where the lines of one session, tab or subagent are kept. Bound to that entity, so no id
/// is passed in.
pub trait Ledger: Send + Sync {
    /// Append a line. `Turn::New` starts a conv, `Turn::Same` joins the last one. Returns the
    /// conv the line joined.
    ///
    /// # Errors
    ///
    /// See [`LedgerError`] for which errors end the turn.
    fn append(&self, msg: NewMessage) -> Result<ConvId, LedgerError>;

    /// Record a finished tool call in the last conv.
    ///
    /// # Errors
    ///
    /// See [`LedgerError`] for which errors end the turn.
    fn record_tool(&self, tool: ToolRecord<'_>) -> Result<(), LedgerError>;

    /// Replace the fold, the summary that stands for the oldest turns.
    ///
    /// # Errors
    ///
    /// See [`LedgerError`] for which errors end the turn.
    fn save_fold(&self, fold: &ArchiveFold) -> Result<(), LedgerError>;
}
