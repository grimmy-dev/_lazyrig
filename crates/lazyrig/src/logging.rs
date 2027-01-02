//! The log file. Nothing here writes to the terminal: that belongs to the frontend.

use std::{
    backtrace::Backtrace, env, fs::DirBuilder, os::unix::fs::DirBuilderExt, panic, path::Path,
};

use anyhow::Context;
use lazyrig_disk::paths::Project;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;

/// Overrides the level, in `tracing` filter syntax. Not `RUST_LOG`, which is often set for another program.
const LEVEL_VAR: &str = "LAZYRIG_LOG";
/// Days kept, one file each.
const DAYS: usize = 3;

/// Sends log lines and panics to a file in [`Project::logs`]. Every line's time is UTC, and so is the date in a file
/// name. Call it once.
///
/// # Errors
/// Fails when the file cannot be made. The run can go on without a log.
pub(crate) fn init(project: &Project, debug: bool) -> anyhow::Result<()> {
    let file = open(&project.logs())?;
    // The MCP library can quote what a server sent.
    let level = if debug {
        "warn,rmcp=off,lazyrig=debug"
    } else {
        "warn,rmcp=off,lazyrig=info"
    };
    let asked = env::var(LEVEL_VAR).ok().map(EnvFilter::try_new);
    let bad = matches!(asked, Some(Err(_)));
    let filter = match asked {
        Some(Ok(filter)) => filter,
        _ => EnvFilter::new(level),
    };
    tracing_subscriber::fmt()
        .with_writer(file)
        .with_ansi(false)
        .with_file(debug)
        .with_line_number(debug)
        .with_env_filter(filter)
        .init();
    if bad {
        tracing::warn!("{LEVEL_VAR} is not a valid filter, using the default");
    }
    log_panics(debug);
    Ok(())
}

/// Today's file, in a folder only this user can open.
fn open(dir: &Path) -> anyhow::Result<RollingFileAppender> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("cannot make {}", dir.display()))?;
    // Written in place, with no buffer thread: the lines before a crash are the ones that matter.
    RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("lazyrig")
        .filename_suffix("log")
        .max_log_files(DAYS)
        .build(dir)
        .with_context(|| format!("cannot open a log in {}", dir.display()))
}

/// Logs where a panic happened, then lets the usual message go to the terminal. Not over a full-screen session: that
/// one ends, and then the user reads where the log is.
fn log_panics(debug: bool) {
    let usual = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let at = info.location().map(ToString::to_string).unwrap_or_default();
        // The panic text stays out: it can quote a message.
        tracing::error!(at, "panic");
        if debug {
            tracing::debug!("{}", Backtrace::force_capture());
        }
        if !lazyrig_tui::tui::is_on() {
            usual(info);
        }
    }));
}
