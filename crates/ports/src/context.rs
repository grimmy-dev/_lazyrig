//! The messages of one scope, built per turn.

use lazyrig_core::prompt::{Msg, Step, ToolResult};

use crate::ContextError;

/// The model's view of one scope. One worker owns it, so it is `Send` and not `Sync`.
pub trait Context: Send {
    /// Load the scope's history at turn start.
    ///
    /// # Errors
    ///
    /// `Source` when the history cannot be read. The turn then fails without a model call.
    fn build(&mut self) -> Result<(), ContextError>;

    /// Add a finished model step as an assistant message.
    fn step(&mut self, step: Step);

    /// Add the results of the last step's tool calls, one per call.
    fn feed(&mut self, results: Vec<ToolResult>);

    /// The messages to send next.
    fn messages(&self) -> &[Msg];
}
