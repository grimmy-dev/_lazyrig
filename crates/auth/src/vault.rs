//! The only code that calls the keyring. The calls block, so they run through [`blocking`].

use std::sync::{Arc, Mutex, PoisonError};

use keyring_core::{CredentialStore, Entry, Error};
use lazyrig_core::{provider::ProviderName, secret::Secret};
use zeroize::Zeroizing;

use crate::{AuthError, record};

/// Service name of every item.
const SERVICE: &str = "lazyrig";

/// The keyring, opened on first use. A failed open is tried again on the next call.
#[derive(Default)]
pub(crate) struct Vault(Mutex<Option<Arc<CredentialStore>>>);

impl Vault {
    #[cfg(test)]
    pub(crate) fn with_store(store: Arc<CredentialStore>) -> Self {
        Self(Mutex::new(Some(store)))
    }

    /// The key of `provider`, or `None` when none is stored.
    pub(crate) fn read(&self, provider: &ProviderName) -> Result<Option<Secret>, AuthError> {
        match self.entry(provider)?.get_secret() {
            Ok(text) => record::read(&Zeroizing::new(text)).map(Some),
            Err(Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Stores `key` for `provider`, over any old one.
    pub(crate) fn write(&self, provider: &ProviderName, key: &Secret) -> Result<(), AuthError> {
        let text = record::render(key)?;
        Ok(self.entry(provider)?.set_secret(&text)?)
    }

    /// The item of `provider`. Its name follows from the provider, so no config can point at another's key.
    fn entry(&self, provider: &ProviderName) -> Result<Entry, AuthError> {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let store = match &*slot {
            Some(store) => store,
            None => slot.insert(native()?),
        };
        Ok(store.build(SERVICE, &format!("provider/{provider}/api_key"), None)?)
    }
}

/// The keyring of this OS.
#[cfg(target_os = "macos")]
fn native() -> keyring_core::Result<Arc<CredentialStore>> {
    Ok(apple_native_keyring_store::keychain::Store::new()?)
}

/// The keyring of this OS.
#[cfg(not(target_os = "macos"))]
fn native() -> keyring_core::Result<Arc<CredentialStore>> {
    Ok(zbus_secret_service_keyring_store::Store::new()?)
}

/// Runs a keyring call off the async threads: an unlock prompt can hold it for seconds.
pub(crate) async fn blocking<T: Send + 'static>(
    vault: &Arc<Vault>,
    call: impl FnOnce(&Vault) -> Result<T, AuthError> + Send + 'static,
) -> Result<T, AuthError> {
    let vault = Arc::clone(vault);
    tokio::task::spawn_blocking(move || call(&vault))
        .await
        .unwrap_or_else(|_| Err(AuthError::Unavailable("the keyring call crashed".into())))
}
