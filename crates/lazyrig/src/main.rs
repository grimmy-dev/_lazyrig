//! lazyrig: a lazy, minimal multi-agent harness. This file only wires and picks the exit code.

mod ask;
mod boot;
mod cli;
mod control;
mod keys;
mod logging;
mod mcp;
mod provider;
mod sessions;
mod setup;
mod subagents;

use std::{
    env,
    io::{self, Write},
    path::Path,
    process::ExitCode,
    time::Instant,
};

use anyhow::{Context, anyhow};
use clap::Parser;
use cli::{Cli, Command, ConfigCommand, KeyCommand, McpCommand, ProviderCommand};
use lazyrig_config::Config;
use lazyrig_disk::paths::{self, Project};
use lazyrig_store::{SessionId, StoreError};
use lazyrig_tui::plain;
use tokio::{runtime::Runtime, sync::mpsc};
use tokio_util::sync::CancellationToken;

/// Command slots between the frontend and the control task.
const COMMANDS: usize = 64;
/// Exit code when a task of lazyrig itself broke.
const CRASHED: u8 = 101;

fn main() -> ExitCode {
    let started = Instant::now();
    let runtime = match Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => return ExitCode::from(refuse(&e.into(), CRASHED)),
    };
    let code = runtime.block_on(run(started));
    // Nothing can stop a read of stdin. To wait for it would hang the exit until the user presses Enter.
    runtime.shutdown_background();
    code
}

/// The whole run, from the flags to the exit code.
async fn run(started: Instant) -> ExitCode {
    let cli = Cli::parse();
    let home = match paths::ensure_home() {
        Ok(home) => home,
        Err(e) => return ExitCode::from(refuse(&e.into(), 2)),
    };
    let project = project();
    let logged = match &project {
        Ok(project) => logging::init(project, cli.debug),
        Err(_) => Ok(()),
    };
    if let Err(e) = logged {
        eprintln!("lazyrig: no log for this run: {e:#}");
    }

    let code = match (cli.command, &project) {
        // Needs home only, so it works in a folder that is gone.
        (Some(command), _) => run_command(command, &home).await,
        (None, Ok(project)) if cli.resume == Some(None) => match sessions::list(project) {
            Ok(()) => 0,
            Err(e) => refuse(&e, 2),
        },
        (None, _) if !cli.plain => {
            eprintln!("only --plain is built yet");
            2
        }
        (None, Ok(project)) => {
            let options = plain::Options {
                header: String::new(),
                usage: cli.usage,
                yes: cli.yes,
            };
            chat(project, cli.resume.flatten(), options, cli.verbose, started).await
        }
        (None, Err(e)) => refuse(e, 2),
    };

    tracing::info!(code, uptime = ?started.elapsed(), "exit");
    if let (CRASHED, Ok(project)) = (code, &project) {
        eprintln!("lazyrig crashed · log: {}", project.logs().display());
    }
    ExitCode::from(code)
}

/// The project of the current folder.
fn project() -> anyhow::Result<Project> {
    let cwd = env::current_dir().context("cannot read the current folder")?;
    Ok(paths::project(&cwd)?)
}

/// Tells the user why lazyrig stops, and gives `code` back.
fn refuse(err: &anyhow::Error, code: u8) -> u8 {
    // `:#` prints the cause too, on the same line.
    eprintln!("lazyrig: {err:#}");
    code
}

/// A one-shot job. Gives the exit code.
async fn run_command(command: Command, home: &Path) -> u8 {
    let done = match command {
        Command::Key(KeyCommand::Set { provider }) => {
            keys::set(home, &provider, 1, keys::typed_or_piped).await
        }
        Command::Provider(ProviderCommand::Add { provider }) => {
            provider::add(home, &provider).await
        }
        Command::Mcp(McpCommand::Key { server, env }) => mcp::set_key(home, &server, &env).await,
        // Not `print!`: it would panic when the reader of a pipe is gone.
        Command::Config(ConfigCommand::Schema) => io::stdout()
            .write_all(lazyrig_config::schema().as_bytes())
            .context("cannot print the settings"),
    };
    match done {
        Ok(()) => 0,
        Err(e) => refuse(&e, 1),
    }
}

/// How the user wants plain to look. `verbose` is the flag for this run.
fn look(config: &Config, verbose: bool) -> plain::Look {
    plain::Look {
        markdown: config.word("plain.markdown") == Some("light"),
        spacing: config.is_on("plain.spacing"),
        live: config.is_on("plain.live_status"),
        calls: verbose || config.word("plain.tool_activity") == Some("calls"),
        blinks: config.is_on("input.cursor_blink"),
        cursor: match config.word("input.cursor") {
            Some("bar") => plain::Cursor::Bar,
            Some("underline") => plain::Cursor::Underline,
            _ => plain::Cursor::Block,
        },
    }
}

/// A plain session, new or resumed, from boot to close. Gives the exit code.
async fn chat(
    project: &Project,
    resume: Option<SessionId>,
    mut options: plain::Options,
    verbose: bool,
    started: Instant,
) -> u8 {
    let root = CancellationToken::new();
    let host = match boot::boot(project, &root, started).await {
        Ok(host) => host,
        Err(e) => return refuse(&e, 2),
    };
    let (open, opened) = match host.open(resume) {
        Ok(opened) => opened,
        Err(e @ StoreError::NotFound(_)) => {
            return refuse(&anyhow!("{e}. `lazyrig -r` lists them"), 2);
        }
        Err(e) => return refuse(&e.into(), 2),
    };
    let look = look(&host.config, verbose);
    options.usage |= host.config.is_on("plain.token_summary");
    let (commands, commands_rx) = mpsc::channel(COMMANDS);
    let control = tokio::spawn(control::run(host, open, commands_rx));

    // `commands` moves in; its drop on return is what ends the control loop.
    options.header = opened.header;
    let end = plain::run(&options, look, commands, opened.events).await;

    let session = match control.await {
        Ok(Ok(session)) => session,
        Ok(Err(e)) => {
            tracing::error!(%e, "agent failed");
            return CRASHED;
        }
        Err(e) => {
            tracing::error!(%e, "control task failed");
            return CRASHED;
        }
    };

    // An empty session is gone after the close.
    match session.is_empty() {
        Ok(true) => {}
        // The terminal can be gone, and `eprintln!` would panic then.
        Ok(false) => {
            let line = format!("to go on: lazyrig --plain -r {}\n", session.id());
            let _ = io::stderr().write_all(line.as_bytes());
        }
        Err(e) => tracing::error!("cannot tell if the session is empty: {e}"),
    }
    // The agent is gone, so no line can follow. The replies are saved already: no exit code for this.
    if let Err(e) = session.close() {
        tracing::error!("session did not close: {e}");
    }

    if end.interrupted {
        130
    } else {
        u8::from(end.last_failed)
    }
}
