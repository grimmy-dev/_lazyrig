//! What can go wrong with session data. No variant carries message text.

use std::{
    io,
    path::{Path, PathBuf},
};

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
