//! What the user configured.

use lazyrig_core::provider::Providers;

/// The user's settings, read fresh each turn. The config crate implements it.
pub trait Settings: Send + Sync {
    /// The declared providers. A copy, so a reload mid-turn does not change the running turn.
    fn providers(&self) -> Providers;
}
