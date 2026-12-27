//! One open session: its row, its folder and the lock that keeps other processes out.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process,
    sync::Arc,
};

use lazyrig_core::provider::EntityParams;
use parking_lot::Mutex;
use rusqlite::params;

use crate::{SessionId, StoreError, db::Db, error, now_ms};

/// Lock file in a session folder. Its text is the holder's pid.
const LOCK_FILE: &str = ".lock";

/// A session this process holds, until it is dropped. Close it first: a drop closes too, but can only log
/// a failure.
pub struct Session {
    pub(crate) db: Arc<Db>,
    pub(crate) id: SessionId,
    dir: PathBuf,
    /// Set only when a close went all the way through.
    pub(crate) closed: Mutex<bool>,
    /// The kernel frees the lock when this closes, however the process ends.
    _lock: File,
}

impl Session {
    /// Folder and lock first, then the row, so a visible row always has a holder.
    pub(crate) fn create(
        db: &Arc<Db>,
        sessions: &Path,
        params: &EntityParams,
    ) -> Result<Self, StoreError> {
        let id = SessionId::mint();
        let dir = sessions.join(id.to_string());
        fs::create_dir_all(&dir).map_err(error::io(&dir))?;
        let made = lock(&dir.join(LOCK_FILE)).and_then(|lock| {
            let now = now_ms();
            db.lock().execute(
                "INSERT INTO sessions (id, kind, status, provider, model, created_at, updated_at)
                 VALUES (?1, 'session', 'active', ?2, ?3, ?4, ?4)",
                params![id.to_string(), params.provider.as_str(), params.model, now],
            )?;
            Ok(lock)
        });
        match made {
            Ok(lock) => Ok(Self {
                db: Arc::clone(db),
                id,
                dir,
                closed: Mutex::new(false),
                _lock: lock,
            }),
            Err(e) => {
                // The caller gets the first error; a failed cleanup must not hide it.
                if let Err(cleanup) = remove_empty(&dir) {
                    tracing::warn!(session = %id, "session folder not removed: {cleanup}");
                }
                Err(e)
            }
        }
    }

    /// Its id.
    #[must_use]
    pub fn id(&self) -> SessionId {
        self.id
    }

    /// Ends the session. One with no message leaves nothing on disk. The lock stays until the drop.
    /// A call after a good one does nothing; after a failed one it tries the rest again.
    ///
    /// # Errors
    /// Fails when the row or the empty folder cannot be changed.
    pub fn close(&self) -> Result<(), StoreError> {
        let mut closed = self.closed.lock();
        if *closed {
            return Ok(());
        }
        let id = self.id.to_string();
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        let deleted = tx.execute(
            "DELETE FROM sessions WHERE id = ?1
             AND NOT EXISTS (SELECT 1 FROM messages WHERE session = ?1)",
            [&id],
        )?;
        // No row to update means an earlier try deleted it and then failed on the folder.
        let gone = deleted > 0
            || tx.execute(
                "UPDATE sessions SET status = 'closed', ended_at = ?2 WHERE id = ?1",
                params![id, now_ms()],
            )? == 0;
        tx.commit()?;
        drop(conn);
        if gone {
            remove_empty(&self.dir).map_err(error::io(&self.dir))?;
        }
        *closed = true;
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Err(e) = self.close() {
            tracing::warn!(session = %self.id, "session did not close: {e}");
        }
    }
}

/// Creates and locks the file, then writes this pid into it.
fn lock(path: &Path) -> Result<File, StoreError> {
    let take = || -> io::Result<File> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.try_lock()?;
        write!(file, "{}", process::id())?;
        Ok(file)
    };
    take().map_err(error::io(path))
}

/// Removes a session folder that holds only the lock. Anything else in it makes this fail, not vanish.
fn remove_empty(dir: &Path) -> io::Result<()> {
    match fs::remove_file(dir.join(LOCK_FILE)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    fs::remove_dir(dir)
}

#[cfg(test)]
pub(crate) mod tests {
    use lazyrig_core::provider::Generation;
    use lazyrig_disk::paths::Project;

    use super::*;
    use crate::Store;

    pub(crate) fn store(home: &Path) -> Store {
        Store::open(&Project {
            home: home.to_path_buf(),
            dir: home.to_path_buf(),
            key: "p-1".into(),
        })
        .unwrap()
    }

    pub(crate) fn start(store: &Store) -> Session {
        store
            .new_session(&EntityParams {
                provider: "p".parse().unwrap(),
                model: "m1".into(),
                generation: Generation::default(),
            })
            .unwrap()
    }

    /// Status of each session row.
    fn rows(store: &Store) -> Vec<String> {
        let conn = store.db.lock();
        let mut rows = conn.prepare("SELECT status FROM sessions").unwrap();
        let rows = rows.query_map([], |row| row.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    }

    #[test]
    fn an_empty_session_leaves_nothing() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let session = start(&store);
        assert_eq!(rows(&store), ["active"]);
        let dir = session.dir.clone();
        assert!(dir.ends_with(format!("projects/p-1/sessions/{}", session.id())));

        drop(session);

        assert!(rows(&store).is_empty());
        assert!(!dir.exists());
    }

    #[test]
    fn a_failed_close_can_be_tried_again() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let session = start(&store);
        let stray = session.dir.join("stray");
        fs::write(&stray, "").unwrap();
        assert!(session.close().is_err());

        fs::remove_file(&stray).unwrap();
        session.close().unwrap();

        assert!(!session.dir.exists());
    }

    #[test]
    fn a_used_session_stays_and_is_locked_while_open() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let session = start(&store);
        store
            .db
            .lock()
            .execute(
                "INSERT INTO messages (session, conv, role, at, content) VALUES (?1, 0, 'user', 0, 'hi')",
                [session.id().to_string()],
            )
            .unwrap();
        // A second open file is what another process would have.
        let other = File::open(session.dir.join(LOCK_FILE)).unwrap();
        assert!(other.try_lock().is_err());

        session.close().unwrap();
        session.close().unwrap();
        drop(session);

        assert!(other.try_lock().is_ok());
        assert_eq!(rows(&store), ["closed"]);
    }
}
