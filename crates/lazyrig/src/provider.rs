//! `lazyrig provider`: providers from the registry into `plugins.lua`.

use std::{env, path::Path};

use anyhow::Context;
use lazyrig_config::{NewProvider, PLUGINS_FILE, add_provider};
use lazyrig_core::provider::ProviderName;
use lazyrig_providers::registry;

use crate::keys;

/// Holds the registry's root URL. There is no public registry yet, so it must be set.
const REGISTRY_VAR: &str = "LAZYRIG_REGISTRY";

/// Fetch `name` from the registry, declare it in the `plugins.lua` in `home` and ask for its key.
///
/// # Errors
/// Fails when the registry has no usable record, a settings file cannot be changed, or the key step fails.
pub(crate) async fn add(home: &Path, name: &ProviderName) -> anyhow::Result<()> {
    let base = env::var(REGISTRY_VAR)
        .with_context(|| format!("set {REGISTRY_VAR} to the root URL of a provider registry"))?;
    let record = registry::fetch(&base, name).await?;
    let new = NewProvider {
        name: &record.name,
        dialect: record.dialect,
        base_url: &record.base_url,
        default_model: &record.default_model,
    };
    add_provider(home, &new)?;
    // Shown before the key prompt: this is where the key will go.
    eprintln!("{name} added to {PLUGINS_FILE}: {}", record.base_url);
    keys::set(home, name, 1, keys::typed_or_piped)
        .await
        .with_context(|| format!("{name} has no key yet, run `lazyrig key set {name}`"))
}
