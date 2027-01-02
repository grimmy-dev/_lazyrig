//! When the terminal rings.

use std::time::Duration;

/// What the terminal gets to ring, flash or send a message, as the user has set it.
pub(crate) const BELL: char = '\x07';

/// When the terminal rings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Bells {
    /// When a question waits for the user.
    pub approval: bool,
    /// At the end of a turn that ran so long or longer.
    pub completion: Option<Duration>,
}

impl Bells {
    /// No bell at all.
    pub(crate) const OFF: Self = Self {
        approval: false,
        completion: None,
    };

    /// Whether the end of a turn rings that ran for `took`.
    pub(crate) fn ends_turn(self, took: Duration) -> bool {
        self.completion.is_some_and(|least| took >= least)
    }
}
