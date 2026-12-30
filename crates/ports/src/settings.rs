//! What the user configured.

use std::sync::Arc;

use lazyrig_core::provider::ProviderRecord;

/// The user's settings, read fresh each turn. The config crate implements it.
pub trait Settings: Send + Sync {
    /// The declared providers. A copy, so a reload mid-turn does not change the running turn.
    fn providers(&self) -> Arc<[ProviderRecord]>;

    /// The system prompt: how to work, with the instructions of the project.
    fn system(&self) -> Arc<str>;
}
