//! The failures the application must tell apart. Each adapter maps its own error into one.

use std::{error::Error, fmt, time::Duration};

use lazyrig_core::{event::CredError, provider::ProviderName};

use crate::FoldRequest;

/// Why the ledger refused a line. `Io`, `Corrupt` and `ReadOnly` end the turn; `TooLarge` and
/// `Invalid` are reported and the turn goes on.
#[derive(Debug)]
pub enum LedgerError {
    /// The write failed on disk.
    Io(Box<str>),
    /// The stored data does not parse.
    Corrupt(Box<str>),
    /// Another process owns the session.
    ReadOnly,
    /// The line is over the size cap.
    TooLarge {
        /// Size of the line.
        bytes: usize,
        /// Largest size allowed.
        max: usize,
    },
    /// The line breaks a ledger rule, such as `Turn::Same` with no open conv.
    Invalid(Box<str>),
}

/// Why the context could not be built.
#[derive(Debug)]
pub enum ContextError {
    /// Reading the scope's history failed.
    Source(Box<str>),
    /// The rows of old turns take too much room. Save a fold for them, then build again.
    HeadTooBig(Box<FoldRequest>),
}

/// Why a permission was not saved. For the user's screen only: it can quote the user's file.
#[derive(Debug)]
pub struct NotSaved(pub Box<str>);

/// Why a model step failed. The client has already retried what it could.
#[derive(Debug)]
pub enum ModelError {
    /// The provider refused the key.
    Auth {
        /// Provider that refused.
        provider: ProviderName,
        /// HTTP status, 401 or 403.
        status: u16,
    },
    /// No key could be read.
    Credential {
        /// Provider whose key failed.
        provider: ProviderName,
        /// What went wrong with the key.
        kind: CredError,
    },
    /// The request failed: an HTTP error or no connection.
    Http {
        /// Provider that failed.
        provider: ProviderName,
        /// HTTP status; `None` when the provider was unreachable.
        status: Option<u16>,
        /// The provider's message, cut short.
        detail: Box<str>,
        /// A later try may work, so the user can send again.
        retryable: bool,
        /// How long the provider asked us to wait.
        retry_after: Option<Duration>,
    },
    /// The stream broke after content arrived, so it was not retried.
    Truncated {
        /// Bytes received before the break.
        bytes: usize,
    },
    /// The reply did not decode.
    Decode(Box<str>),
}

impl fmt::Display for LedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(d) => write!(f, "ledger write failed: {d}"),
            Self::Corrupt(d) => write!(f, "ledger is corrupt: {d}"),
            Self::ReadOnly => f.write_str("ledger is read-only"),
            Self::TooLarge { bytes, max } => {
                write!(f, "message is {bytes} bytes, the most is {max}")
            }
            Self::Invalid(d) => write!(f, "{d}"),
        }
    }
}

impl fmt::Display for ContextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(d) => write!(f, "context could not read its source: {d}"),
            Self::HeadTooBig(_) => f.write_str("the archive of old turns is too long"),
        }
    }
}

impl fmt::Display for NotSaved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auth { provider, status } => {
                write!(f, "{provider} refused the key (HTTP {status})")
            }
            Self::Credential { provider, kind } => {
                write!(f, "no usable {provider} key ({kind:?})")
            }
            Self::Http {
                provider,
                status,
                detail,
                retry_after,
                ..
            } => {
                match status {
                    Some(s) => write!(f, "{provider} failed with HTTP {s}: {detail}")?,
                    None => write!(f, "{provider} unreachable: {detail}")?,
                }
                match retry_after {
                    Some(wait) => write!(f, ", retry in {}s", wait.as_secs()),
                    None => Ok(()),
                }
            }
            Self::Truncated { bytes } => write!(f, "stream cut after {bytes} bytes"),
            Self::Decode(d) => write!(f, "unreadable reply: {d}"),
        }
    }
}

impl Error for LedgerError {}
impl Error for ContextError {}
impl Error for NotSaved {}
impl Error for ModelError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_error_says_when_to_retry() {
        let err = ModelError::Http {
            provider: "gemini".parse().unwrap(),
            status: Some(429),
            detail: "rate limited".into(),
            retryable: true,
            retry_after: Some(Duration::from_secs(42)),
        };
        assert_eq!(
            err.to_string(),
            "gemini failed with HTTP 429: rate limited, retry in 42s"
        );
    }
}
