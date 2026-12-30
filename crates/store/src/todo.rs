//! The step list of a session.

use lazyrig_core::ledger::TodoItem;
use rusqlite::params;

use crate::{Session, StoreError};

impl Session {
    /// The steps, in order. Empty when there is no list.
    ///
    /// # Errors
    /// Fails when the database cannot be read or holds a broken list.
    pub fn todo(&self) -> Result<Vec<TodoItem>, StoreError> {
        let conn = self.db.lock();
        let mut query = conn.prepare_cached("SELECT todo FROM sessions WHERE id = ?1")?;
        let list: Option<String> = query.query_row([self.id.to_string()], |row| row.get(0))?;
        let Some(list) = list else {
            return Ok(Vec::new());
        };
        let list: Vec<(bool, Box<str>)> =
            serde_json::from_str(&list).map_err(|_| StoreError::Corrupt("step list"))?;
        let items = list.into_iter();
        Ok(items.map(|(done, text)| TodoItem { text, done }).collect())
    }

    /// Replaces the list.
    ///
    /// # Errors
    /// Fails when the database cannot be written.
    pub fn save_todo(&self, items: &[TodoItem]) -> Result<(), StoreError> {
        let list: Vec<(bool, &str)> = items.iter().map(|item| (item.done, &*item.text)).collect();
        let list = serde_json::to_string(&list).map_err(|_| StoreError::Corrupt("step list"))?;
        let conn = self.db.lock();
        let mut update = conn.prepare_cached("UPDATE sessions SET todo = ?2 WHERE id = ?1")?;
        update.execute(params![self.id.to_string(), list])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::tests::{start, store};

    #[test]
    fn the_list_comes_back_in_order() {
        let home = tempfile::tempdir().unwrap();
        let session = start(&store(home.path()));
        assert_eq!(session.todo().unwrap(), []);
        let item = |text: &str, done| TodoItem {
            text: text.into(),
            done,
        };
        let list = [item("say \"hi\" → é", true), item("b", false)];
        session.save_todo(&list).unwrap();
        assert_eq!(session.todo().unwrap(), list);
    }
}
