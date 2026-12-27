//! What can go wrong with a key. No variant carries a key or a keyring payload.

use lazyrig_core::event::CredError;

/// Longest OS message kept.
const DETAIL_MAX: usize = 256;

/// What to do when no keyring answers.
#[cfg(target_os = "macos")]
const FIX: &str = "check Keychain Access";
/// What to do when no keyring answers.
#[cfg(not(target_os = "macos"))]
const FIX: &str = "start a Secret Service daemon, such as gnome-keyring or KWallet";

/// Why a key was not saved or read.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// The typed key breaks a rule.
    #[error("the key {0}")]
    Invalid(&'static str),
    /// The keyring is locked.
    #[error("the keyring is locked; unlock it and try again")]
    Locked,
    /// No keyring answers.
    #[error("the keyring is not available ({0}); {FIX}")]
    Unavailable(Box<str>),
    /// The stored item is not one this version can read.
    #[error("the stored key cannot be read; set it again")]
    Unreadable,
}

impl AuthError {
    /// The kind the port reports.
    pub(crate) fn kind(&self) -> CredError {
        match self {
            Self::Locked => CredError::Locked,
            Self::Unavailable(_) => CredError::Unavailable,
            Self::Invalid(_) | Self::Unreadable => CredError::Unreadable,
        }
    }
}

impl From<keyring_core::Error> for AuthError {
    fn from(err: keyring_core::Error) -> Self {
        use keyring_core::Error;
        match err {
            Error::NoStorageAccess(_) => Self::Locked,
            // These hold the raw item, so nothing of them is kept.
            Error::BadEncoding(_) | Error::BadDataFormat(..) | Error::Ambiguous(_) => {
                Self::Unreadable
            }
            Error::PlatformFailure(e) => {
                Self::Unavailable(e.to_string().chars().take(DETAIL_MAX).collect())
            }
            _ => Self::Unavailable("the keyring refused the call".into()),
        }
    }
}
