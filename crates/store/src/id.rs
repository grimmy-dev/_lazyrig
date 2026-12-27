//! The id of a session.

use std::fmt;

use uuid::Uuid;

/// One session: a UUID v7, so ids sort by age. It never enters a prompt, so its length costs no tokens.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SessionId(Uuid);

impl SessionId {
    /// A fresh id.
    pub(crate) fn mint() -> Self {
        Self(Uuid::now_v7())
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
