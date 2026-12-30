//! The fold of a session: one summary that stands for its oldest turns. The turns themselves stay.

use lazyrig_core::ledger::ArchiveFold;
use rusqlite::{OptionalExtension, params};

use crate::{Session, StoreError};

impl Session {
    /// The last saved fold, or `None` when the session never needed one.
    ///
    /// # Errors
    /// Fails when the database cannot be read or holds a broken fold.
    pub fn fold(&self) -> Result<Option<ArchiveFold>, StoreError> {
        type Row = (Option<String>, Option<String>, Option<u32>, Option<String>);
        let conn = self.db.lock();
        let mut query = conn.prepare_cached(
            "SELECT archive_fold ->> 'first', archive_fold ->> 'upto', archive_fold ->> 'turns',
                    archive_fold ->> 'text'
             FROM sessions WHERE id = ?1 AND archive_fold IS NOT NULL",
        )?;
        let row = query.query_row([self.id.to_string()], |row| -> rusqlite::Result<Row> {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        });
        let broken = || StoreError::Corrupt("archive fold");
        match row.optional()? {
            None => Ok(None),
            Some((Some(first), Some(upto), Some(turns), Some(text))) => Ok(Some(ArchiveFold {
                first: first.parse().map_err(|_| broken())?,
                upto: upto.parse().map_err(|_| broken())?,
                turns,
                text: text.into(),
            })),
            Some(_) => Err(broken()),
        }
    }

    /// Replaces the fold.
    pub(crate) fn write_fold(&self, fold: &ArchiveFold) -> rusqlite::Result<()> {
        let conn = self.db.lock();
        let mut update = conn.prepare_cached(
            "UPDATE sessions
             SET archive_fold = json_object('first', ?2, 'upto', ?3, 'turns', ?4, 'text', ?5)
             WHERE id = ?1",
        )?;
        update.execute(params![
            self.id.to_string(),
            fold.first.as_str(),
            fold.upto.as_str(),
            fold.turns,
            fold.text,
        ])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use lazyrig_ports::Ledger;

    use super::*;
    use crate::session::tests::{start, store};

    #[test]
    fn the_last_fold_comes_back_whole() {
        let home = tempfile::tempdir().unwrap();
        let session = start(&store(home.path()));
        assert_eq!(session.fold().unwrap(), None);
        let mut last = None;
        for (upto, text) in [("c0000004", "one"), ("c0000009", "it's \"two\"\n→ {}")] {
            let fold = ArchiveFold {
                first: "c0000000".parse().unwrap(),
                upto: upto.parse().unwrap(),
                turns: 5,
                text: text.into(),
            };
            session.save_fold(&fold).unwrap();
            assert_eq!(session.fold().unwrap(), Some(fold.clone()));
            last = Some(fold);
        }

        let set = "UPDATE sessions SET archive_fold = '{}'";
        session.db.lock().execute(set, []).unwrap();
        assert!(matches!(session.fold(), Err(StoreError::Corrupt(_))));
        session.close().unwrap();
        assert!(session.save_fold(&last.unwrap()).is_err());
    }
}
