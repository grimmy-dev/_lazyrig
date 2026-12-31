//! The project's sessions, to pick one.

use std::{
    io::{self, Write},
    time::SystemTime,
};

use lazyrig_disk::paths::Project;
use lazyrig_store::{SessionId, Store, StoreError};
use lazyrig_tui::{panels, protocol::SessionRow};

/// Most sessions shown.
const SHOWN_MAX: u32 = 20;

/// The last used sessions. `open` is the one of this run.
///
/// # Errors
/// Fails when the project's data cannot be read.
pub(crate) fn rows(store: &Store, open: Option<SessionId>) -> Result<Vec<SessionRow>, StoreError> {
    let listed = store.sessions(SHOWN_MAX)?.into_iter();
    let rows = listed.map(|session| SessionRow {
        id: session.id.to_string().into(),
        used_at: session.used_at,
        title: session.name.unwrap_or(session.first_line).into(),
        is_open: Some(session.id) == open,
    });
    Ok(rows.collect())
}

/// `-r` without an id: prints the last used sessions, one per line. They go to stdout, so a script can read the
/// ids.
///
/// # Errors
/// Fails when the project's data cannot be read, or stdout is closed.
pub(crate) fn list(project: &Project) -> anyhow::Result<()> {
    let rows = rows(&Store::open(project)?, None)?;
    let lines = panels::sessions(&rows, SystemTime::now());
    if rows.is_empty() {
        for line in lines {
            eprintln!("{line}");
        }
        return Ok(());
    }
    let mut out = io::stdout().lock();
    for line in lines {
        writeln!(out, "{line}")?;
    }
    Ok(())
}
