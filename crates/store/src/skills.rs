//! The skills that are loaded in a session. The text is kept too, so an old session goes on as it was.

use rusqlite::{Connection, params};

use crate::{Session, StoreError};

impl Session {
    /// The loaded skills as name and text, in load order.
    ///
    /// # Errors
    /// Fails when the database cannot be read or holds a broken list.
    pub fn skills(&self) -> Result<Vec<(String, String)>, StoreError> {
        read(&self.db.lock(), &self.id.to_string())
    }

    /// Adds a skill. One that is loaded already keeps its place and gets the new text.
    ///
    /// # Errors
    /// Fails when the database cannot be read or written.
    pub fn add_skill(&self, name: &str, text: &str) -> Result<(), StoreError> {
        let id = self.id.to_string();
        // Held to the end, so two loads at once keep both.
        let conn = self.db.lock();
        let mut skills = read(&conn, &id)?;
        match skills.iter_mut().find(|(known, _)| known == name) {
            Some((_, old)) => text.clone_into(old),
            None => skills.push((name.to_owned(), text.to_owned())),
        }
        let list = serde_json::to_string(&skills).map_err(|_| StoreError::Corrupt("skill list"))?;
        let sql = "UPDATE sessions SET skills = ?2 WHERE id = ?1";
        conn.execute(sql, params![id, list])?;
        Ok(())
    }
}

fn read(conn: &Connection, id: &str) -> Result<Vec<(String, String)>, StoreError> {
    let mut query = conn.prepare_cached("SELECT skills FROM sessions WHERE id = ?1")?;
    let list: Option<String> = query.query_row([id], |row| row.get(0))?;
    let list = list.map(|list| serde_json::from_str(&list)).transpose();
    let list = list.map_err(|_| StoreError::Corrupt("skill list"))?;
    Ok(list.unwrap_or_default())
}
