//! What a frontend asks the binary to do.

/// A user intent, sent from a frontend to the control task.
#[derive(Debug)]
pub enum Command {
    /// Send a user line.
    Send {
        /// The line.
        text: String,
    },
    /// Answer the open `Approval`.
    Answer {
        /// The call may run.
        allow: bool,
    },
    /// Stop the running turn.
    Stop,
}
