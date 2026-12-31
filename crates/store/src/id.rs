//! The id of a session, and the short ids that are only a number.

use std::{fmt, str::FromStr};

use lazyrig_core::id::SubagentId;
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
    fill(&mut text[1..], number)?;
    std::str::from_utf8(&text).ok()?.parse().ok()
}

/// A fresh id of a subagent. Random, because it is unique in the whole project.
pub(crate) fn mint_subagent() -> SubagentId {
    let mut text = *b"sa000000";
    let digits = text.len() - 2;
    // The low bits of a v7 id are random.
    let random = Uuid::now_v7().as_u128() % 36_u128.pow(u32::try_from(digits).unwrap_or(1));
    let _ = fill(&mut text[2..], u64::try_from(random).unwrap_or_default());
    let text = std::str::from_utf8(&text).unwrap_or_default();
    text.parse().expect("it has the form of the id")
}

/// Writes `number` in base 36 over all of `digits`. `None` when it does not fit.
fn fill(digits: &mut [u8], number: u64) -> Option<()> {
    let mut rest = number;
    for digit in digits.iter_mut().rev() {
        *digit = b"0123456789abcdefghijklmnopqrstuvwxyz"[(rest % 36) as usize];
        rest /= 36;
    }
    (rest == 0).then_some(())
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
