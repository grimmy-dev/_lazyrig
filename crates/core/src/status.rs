//! Lifecycle state shared by sessions, tabs, subagents and tools.

/// Where an entity is in its life. A session never uses `Cancelled`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    /// Running.
    Active,
    /// Waiting for input or an approval.
    Idle,
    /// Ended normally.
    Closed,
    /// Failed.
    Error,
    /// Stopped by the user, a limit or a timer.
    Cancelled,
}
