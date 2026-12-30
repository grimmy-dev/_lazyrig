//! `lazyrig key`: provider keys from the terminal into the OS keyring.

use std::{
    io::{self, IsTerminal},
    path::Path,
    sync::Arc,
};

use anyhow::{Context, bail};
use lazyrig_auth::{Auth, parse_key};
use lazyrig_config::INIT_FILE;
use lazyrig_core::{prompt::Retry, provider::ProviderName};
use lazyrig_ports::{ModelError, Settings};
use lazyrig_providers::Client;

use crate::boot;

/// Read a key for `name`, which the config in `home` declares, check it with the provider and save it.
///
/// # Errors
/// Fails when `name` is not declared, the key is refused or the keyring does not take it.
pub(crate) async fn set(home: &Path, name: &ProviderName) -> anyhow::Result<()> {
    let providers = boot::config(home, None)?.providers();
    let Some(provider) = providers.iter().find(|record| record.name == *name) else {
        bail!("{name} is not declared in {INIT_FILE}");
    };
    let key = parse_key(read_line(name).context("cannot read the key")?)?;

    let auth = Arc::new(Auth::new());
    let client = Client::new(Arc::clone(&auth) as _, Retry::default())?;
    match client.check_key(provider, &key).await {
        Ok(()) => {}
        Err(e @ ModelError::Auth { .. }) => bail!("{e}; nothing saved"),
        // Offline, or a server with no model list: the key can still be right.
        Err(e) => eprintln!("key not checked: {e}"),
    }
    auth.set(name, key).await?;
    eprintln!("key for {name} saved in the keyring");
    Ok(())
}

/// One line: typed with no echo on a terminal, else from the pipe.
fn read_line(name: &ProviderName) -> io::Result<String> {
    if io::stdin().is_terminal() {
        return rpassword::prompt_password(format!("key for {name}: "));
    }
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line)
}
