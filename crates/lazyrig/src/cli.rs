//! Command line flags.

use lazyrig_core::provider::ProviderName;
use lazyrig_store::SessionId;

/// lazyrig's flags.
#[derive(clap::Parser)]
#[command(version, about)]
#[expect(clippy::struct_excessive_bools, reason = "one for each flag")]
pub(crate) struct Cli {
    /// Lines in place of the full screen: one stdin line per turn, the reply on stdout.
    #[arg(long)]
    pub plain: bool,

    /// Go on with a session of this project. Without an id, list them.
    #[arg(short, long, value_name = "ID")]
    #[expect(clippy::option_option, reason = "how clap tells `-r` from `-r <id>`")]
    pub resume: Option<Option<SessionId>>,

    /// Show the tokens of each turn.
    #[arg(short, long, requires = "plain")]
    pub usage: bool,

    /// Show what the tools did, one line for each step.
    #[arg(short, long, requires = "plain")]
    pub verbose: bool,

    /// Allow every tool call without a question, dangerous ones too.
    #[arg(long, requires = "plain")]
    pub yes: bool,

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
    /// Manage MCP servers.
    #[command(subcommand)]
    Mcp(McpCommand),
    /// Look at the settings.
    #[command(subcommand)]
    Config(ConfigCommand),
}

/// What to do with the settings.
#[derive(clap::Subcommand)]
pub(crate) enum ConfigCommand {
    /// Print every setting, what passes and its default, with tabs between.
    Schema,
}

/// What to do with an MCP server.
#[derive(clap::Subcommand)]
pub(crate) enum McpCommand {
    /// Save a secret of a server in the OS keyring. Asks for it, or reads it from a pipe.
    Key {
        /// Server name from plugins.lua.
        server: String,
        /// Name of the environment value, from its `secrets`.
        env: String,
    },
}

/// What to do with a provider.
#[derive(clap::Subcommand)]
pub(crate) enum ProviderCommand {
    /// Declare a provider from the registry in plugins.lua, then ask for its key.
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
        /// Provider name from plugins.lua.
        provider: ProviderName,
    },
}
