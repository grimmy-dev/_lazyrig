//! `lazyrig key`: provider keys from the terminal into the OS keyring.

use std::{
    io::{self, IsTerminal},
    path::Path,
    sync::Arc,
};

use anyhow::{Context, bail};
use lazyrig_auth::{Auth, parse_key};
use lazyrig_config::PLUGINS_FILE;
use lazyrig_core::{
    prompt::Retry,
    provider::{ProviderName, ProviderRecord},
    secret::Secret,
};
use lazyrig_ports::{ModelError, Settings};
use lazyrig_providers::Client;

use crate::boot;

/// Read a key for `name`, which the config in `home` declares, check it with the provider and save it. A key that
/// is refused is read again, `tries` times in all.
///
/// # Errors
/// Fails when `name` is not declared, no key is accepted or the keyring does not take it.
pub(crate) async fn set(
    home: &Path,
    name: &ProviderName,
    tries: u8,
    read: fn(&str) -> io::Result<String>,
) -> anyhow::Result<()> {
    let providers = boot::config(home, None)?.providers();
    let Some(provider) = providers.iter().find(|record| record.name == *name) else {
        bail!("{name} is not declared in {PLUGINS_FILE}");
    };
    let auth = Arc::new(Auth::new());
    let client = Client::new(Arc::clone(&auth) as _, Retry::default())?;

    let mut left = tries;
    let key = loop {
        left = left.saturating_sub(1);
        let input = read(&format!("key for {name}")).context("cannot read the key")?;
        match accepted(&client, provider, input).await {
            Ok(key) => break key,
            Err(e) if left > 0 => eprintln!("  {e:#}"),
            Err(e) => return Err(e),
        }
    };
    auth.set(name, key).await?;
    eprintln!("key for {name} saved in the keyring");
    Ok(())
}

/// The key in `input`, unless it cannot be one or the provider refuses it.
async fn accepted(
    client: &Client,
    provider: &ProviderRecord,
    input: String,
) -> anyhow::Result<Secret> {
    let key = parse_key(input)?;
    match client.check_key(provider, &key).await {
        Ok(()) => {}
        Err(e @ ModelError::Auth { .. }) => bail!("{e}; nothing saved"),
        // Offline, or a server with no model list: the key can still be right.
        Err(e) => eprintln!("key not checked: {e}"),
    }
    Ok(key)
}

/// The value for `what`: typed with no echo on a terminal, else from the pipe.
pub(crate) fn typed_or_piped(what: &str) -> io::Result<String> {
    if io::stdin().is_terminal() {
        return typed(what);
    }
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line)
}

/// One line from the terminal with no echo, whatever stdin is.
pub(crate) fn typed(what: &str) -> io::Result<String> {
    rpassword::prompt_password(format!("{what}: "))
}
