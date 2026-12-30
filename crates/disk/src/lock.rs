//! One writer at a time in a folder, across processes.

use std::{
    fs::{self, File, TryLockError},
    io,
    path::Path,
    thread,
    time::Duration,
};

use crate::{Error, Result, error::io as at};

/// How often a writer tries, and the pause between two tries: 1 s in all. A write takes a few milliseconds, so a
/// longer wait means that the other process hangs.
const TRIES: u32 = 50;
const PAUSE: Duration = Duration::from_millis(20);

/// Locks the folder `dir`, and makes it when it is not there. The lock ends when the file is dropped. It holds back
/// only others that ask for it, not an editor.
///
/// # Errors
/// [`Error::Io`] when the folder cannot be made or opened, or when another process keeps the lock.
pub fn folder(dir: &Path) -> Result<File> {
    fs::create_dir_all(dir).map_err(|e| at(dir, e))?;
    // The folder and not a file in it: a write replaces the file, and a lock on the old one is worth nothing.
    let folder = File::open(dir).map_err(|e| at(dir, e))?;
    for _ in 0..TRIES {
        match folder.try_lock() {
            Ok(()) => return Ok(folder),
            Err(TryLockError::WouldBlock) => thread::sleep(PAUSE),
            Err(TryLockError::Error(e)) => return Err(at(dir, e)),
        }
    }
    Err(Error::Io {
        path: dir.to_path_buf(),
        source: io::ErrorKind::TimedOut.into(),
    })
}
