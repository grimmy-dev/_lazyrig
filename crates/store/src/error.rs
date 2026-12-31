//! What can go wrong with session data. No variant carries message text.

use std::{
    io,
    path::{Path, PathBuf},
};

use crate::SessionId;

/// Why a store call failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// A file or folder could not be used.
    #[error("io failed at {}", .path.display())]
    Io {
        /// The path the call touched.
        path: PathBuf,
        /// The OS error.
        source: io::Error,
    },
    /// `SQLite` refused a call.
    #[error("the session database failed")]
    Db(#[from] rusqlite::Error),
    /// A row holds a value lazyrig never writes.
    #[error("the session database holds an unknown {0}")]
    Corrupt(&'static str),
    /// The project has no such session.
    #[error("this project has no session {0}")]
    NotFound(SessionId),
    /// No subagent can be made: the session is closed, or no free id was found.
    #[error("no subagent can start in this session")]
    NoSubagent,
    /// Another process holds the session.
    #[error("session {id} is open in another lazyrig{}", .pid.map(|pid| format!(" (pid {pid})")).unwrap_or_default())]
    Busy {
        /// The session.
        id: SessionId,
        /// Its holder, when known.
        pid: Option<u32>,
    },
    /// A newer lazyrig wrote the file. This one does not touch it.
    #[error(
        "the session database has version {found}, this lazyrig reads up to {known}; update lazyrig"
    )]
    Newer {
        /// Version in the file.
        found: i32,
        /// Newest version this build knows.
        known: i32,
    },
}

/// Wraps an I/O error with the path it touched.
pub(crate) fn io(path: &Path) -> impl FnOnce(io::Error) -> StoreError + '_ {
    move |source| StoreError::Io {
        path: path.to_path_buf(),
        source,
    }
}
