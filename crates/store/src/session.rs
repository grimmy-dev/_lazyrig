//! One open session: its row, its folder and the lock that keeps other processes out.

use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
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

/// Most chars of a session's name.
const NAME_MAX: usize = 128;

/// A session this process holds, until it is dropped. Close it first: a drop closes too, but can only log
/// a failure.
pub struct Session {
    pub(crate) db: Arc<Db>,
    pub(crate) id: SessionId,
    pub(crate) dir: PathBuf,
    /// Number of the next kept output. `None` until the first one.
    pub(crate) next_output: Mutex<Option<u64>>,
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
            Ok(lock) => Ok(Self::held(db, id, dir, lock)),
            Err(e) => {
                // The caller gets the first error; a failed cleanup must not hide it.
                if let Err(cleanup) = remove_empty(&dir) {
                    tracing::warn!(session = %id, "session folder not removed: {cleanup}");
                }
                Err(e)
            }
        }
    }

    /// Takes the lock first, then the row: a session that its holder deletes meanwhile is not found.
    pub(crate) fn resume(
        db: &Arc<Db>,
        sessions: &Path,
        id: SessionId,
        params: &EntityParams,
    ) -> Result<Self, StoreError> {
        let dir = sessions.join(id.to_string());
        let lock = relock(id, &dir.join(LOCK_FILE))?;
        let found = db.lock().execute(
            "UPDATE sessions SET status = 'active', ended_at = NULL, provider = ?2, model = ?3
             WHERE id = ?1 AND kind = 'session'",
            params![id.to_string(), params.provider.as_str(), params.model],
        )?;
        if found == 0 {
            return Err(StoreError::NotFound(id));
        }
        // After a crash its subagents look like they still run. None does: this process has the lock.
        db.lock().execute(
            "UPDATE sessions SET status = 'closed', ended_at = ?2
             WHERE parent = ?1 AND ended_at IS NULL",
            params![id.to_string(), now_ms()],
        )?;
        Ok(Self::held(db, id, dir, lock))
    }

    fn held(db: &Arc<Db>, id: SessionId, dir: PathBuf, lock: File) -> Self {
        Self {
            db: Arc::clone(db),
            id,
            dir,
            next_output: Mutex::new(None),
            closed: Mutex::new(false),
            _lock: lock,
        }
    }

    /// Whether it has no message, so a close leaves nothing of it.
    ///
    /// # Errors
    /// Fails when the database cannot be read.
    pub fn is_empty(&self) -> Result<bool, StoreError> {
        let sql = "SELECT NOT EXISTS (SELECT 1 FROM messages WHERE session = ?1)";
        let conn = self.db.lock();
        Ok(conn.query_row(sql, [self.id.to_string()], |row| row.get(0))?)
    }

    /// Its id.
    #[must_use]
    pub fn id(&self) -> SessionId {
        self.id
    }

    /// Gives it a name, on one line and at most 128 chars. Returns the name as saved, or `None` when nothing of it
    /// can be shown, and then the old one stays.
    ///
    /// # Errors
    /// Fails when the row cannot be written.
    pub fn rename(&self, name: &str) -> Result<Option<String>, StoreError> {
        let clean = name.replace(char::is_control, " ");
        let words: Vec<&str> = clean.split_whitespace().collect();
        let name: String = words.join(" ").chars().take(NAME_MAX).collect();
        if name.is_empty() {
            return Ok(None);
        }
        let sql = "UPDATE sessions SET name = ?2 WHERE id = ?1";
        let row = params![self.id.to_string(), name];
        self.db.lock().execute(sql, row)?;
        Ok(Some(name))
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
                "UPDATE sessions SET status = 'closed', ended_at = ?2
                 WHERE id = ?1 OR parent = ?1 AND ended_at IS NULL",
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

/// Locks the file of an existing session, and puts this pid into it.
fn relock(id: SessionId, path: &Path) -> Result<File, StoreError> {
    let mut file = match OpenOptions::new().read(true).write(true).open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(StoreError::NotFound(id)),
        opened => opened.map_err(error::io(path))?,
    };
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            let mut pid = String::new();
            // Only to help the user, so a holder that has not written it yet is fine.
            let _ = file.read_to_string(&mut pid);
            let pid = pid.parse().ok();
            return Err(StoreError::Busy { id, pid });
        }
        Err(TryLockError::Error(e)) => return Err(error::io(path)(e)),
    }
    file.set_len(0)
        .and_then(|()| write!(file, "{}", process::id()))
        .map_err(error::io(path))?;
    Ok(file)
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
    use lazyrig_core::{
        ledger::{NewMessage, Role, Turn},
        provider::Generation,
    };
    use lazyrig_disk::paths::Project;
    use lazyrig_ports::Ledger;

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

    fn say(session: &Session, role: Role, text: &str) {
        let turn = match role {
            Role::User => Turn::New,
            Role::Assistant => Turn::Same,
        };
        let line = NewMessage {
            turn,
            role,
            content: text.to_owned(),
            digest: None,
            usage: None,
            duration: None,
        };
        session.append(line).unwrap();
    }

    #[test]
    fn a_name_is_one_short_line_and_an_empty_one_changes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let session = start(&store);
        say(&session, Role::User, "q1");
        let listed = || store.sessions(9).unwrap().remove(0).name;
        assert_eq!(listed(), None);
        let got = session.rename("  fix\n the\u{1b}  bug ").unwrap();
        assert_eq!(got.as_deref(), Some("fix the bug"));
        assert_eq!(session.rename("\u{1b} \u{1b}").unwrap(), None);
        assert_eq!(listed(), got);
        let long = session.rename(&"é".repeat(200)).unwrap().unwrap();
        assert_eq!(long.chars().count(), 128);
    }

    #[test]
    fn a_closed_session_goes_on_where_it_ended() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let session = start(&store);
        let id = session.id();
        say(&session, Role::User, "q1");
        say(&session, Role::Assistant, "a1");
        drop(session);

        let now = EntityParams {
            provider: "q".parse().unwrap(),
            model: "m2".into(),
            generation: Generation::default(),
        };
        let session = store.resume(id.to_string().parse().unwrap(), &now).unwrap();
        assert_eq!(rows(&store), ["active"]);
        // One holder at a time, also inside one process.
        let busy = store.resume(id, &now).map(drop);
        let Err(StoreError::Busy { pid, .. }) = busy else {
            panic!("{busy:?}");
        };
        assert_eq!(pid, Some(process::id()));
        say(&session, Role::User, "q2");
        let texts: Vec<_> = session.lines_after(0).unwrap();
        let texts: Vec<_> = texts.iter().map(|line| &*line.content).collect();
        assert_eq!(texts, ["q1", "a1", "q2"]);
        let model: String = store
            .db
            .lock()
            .query_row("SELECT provider || '/' || model FROM sessions", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(model, "q/m2");

        drop(session);
        assert_eq!(rows(&store), ["closed"]);
    }

    #[test]
    fn an_unknown_session_is_not_made() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let params = EntityParams {
            provider: "p".parse().unwrap(),
            model: "m1".into(),
            generation: Generation::default(),
        };
        let got = store.resume(SessionId::mint(), &params).map(drop);
        assert!(matches!(got, Err(StoreError::NotFound(_))), "{got:?}");
        assert!(!home.path().join("data/projects/p-1/sessions").exists());
    }

    #[test]
    fn the_list_has_the_last_used_first_and_no_empty_one() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let (old, new, empty) = (start(&store), start(&store), start(&store));
        say(&new, Role::User, "new one");
        std::thread::sleep(std::time::Duration::from_millis(2));
        say(&old, Role::User, &"é".repeat(500));
        say(&old, Role::User, "later");

        let list = store.sessions(9).unwrap();

        let got: Vec<_> = list.iter().map(|s| (s.id, &*s.first_line)).collect();
        let long = "é".repeat(200);
        assert_eq!(got, [(old.id(), &*long), (new.id(), "new one")]);
        assert!(list[0].used_at >= list[1].used_at);
        assert_eq!(store.sessions(1).unwrap().len(), 1);
        assert!(!old.is_empty().unwrap() && empty.is_empty().unwrap());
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
