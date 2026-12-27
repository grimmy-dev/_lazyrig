//! Command line flags.

use lazyrig_core::provider::ProviderName;

/// lazyrig's flags.
#[derive(clap::Parser)]
#[command(version, about)]
pub(crate) struct Cli {
    /// Line frontend: one stdin line per turn, the reply on stdout.
    #[arg(long)]
    pub plain: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

/// One-shot jobs that start no session.
#[derive(clap::Subcommand)]
pub(crate) enum Command {
    /// Manage provider keys.
    #[command(subcommand)]
    Key(KeyCommand),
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
