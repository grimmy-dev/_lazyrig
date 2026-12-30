//! The id of a session, and the short ids that are only a number.

use std::{fmt, str::FromStr};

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

/// `number` as an id: `0` with the prefix `c` is `c0000000`. `None` when it has more than seven digits.
pub(crate) fn numbered<T: FromStr>(prefix: u8, number: u64) -> Option<T> {
    let mut text = *b"?0000000";
    text[0] = prefix;
    let mut rest = number;
    for digit in text[1..].iter_mut().rev() {
        *digit = b"0123456789abcdefghijklmnopqrstuvwxyz"[(rest % 36) as usize];
        rest /= 36;
    }
    let text = std::str::from_utf8(&text).ok().filter(|_| rest == 0)?;
    text.parse().ok()
}

/// Text that is no session id.
#[derive(Clone, Copy, PartialEq, Eq, Debug, thiserror::Error)]
#[error("not a session id")]
pub struct InvalidSessionId;

impl FromStr for SessionId {
    type Err = InvalidSessionId;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Uuid::try_parse(text)
            .map(Self)
            .map_err(|_| InvalidSessionId)
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
