//! Provider keys and the secrets of MCP servers in the OS keyring. A key rests nowhere else: no file, no environment variable.

mod error;
mod record;
mod vault;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use lazyrig_core::{event::CredError, provider::ProviderName, secret::Secret};
use lazyrig_ports::{CredentialSource, Credentials, KeyFuture, McpSecrets};
use tokio::sync::OnceCell;

pub use error::AuthError;
pub use record::parse_key;
use vault::{Item, Vault};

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
        let item = Item::Provider(provider.clone());
        vault::blocking(&self.vault, move |vault| vault.write(&item, &key)).await?;
        // A running step keeps the source it took; the next one reads the new key.
        self.sources().remove(provider);
        Ok(())
    }

    /// Saves the value for `env` of the MCP server `server`, over any old one. Get `value` from [`parse_key`].
    ///
    /// # Errors
    /// Fails when the keyring is locked, missing or refuses the write.
    pub async fn set_mcp(&self, server: &str, env: &str, value: Secret) -> Result<(), AuthError> {
        let (server, env) = (server.into(), env.into());
        let item = Item::Mcp { server, env };
        vault::blocking(&self.vault, move |vault| vault.write(&item, &value)).await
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

impl McpSecrets for Auth {
    fn mcp_secret(&self, server: &str, env: &str) -> KeyFuture<'static> {
        let vault = Arc::clone(&self.vault);
        let (server, env) = (server.into(), env.into());
        Box::pin(async move { read(&vault, Item::Mcp { server, env }).await })
    }
}

/// Reads one secret. The port carries only the kind of a failure, so the detail goes to the log.
async fn read(vault: &Arc<Vault>, item: Item) -> Result<Arc<Secret>, CredError> {
    let wanted = item.clone();
    match vault::blocking(vault, move |vault| vault.read(&item)).await {
        Ok(Some(key)) => Ok(Arc::new(key)),
        Ok(None) => Err(CredError::Missing),
        Err(e) => {
            tracing::warn!(?wanted, "{e}");
            Err(e.kind())
        }
    }
}

/// One provider's key: read from the keyring once, then kept in memory. A failed read is tried again.
struct KeySource {
    vault: Arc<Vault>,
    provider: ProviderName,
    key: OnceCell<Arc<Secret>>,
}

impl CredentialSource for KeySource {
    fn value(&self) -> KeyFuture<'_> {
        Box::pin(async move {
            {
                let item = || Item::Provider(self.provider.clone());
                let key = self.key.get_or_try_init(|| read(&self.vault, item()));
                key.await.cloned()
            }
        })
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
        // Another provider never sees this key, and no server does.
        let other = auth.source(&"q".parse().unwrap()).value().await;
        assert_eq!(other.unwrap_err(), CredError::Missing);
        let token = Secret::new("t-1".to_owned());
        auth.set_mcp("p", "TOKEN", token).await.unwrap();
        let read = auth.mcp_secret("p", "TOKEN").await.unwrap();
        assert_eq!(read.expose(), "t-1");
        let other = auth.mcp_secret("p", "api_key").await;
        assert_eq!(other.unwrap_err(), CredError::Missing);
    }
}
