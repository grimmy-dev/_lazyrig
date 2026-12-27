//! lazyrig: a lazy, minimal multi-agent harness. This file only wires and picks the exit code.

mod boot;
mod cli;
mod control;
mod keys;
mod provider;

use std::process::ExitCode;

use clap::Parser;
use cli::{Command, KeyCommand, ProviderCommand};
use lazyrig_tui::plain;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

/// Command slots between the frontend and the control task.
const COMMANDS: usize = 64;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = cli::Cli::parse();
    // Logs go to stderr, so stdout stays model text only.
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(filter)
        .init();

    if let Some(command) = cli.command {
        let done = match command {
            Command::Key(KeyCommand::Set { provider }) => keys::set(&provider).await,
            Command::Provider(ProviderCommand::Add { provider }) => provider::add(&provider).await,
        };
        return match done {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("lazyrig: {e:#}");
                ExitCode::from(1)
            }
        };
    }
    if !cli.plain {
        eprintln!("only --plain is built yet");
        return ExitCode::from(2);
    }

    let root = CancellationToken::new();
    let boot::Booted {
        agent,
        events,
        header,
        session,
    } = match boot::boot(&root) {
        Ok(booted) => booted,
        Err(e) => {
            // `:#` prints the cause too, on the same line.
            eprintln!("lazyrig: {e:#}");
            return ExitCode::from(2);
        }
    };
    let (commands, commands_rx) = mpsc::channel(COMMANDS);
    let control = tokio::spawn(control::run(agent, commands_rx));

    // `commands` moves in; its drop on return is what ends the control loop.
    let options = plain::Options {
        header,
        usage: cli.usage,
    };
    let end = plain::run(&options, commands, events).await;

    match control.await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            tracing::error!(%e, "agent failed");
            return ExitCode::from(101);
        }
        Err(e) => {
            tracing::error!(%e, "control task failed");
            return ExitCode::from(101);
        }
    }

    // The agent is gone, so no line can follow. The replies are saved already: no exit code for this.
    if let Err(e) = session.close() {
        tracing::error!("session did not close: {e}");
    }

    if end.interrupted {
        ExitCode::from(130)
    } else if end.last_failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
