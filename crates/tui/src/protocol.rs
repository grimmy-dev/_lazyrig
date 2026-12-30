//! What a frontend asks the binary to do.

use lazyrig_core::event::Answer;

/// A user intent, sent from a frontend to the control task.
#[derive(Debug)]
pub enum Command {
    /// Send a user line.
    Send {
        /// The line.
        text: String,
    },
    /// Answer the open `Approval`.
    Answer(Answer),
    /// Stop the running turn.
    Stop,
}
