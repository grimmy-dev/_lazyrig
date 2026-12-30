//! The files the model has seen, and the only way a tool changes one: never blind, and never over a change
//! that somebody else made.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use lazyrig_disk::{
    read::{self, Stamp},
    write,
};
use parking_lot::Mutex;

use crate::{error::ToolError, text::check_text_file};

/// How each file looked when the model last read or wrote it, by real path.
#[derive(Default)]
pub(crate) struct Seen(Mutex<HashMap<PathBuf, Stamp>>);

impl Seen {
    /// Notes how `path` looks. Take the stamp before the read, so a change during the read is noticed.
    pub(crate) fn note(&self, path: &Path, stamp: Stamp) {
        self.0.lock().insert(path.to_owned(), stamp);
    }

    /// The bytes of a text file, when the model has seen it and nobody changed it since.
    pub(crate) fn read(&self, path: &Path) -> Result<Vec<u8>, ToolError> {
        check_text_file(path)?;
        if !self.0.lock().contains_key(path) {
            return Err(ToolError::NotRead);
        }
        let bytes = fs::read(path)?;
        // After the read, so these bytes are the ones the model saw.
        self.check(path)?;
        Ok(bytes)
    }

    /// Says whether `path` still looks as the model saw it.
    fn check(&self, path: &Path) -> Result<(), ToolError> {
        let seen = self.0.lock().get(path).copied();
        match seen {
            None => Err(ToolError::NotRead),
            Some(seen) if read::stamp(path)? != seen => Err(ToolError::Changed),
            Some(_) => Ok(()),
        }
    }

    /// Writes over the file at `path`, when nobody changed it since the model saw it.
    pub(crate) fn replace(&self, path: &Path, bytes: &[u8]) -> Result<(), ToolError> {
        // Again, although `read` checked: the compare in between can take long enough for a save.
        self.check(path)?;
        write::atomic(path, bytes).map_err(ToolError::write)?;
        self.note(path, read::stamp(path)?);
        Ok(())
    }

    /// Writes a new file at `path`, and its folders. Fails when something is there by now.
    pub(crate) fn create(&self, path: &Path, bytes: &[u8]) -> Result<(), ToolError> {
        if !write::create_new(path, bytes).map_err(ToolError::write)? {
            return Err(ToolError::Changed);
        }
        self.note(path, read::stamp(path)?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_between_the_read_and_the_write_is_kept() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("a");
        fs::write(&file, "one").unwrap();
        let seen = Seen::default();
        seen.note(&file, read::stamp(&file).unwrap());
        seen.read(&file).unwrap();

        fs::write(&file, "saved by the user").unwrap();

        let got = seen.replace(&file, b"two");
        assert!(matches!(got, Err(ToolError::Changed)), "{got:?}");
        assert_eq!(fs::read(&file).unwrap(), b"saved by the user");
    }
}
