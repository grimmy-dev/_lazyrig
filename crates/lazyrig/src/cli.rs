//! Command line flags.

use lazyrig_core::provider::ProviderName;

/// lazyrig's flags.
#[derive(clap::Parser)]
#[command(version, about)]
pub(crate) struct Cli {
    /// Line frontend: one stdin line per turn, the reply on stdout.
    #[arg(long)]
    pub plain: bool,

    /// Show the tokens of each turn.
    #[arg(short, long, requires = "plain")]
    pub usage: bool,

    /// Write more detail to the log.
    #[arg(long, global = true)]
    pub debug: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

/// One-shot jobs that start no session.
#[derive(clap::Subcommand)]
pub(crate) enum Command {
    /// Manage provider keys.
    #[command(subcommand)]
    Key(KeyCommand),
    /// Manage providers.
    #[command(subcommand)]
    Provider(ProviderCommand),
}

/// What to do with a provider.
#[derive(clap::Subcommand)]
pub(crate) enum ProviderCommand {
    /// Declare a provider from the registry in init.lua, then ask for its key.
    Add {
        /// Provider name in the registry.
        provider: ProviderName,
    },
}

/// What to do with a key.
#[derive(clap::Subcommand)]
pub(crate) enum KeyCommand {
    /// Check a key and save it in the OS keyring. Asks for it, or reads it from a pipe.
    Set {
        /// Provider name from init.lua.
        provider: ProviderName,
    },
}
