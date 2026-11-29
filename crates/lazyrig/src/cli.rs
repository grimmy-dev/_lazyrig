//! Command line flags.

/// lazyrig's flags.
#[derive(clap::Parser)]
#[command(version, about)]
pub(crate) struct Cli {
    /// Line frontend: one stdin line per turn, the reply on stdout.
    #[arg(long)]
    pub plain: bool,
}
