//! Where a provider's key comes from.

use std::{future::Future, pin::Pin, sync::Arc};

use lazyrig_core::{event::CredError, provider::ProviderName, secret::Secret};

/// A key being read. Boxed so `CredentialSource` stays object safe.
pub type KeyFuture<'a> = Pin<Box<dyn Future<Output = Result<Arc<Secret>, CredError>> + Send + 'a>>;

/// The key store. The auth crate implements it.
pub trait Credentials: Send + Sync {
    /// The key source of `provider`. Never fails: a missing key shows up in `value`.
    fn source(&self, provider: &ProviderName) -> Arc<dyn CredentialSource>;
}

/// The key of one provider.
pub trait CredentialSource: Send + Sync {
    /// The key. The first call reads the store, later calls answer from memory.
    fn value(&self) -> KeyFuture<'_>;
}
