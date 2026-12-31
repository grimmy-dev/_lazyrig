//! The one connection of this process: open, settings and schema steps.

use std::{
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::Duration,
};

use parking_lot::{Mutex, MutexGuard};
use rusqlite::{Connection, TransactionBehavior, config::DbConfig};

use crate::{StoreError, error::io};

/// How long a call waits for another lazyrig's write.
const BUSY_MAX: Duration = Duration::from_secs(5);
/// Newest schema this build knows: the version of the last step.
const VERSION: i32 = 7;
/// Schema steps by version. The file's `user_version` is the last one it has.
const STEPS: [(i32, &str); 7] = [
    (1, include_str!("schema.sql")),
    (2, include_str!("schema_2.sql")),
    (3, include_str!("schema_3.sql")),
    (4, include_str!("schema_4.sql")),
    (5, include_str!("schema_5.sql")),
    (6, include_str!("schema_6.sql")),
    (VERSION, include_str!("schema_7.sql")),
];

/// The open database.
pub(crate) struct Db(Mutex<Connection>);

impl Db {
    /// Opens `file` in `dir`, readable by this user only, and brings its schema up to date.
    pub(crate) fn open(dir: &Path, file: &str) -> Result<Self, StoreError> {
        fs::create_dir_all(dir).map_err(io(dir))?;
        // One opener at a time, across processes: the switch to WAL fails at once when two do it, whatever
        // the busy timeout. Freed when this function returns.
        let turn = File::open(dir).map_err(io(dir))?;
        turn.lock().map_err(io(dir))?;

        let path = &dir.join(file);
        // Created here for its mode: SQLite would use the umask, and gives its side files the same mode.
        let made = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path);
        match made {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(io(path)(e)),
            _ => {}
        }

        let mut conn = Connection::open(path)?;
        conn.busy_timeout(BUSY_MAX)?;
        // Before the settings below: they change the file.
        check_version(&conn)?;
        // Works only before the first table; on a used file it does nothing.
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
        // A power cut can lose the last seconds, never the file. A crash of lazyrig loses nothing.
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "trusted_schema", false)?;
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
        migrate(&mut conn)?;
        Ok(Self(Mutex::new(conn)))
    }

    /// The connection. Do not keep rows past the guard: an open read stops the WAL from shrinking.
    pub(crate) fn lock(&self) -> MutexGuard<'_, Connection> {
        self.0.lock()
    }
}

/// The schema version of the file, or an error when a newer lazyrig wrote it.
fn check_version(conn: &Connection) -> Result<i32, StoreError> {
    let found = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if found > VERSION {
        let known = VERSION;
        return Err(StoreError::Newer { found, known });
    }
    Ok(found)
}

/// Runs the steps the file does not have, all or none.
fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    // Takes the write lock before the read, so two processes cannot both run a step.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found = check_version(&tx)?;
    for (version, step) in STEPS {
        if version > found {
            tx.execute_batch(step)?;
            tx.pragma_update(None, "user_version", version)?;
        }
    }
    Ok(tx.commit()?)
}

#[cfg(test)]
mod tests {
    use std::{os::unix::fs::PermissionsExt, thread};

    use super::*;

    #[test]
    fn many_can_open_a_new_file_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().join("p");

        thread::scope(|s| {
            let opens: Vec<_> = (0..8)
                .map(|_| s.spawn(|| Db::open(&dir, "s.db").map(drop)))
                .collect();
            for open in opens {
                open.join().unwrap().unwrap();
            }
        });

        let db = Db::open(&dir, "s.db").unwrap();
        let conn = db.lock();
        let pragma = |name| -> String {
            conn.pragma_query_value(None, name, |row| {
                row.get::<_, rusqlite::types::Value>(0).map(|v| match v {
                    rusqlite::types::Value::Integer(n) => n.to_string(),
                    rusqlite::types::Value::Text(t) => t,
                    other => format!("{other:?}"),
                })
            })
            .unwrap()
        };
        assert_eq!(pragma("journal_mode"), "wal");
        assert_eq!(pragma("auto_vacuum"), "2");
        assert_eq!(pragma("foreign_keys"), "1");
        assert_eq!(pragma("user_version"), VERSION.to_string());
        let mode = fs::metadata(dir.join("s.db")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn an_old_file_gets_the_new_steps_and_keeps_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        let old = Connection::open(dir.path().join("s.db")).unwrap();
        old.execute_batch(STEPS[0].1).unwrap();
        old.pragma_update(None, "user_version", 1).unwrap();
        let row = "INSERT INTO sessions VALUES ('a', NULL, 'session', 'closed', 'p', 'm', 0, 0, 0)";
        old.execute(row, []).unwrap();
        drop(old);

        let db = Db::open(dir.path(), "s.db").unwrap();

        let count = |table| -> i64 {
            let sql = format!("SELECT count(*) FROM {table}");
            db.lock().query_row(&sql, [], |row| row.get(0)).unwrap()
        };
        assert_eq!((count("sessions"), count("tools")), (1, 0));
    }

    #[test]
    fn a_newer_file_is_refused_and_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        let set = |v: i32| {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", v).unwrap();
        };
        set(99);

        let got = Db::open(dir.path(), "s.db").map(drop);

        assert!(
            matches!(got, Err(StoreError::Newer { found: 99, .. })),
            "{got:?}"
        );
        let conn = Connection::open(&path).unwrap();
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        let journal: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        assert_eq!((version, journal.as_str()), (99, "delete"));
    }
}
