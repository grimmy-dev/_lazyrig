//! lazyrig: a lazy, minimal multi-agent harness. This file only wires and picks the exit code.

mod ask;
mod boot;
mod cli;
mod control;
mod git;
mod keys;
mod logging;
mod mcp;
mod provider;
mod sessions;
mod setup;
mod subagents;

use std::{
    env,
    io::{self, IsTerminal, Write},
    path::Path,
    process::ExitCode,
    sync::Arc,
    time::Instant,
};

use anyhow::{Context, anyhow};
use clap::Parser;
use cli::{Cli, Command, ConfigCommand, KeyCommand, McpCommand, ProviderCommand};
use lazyrig_config::Config;
use lazyrig_disk::paths::{self, Project};
use lazyrig_store::StoreError;
use lazyrig_tui::{bells::Bells, clock::Hours, plain, tui};
use tokio::{runtime::Runtime, sync::mpsc};
use tokio_util::sync::CancellationToken;

/// Command slots between the frontend and the control task.
const COMMANDS: usize = 64;
/// Exit code when a task of lazyrig itself broke.
const CRASHED: u8 = 101;
/// Exit code after Ctrl-C or another signal.
const INTERRUPTED: u8 = 130;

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
    let mut cli = Cli::parse();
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

    let code = match (cli.command.take(), &project) {
        // Needs home only, so it works in a folder that is gone.
        (Some(command), _) => run_command(command, &home).await,
        (None, Ok(project)) if cli.resume == Some(None) => match sessions::list(project) {
            Ok(()) => 0,
            Err(e) => refuse(&e, 2),
        },
        (None, Ok(_)) if !cli.plain && !has_terminal() => {
            let why = "the full screen needs a terminal. For a pipe or a script: lazyrig --plain";
            refuse(&anyhow!(why), 2)
        }
        (None, Ok(project)) => chat(project, &cli, started).await,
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

/// Whether the user types here and sees the output.
fn has_terminal() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// How the user wants plain to look. `verbose` is the flag for this run.
fn look(config: &Config, verbose: bool) -> plain::Look {
    plain::Look {
        markdown: config.word("plain.markdown") == Some("light"),
        spacing: config.is_on("plain.spacing"),
        live: config.is_on("plain.live_status"),
        activity: match config.word("plain.tool_activity") {
            Some("calls") => plain::Activity::Calls,
            Some("steps") => plain::Activity::Steps,
            _ if verbose => plain::Activity::Steps,
            _ => plain::Activity::Off,
        },
        change_max: change_max(config),
        blinks: config.is_on("input.cursor_blink"),
        cursor: cursor(config),
        hours: hours(config),
        bells: bells(config),
    }
}

fn cursor(config: &Config) -> plain::Cursor {
    match config.word("input.cursor") {
        Some("bar") => plain::Cursor::Bar,
        Some("underline") => plain::Cursor::Underline,
        _ => plain::Cursor::Block,
    }
}

fn bells(config: &Config) -> Bells {
    Bells {
        approval: config.is_on("notify.approval_bell"),
        completion: config.time_or_off("notify.completion_bell"),
    }
}

/// Most lines of a change that show.
fn change_max(config: &Config) -> usize {
    config.number("chat.diff_preview")
}

fn hours(config: &Config) -> Hours {
    match config.word("chat.time_format") {
        Some("24h") => Hours::TwentyFour,
        _ => Hours::Twelve,
    }
}

/// What a full-screen session of `project` starts with.
fn tui_options(config: &Config, project: &Project, header: String) -> tui::Options {
    let folder = project.dir.file_name().unwrap_or(project.dir.as_os_str());
    tui::Options {
        header,
        // They are on stderr too, but the full screen covers it.
        warnings: config.warnings().to_vec(),
        folder: folder.to_string_lossy().into_owned(),
        hours: hours(config),
        bells: bells(config),
        cursor: cursor(config),
        blinks: config.is_on("input.cursor_blink"),
        is_done_green: config.word("chat.completed_marker") == Some("green"),
        change_max: change_max(config),
    }
}

/// A session, new or resumed, from boot to close. Gives the exit code.
async fn chat(project: &Project, cli: &Cli, started: Instant) -> u8 {
    let root = CancellationToken::new();
    let host = match boot::boot(project, &root, started).await {
        Ok(host) => host,
        Err(e) => return refuse(&e, 2),
    };
    let (open, opened) = match host.open(cli.resume.flatten()) {
        Ok(opened) => opened,
        Err(e @ StoreError::NotFound(_)) => {
            return refuse(&anyhow!("{e}. `lazyrig -r` lists them"), 2);
        }
        Err(e) => return refuse(&e.into(), 2),
    };
    let config = Arc::clone(&host.config);
    let (commands, commands_rx) = mpsc::channel(COMMANDS);
    let control = tokio::spawn(control::run(host, open, commands_rx));

    // `commands` moves in; its drop on return is what ends the control loop.
    let ended = if cli.plain {
        let options = plain::Options {
            header: opened.header,
            usage: cli.usage || config.is_on("plain.token_summary"),
            yes: cli.yes,
        };
        let look = look(&config, cli.verbose);
        let end = plain::run(&options, look, commands, opened.events).await;
        if end.interrupted {
            INTERRUPTED
        } else {
            u8::from(end.last_failed)
        }
    } else {
        let options = tui_options(&config, project, opened.header);
        // A task of its own: a panic in it ends the task, and the session still closes.
        match tokio::spawn(tui::run(options, commands, opened.events)).await {
            Ok(Ok(tui::End::Quit)) => 0,
            Ok(Ok(tui::End::Interrupted)) => INTERRUPTED,
            Ok(Err(e)) => refuse(&anyhow!(e).context("cannot use the terminal"), 2),
            Err(_) => CRASHED,
        }
    };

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
            let plain = if cli.plain { "--plain " } else { "" };
            let line = format!("to go on: lazyrig {plain}-r {}\n", session.id());
            let _ = io::stderr().write_all(line.as_bytes());
        }
        Err(e) => tracing::error!("cannot tell if the session is empty: {e}"),
    }
    // The agent is gone, so no line can follow. The replies are saved already: no exit code for this.
    if let Err(e) = session.close() {
        tracing::error!("session did not close: {e}");
    }

    ended
}
