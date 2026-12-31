//! The sessions of a project, to pick one from.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{SessionId, Store, StoreError};

/// One session in the list.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Listed {
    /// Its id.
    pub id: SessionId,
    /// The name the user gave it.
    pub name: Option<String>,
    /// When its last line was saved.
    pub used_at: SystemTime,
    /// The start of the first thing the user said, as typed: it can hold line breaks and control characters.
    pub first_line: String,
}

impl Store {
    /// The last used sessions first, at most `max`. One with no message is left out.
    ///
    /// # Errors
    /// Fails when the database cannot be read or holds a bad id or time.
    pub fn sessions(&self, max: u32) -> Result<Vec<Listed>, StoreError> {
        let conn = self.db.lock();
        let mut query = conn.prepare(
            "SELECT id, updated_at, first, name FROM (
                 SELECT id, updated_at, name, (
                     SELECT substr(content, 1, 200) FROM messages
                     WHERE session = sessions.id AND role = 'user' ORDER BY id LIMIT 1
                 ) AS first
                 FROM sessions WHERE kind = 'session'
             ) WHERE first IS NOT NULL ORDER BY updated_at DESC, id DESC LIMIT ?1",
        )?;
        let mut rows = query.query([max])?;
        let mut sessions = Vec::new();
        while let Some(row) = rows.next()? {
            let id = row.get_ref(0)?.as_str().unwrap_or_default().parse();
            let used_ms = u64::try_from(row.get::<_, i64>(1)?);
            let used_ms = used_ms.map_err(|_| StoreError::Corrupt("session time"))?;
            sessions.push(Listed {
                id: id.map_err(|_| StoreError::Corrupt("session id"))?,
                used_at: UNIX_EPOCH + Duration::from_millis(used_ms),
                first_line: row.get(2)?,
                name: row.get(3)?,
            });
        }
        Ok(sessions)
    }
}
