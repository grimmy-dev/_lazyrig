//! `lazyrig mcp key`: a secret of an MCP server from the terminal into the OS keyring.

use std::path::Path;

use anyhow::{Context, bail};
use lazyrig_auth::{Auth, parse_key};
use lazyrig_config::PLUGINS_FILE;

use crate::{boot, keys};

/// Read the value for `env` of `server`, which the config in `home` declares, and save it.
///
/// # Errors
/// Fails when the server is not declared or does not list `env`, or when the keyring does not take the value.
pub(crate) async fn set_key(home: &Path, server: &str, env: &str) -> anyhow::Result<()> {
    let config = boot::config(home, None)?;
    let declared = config.servers().iter().find(|s| *s.name == *server);
    let Some(declared) = declared else {
        bail!("no server with that name is declared in {PLUGINS_FILE}");
    };
    if !declared.secrets.iter().any(|name| **name == *env) {
        // Not shown: the value itself can be here by mistake.
        bail!("that server has no such name in its secrets in {PLUGINS_FILE}");
    }
    let value = keys::typed_or_piped(&format!("{env} of {server}"));
    let value = parse_key(value.context("cannot read the value")?)?;
    Auth::new().set_mcp(server, env, value).await?;
    eprintln!("{env} of {server} saved in the keyring");
    Ok(())
}
