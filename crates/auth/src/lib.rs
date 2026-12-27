//! Provider keys in the OS keyring. A key rests nowhere else: no file, no environment variable.

mod error;
mod record;
mod vault;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use lazyrig_core::{event::CredError, provider::ProviderName, secret::Secret};
use lazyrig_ports::{CredentialSource, Credentials, KeyFuture};
use tokio::sync::OnceCell;

pub use error::AuthError;
pub use record::parse_key;
use vault::Vault;

/// The key store. Opens the keyring on the first call that needs it.
pub struct Auth {
    vault: Arc<Vault>,
    sources: Mutex<HashMap<ProviderName, Arc<KeySource>>>,
}

impl Auth {
    /// The keyring of this OS. Makes no OS call yet.
    #[must_use]
    pub fn new() -> Self {
        Self::with_vault(Vault::default())
    }

    fn with_vault(vault: Vault) -> Self {
        Self {
            vault: Arc::new(vault),
            sources: Mutex::default(),
        }
    }

    /// Saves the key of `provider`, over any old one. Get `key` from [`parse_key`].
    ///
    /// # Errors
    /// Fails when the keyring is locked, missing or refuses the write.
    pub async fn set(&self, provider: &ProviderName, key: Secret) -> Result<(), AuthError> {
        let name = provider.clone();
        vault::blocking(&self.vault, move |vault| vault.write(&name, &key)).await?;
        // A running step keeps the source it took; the next one reads the new key.
        self.sources().remove(provider);
        Ok(())
    }

    fn sources(&self) -> MutexGuard<'_, HashMap<ProviderName, Arc<KeySource>>> {
        // The map is valid after any panic: each change is one insert or remove.
        self.sources.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for Auth {
    fn default() -> Self {
        Self::new()
    }
}

impl Credentials for Auth {
    fn source(&self, provider: &ProviderName) -> Arc<dyn CredentialSource> {
        let mut sources = self.sources();
        if let Some(source) = sources.get(provider) {
            return Arc::clone(source) as Arc<dyn CredentialSource>;
        }
        let source = Arc::new(KeySource {
            vault: Arc::clone(&self.vault),
            provider: provider.clone(),
            key: OnceCell::new(),
        });
        sources.insert(provider.clone(), Arc::clone(&source));
        source
    }
}

/// One provider's key: read from the keyring once, then kept in memory. A failed read is tried again.
struct KeySource {
    vault: Arc<Vault>,
    provider: ProviderName,
    key: OnceCell<Arc<Secret>>,
}

impl KeySource {
    async fn read(&self) -> Result<Arc<Secret>, CredError> {
        let name = self.provider.clone();
        match vault::blocking(&self.vault, move |vault| vault.read(&name)).await {
            Ok(Some(key)) => Ok(Arc::new(key)),
            Ok(None) => Err(CredError::Missing),
            Err(e) => {
                // The port carries only the kind, so the detail goes to the log.
                tracing::warn!(provider = %self.provider, "{e}");
                Err(e.kind())
            }
        }
    }
}

impl CredentialSource for KeySource {
    fn value(&self) -> KeyFuture<'_> {
        Box::pin(async move { self.key.get_or_try_init(|| self.read()).await.cloned() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_set_key_is_read_back_and_replaced() {
        let store = keyring_core::mock::Store::new().unwrap();
        let auth = Auth::with_vault(Vault::with_store(store));
        let provider: ProviderName = "p".parse().unwrap();

        let missing = auth.source(&provider).value().await;
        assert_eq!(missing.unwrap_err(), CredError::Missing);

        for key in ["k-1", "k-2"] {
            auth.set(&provider, Secret::new(key.to_owned()))
                .await
                .unwrap();
            let read = auth.source(&provider).value().await.unwrap();
            assert_eq!(read.expose(), key);
        }
        // Another provider never sees this key.
        let other = auth.source(&"q".parse().unwrap()).value().await;
        assert_eq!(other.unwrap_err(), CredError::Missing);
    }
}
