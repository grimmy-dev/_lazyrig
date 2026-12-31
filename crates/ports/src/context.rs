//! The messages of one scope, built per turn.

use lazyrig_core::{
    id::ConvId,
    prompt::{Msg, Running, Step, ToolResult},
};

use crate::ContextError;

/// The oldest archive rows, ready for a model to sum up.
#[derive(Debug)]
pub struct FoldRequest {
    /// Instructions for that call.
    pub system: &'static str,
    /// Its one message: the rows.
    pub rows: Msg,
    /// The oldest turn in the rows.
    pub first: ConvId,
    /// The newest turn in the rows.
    pub upto: ConvId,
    /// How many turns they stand for.
    pub turns: u32,
}

/// The model's view of one scope. One worker owns it, so it is `Send` and not `Sync`.
pub trait Context: Send {
    /// Load the scope's history at turn start. `running` is what still runs in the background, and
    /// `named` the text of the files that the user named, for this turn only.
    ///
    /// # Errors
    ///
    /// `Source` when the history cannot be read. The turn then fails without a model call. `HeadTooBig` when
    /// the archive must be folded first: the next call after `Ledger::save_fold` uses the fold.
    fn build(&mut self, running: &[Running], named: &str) -> Result<(), ContextError>;

    /// Add a finished model step as an assistant message.
    fn step(&mut self, step: Step);

    /// Add the results of the last step's tool calls, one per call.
    fn feed(&mut self, results: Vec<ToolResult>);

    /// The messages to send next.
    fn messages(&self) -> &[Msg];
}
