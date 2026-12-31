//! Session data on disk: one `SQLite` file per project, and one locked folder per open session.
//! SQL and paths stay in here; a caller sees typed values only.

mod db;
mod error;
mod fold;
mod id;
mod list;
mod messages;
mod redact;
mod session;
mod skills;
mod spool;
mod subagent;
mod todo;
mod usage;

use std::{
    path::PathBuf,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use lazyrig_core::provider::EntityParams;
use lazyrig_disk::paths::Project;

use db::Db;
pub use error::StoreError;
pub use id::{InvalidSessionId, SessionId};
pub use list::Listed;
pub use messages::{Line, StoredCall, StoredTurn};
pub use redact::redact;
pub use session::Session;
pub use spool::Spool;
pub use subagent::{Subagent, SubagentEnd, SubagentTurn};

/// The sessions of one project.
pub struct Store {
    db: Arc<Db>,
    /// Parent of every session folder.
    sessions: PathBuf,
}

impl Store {
    /// Opens the project's data, and creates it on first use. Blocking.
    ///
    /// # Errors
    /// Fails when the file cannot be opened, or a newer lazyrig wrote it.
    pub fn open(project: &Project) -> Result<Self, StoreError> {
        let dir = project.data();
        Ok(Self {
            db: Arc::new(Db::open(&dir, "sessions.db")?),
            sessions: dir.join("sessions"),
        })
    }

    /// Starts a session that runs on `params` and locks it for this process.
    ///
    /// # Errors
    /// Fails when the folder or the row cannot be written. Nothing is left behind.
    pub fn new_session(&self, params: &EntityParams) -> Result<Session, StoreError> {
        Session::create(&self.db, &self.sessions, params)
    }

    /// Opens session `id` again, to go on with `params`, and locks it for this process.
    ///
    /// # Errors
    /// `NotFound` when the project has no such session, `Busy` when another process holds it.
    pub fn resume(&self, id: SessionId, params: &EntityParams) -> Result<Session, StoreError> {
        Session::resume(&self.db, &self.sessions, id, params)
    }
}

/// Now, in milliseconds since 1970.
fn now_ms() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}
