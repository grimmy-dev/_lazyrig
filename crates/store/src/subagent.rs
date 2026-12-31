//! The rows of a subagent. It is a child row of its session, so it goes when the session goes.

use std::sync::Arc;

use lazyrig_core::{
    id::{ConvId, SubagentId},
    ledger::{ArchiveFold, NewMessage, Role, ToolRecord},
    provider::EntityParams,
};
use lazyrig_ports::{Ledger, LedgerError};
use rusqlite::{OptionalExtension, params};

use crate::{Session, StoreError, StoredTurn, db::Db, id, messages, now_ms};

/// How often a new id is tried. Two of the same are rare: there are two billion.
const ID_TRIES: u8 = 3;

/// Where the one turn of a subagent is kept.
pub struct Subagent {
    db: Arc<Db>,
    id: SubagentId,
}

/// What a subagent did, and how far it came.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SubagentTurn {
    /// Its lines and tool calls so far.
    pub turn: StoredTurn,
    /// How far it came.
    pub end: SubagentEnd,
}

/// How far a subagent came.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SubagentEnd {
    /// It still works.
    Running,
    /// It ended with a reply.
    Replied,
    /// The process ended before its reply.
    CutOff,
}

impl Session {
    /// A new subagent of this session, on `params`.
    ///
    /// # Errors
    /// Fails when the row cannot be written, or when the session is closed.
    pub fn new_subagent(&self, params: &EntityParams) -> Result<Subagent, StoreError> {
        // Held to the end, so none starts in a session that closes meanwhile.
        let closed = self.closed.lock();
        for _ in 0..if *closed { 0 } else { ID_TRIES } {
            let id = id::mint_subagent();
            if self.insert_subagent(id, params)? {
                let db = Arc::clone(&self.db);
                return Ok(Subagent { db, id });
            }
        }
        Err(StoreError::NoSubagent)
    }

    /// Writes the row. False when the project has that id already.
    fn insert_subagent(&self, id: SubagentId, params: &EntityParams) -> Result<bool, StoreError> {
        let written = self.db.lock().execute(
            "INSERT OR IGNORE INTO sessions (id, parent, kind, status, provider, model, created_at, updated_at)
             VALUES (?1, ?2, 'subagent', 'active', ?3, ?4, ?5, ?5)",
            params![
                id.as_str(),
                self.id.to_string(),
                params.provider.as_str(),
                params.model,
                now_ms()
            ],
        )?;
        Ok(written > 0)
    }

    /// All that a subagent of this session did, or `None` when there is no such one.
    ///
    /// # Errors
    /// Fails when the database cannot be read or holds an unknown role.
    pub fn subagent_turn(&self, id: SubagentId) -> Result<Option<SubagentTurn>, StoreError> {
        let conn = self.db.lock();
        let sql = "SELECT ended_at IS NULL FROM sessions WHERE id = ?1 AND parent = ?2";
        let row = params![id.as_str(), self.id.to_string()];
        let is_open: Option<bool> = conn.query_row(sql, row, |row| row.get(0)).optional()?;
        let Some(is_open) = is_open else {
            return Ok(None);
        };
        // It has one turn, the first. Its reply is written at the very end.
        let turn = messages::read_turn(&conn, id.as_str(), 0)?;
        Ok(turn.map(|turn| {
            let has_reply = turn.lines.iter().any(|line| line.role == Role::Assistant);
            let end = match (has_reply, is_open) {
                (true, _) => SubagentEnd::Replied,
                (false, true) => SubagentEnd::Running,
                (false, false) => SubagentEnd::CutOff,
            };
            SubagentTurn { turn, end }
        }))
    }
}

impl Subagent {
    /// Its id.
    #[must_use]
    pub fn id(&self) -> SubagentId {
        self.id
    }
}

impl Ledger for Subagent {
    fn append(&self, msg: NewMessage) -> Result<ConvId, LedgerError> {
        messages::append(&self.db, self.id.as_str(), &msg)
    }

    fn record_tool(&self, tool: ToolRecord<'_>) -> Result<(), LedgerError> {
        messages::record_tool(&self.db, self.id.as_str(), &tool)
    }

    fn save_fold(&self, _: &ArchiveFold) -> Result<(), LedgerError> {
        Err(LedgerError::Invalid(
            "a subagent has one turn, so it has no archive".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use lazyrig_core::{
        ledger::{Turn, Usage},
        prompt::UsageDelta,
        provider::Generation,
    };

    use super::*;
    use crate::session::tests::{start, store};

    #[test]
    fn a_subagent_belongs_to_its_session_and_is_no_session_itself() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let (session, other) = (start(&store), start(&store));
        let params = EntityParams {
            provider: "p".parse().unwrap(),
            model: "m2".into(),
            generation: Generation::default(),
        };
        let line = |turn, role, usage| NewMessage {
            turn,
            role,
            content: format!("{role:?}"),
            digest: None,
            usage,
            duration: None,
        };
        session.append(line(Turn::New, Role::User, None)).unwrap();
        let child = session.new_subagent(&params).unwrap();
        child.append(line(Turn::New, Role::User, None)).unwrap();
        let end = |session: &Session, id| session.subagent_turn(id).unwrap().unwrap().end;
        assert_eq!(end(&session, child.id()), SubagentEnd::Running);
        let usage = Usage {
            provider: params.provider.clone(),
            model: "m2".into(),
            counts: UsageDelta {
                input: 7,
                ..UsageDelta::default()
            },
        };
        let reply = line(Turn::Same, Role::Assistant, Some(usage));
        child.append(reply).unwrap();

        let turn = session.subagent_turn(child.id()).unwrap().unwrap();
        assert_eq!(turn.turn.lines[1].content, "Assistant");
        assert_eq!(turn.end, SubagentEnd::Replied);
        assert_eq!(other.subagent_turn(child.id()).unwrap(), None);
        // Its lines are not the session's, its tokens are.
        assert_eq!(session.lines_after(0).unwrap().len(), 1);
        assert_eq!(session.usage().unwrap().models[0].input, 7);
        assert_eq!(store.sessions(9).unwrap().len(), 1);

        // One that was cut off is not taken for a running one when its session goes on.
        let cut = session.new_subagent(&params).unwrap();
        cut.append(line(Turn::New, Role::User, None)).unwrap();
        session.close().unwrap();
        assert!(session.new_subagent(&params).is_err());
        let id = session.id();
        drop(session);
        let session = store.resume(id, &params).unwrap();
        assert_eq!(end(&session, cut.id()), SubagentEnd::CutOff);
    }
}
