//! The lines of a session: append one, read the new ones.

use lazyrig_core::{
    id::{ConvId, ToolId},
    ledger::{ArchiveFold, NewMessage, Role, ToolRecord, Turn},
};
use lazyrig_ports::{Ledger, LedgerError};
use rusqlite::{Connection, ErrorCode, OptionalExtension, params};

use crate::{Session, StoreError, db::Db, id::numbered, now_ms, redact::redact};

/// Largest line, in bytes. Above any model's context window.
const LINE_MAX: usize = 1 << 20;
/// Most bytes kept of a tool call's arguments.
const ARGS_MAX: usize = 16 << 10;

/// One stored line.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Line {
    /// Its place: grows with each line. Pass the last one to [`Session::lines_after`].
    pub id: i64,
    /// Author.
    pub role: Role,
    /// The turn it belongs to.
    pub conv: ConvId,
    /// What the turn was about, on its assistant line.
    pub digest: Option<String>,
    /// Text, markers included.
    pub content: String,
}

/// One turn, in full.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StoredTurn {
    /// Its lines, oldest first.
    pub lines: Vec<Line>,
    /// Its tool calls, oldest first.
    pub tools: Vec<StoredCall>,
}

/// One finished tool call.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StoredCall {
    /// The tool.
    pub name: String,
    /// Its arguments, cut when they are long.
    pub args: String,
    /// Its kept output, for [`Session::output`].
    pub output: Option<ToolId>,
}

impl Session {
    /// The lines after line `last`, oldest first. `0` gives all of them.
    ///
    /// # Errors
    /// Fails when the database cannot be read or holds an unknown role.
    pub fn lines_after(&self, last: i64) -> Result<Vec<Line>, StoreError> {
        let conn = self.db.lock();
        let mut query = conn.prepare_cached(
            "SELECT id, role, conv, digest, content FROM messages
             WHERE session = ?1 AND id > ?2 ORDER BY id",
        )?;
        read_lines(query.query(params![self.id.to_string(), last])?)
    }

    /// One turn of this session, or `None` when it has no such turn.
    ///
    /// # Errors
    /// Fails when the database cannot be read or holds an unknown role.
    pub fn turn(&self, id: ConvId) -> Result<Option<StoredTurn>, StoreError> {
        read_turn(&self.db.lock(), &self.id.to_string(), conv_number(id))
    }
}

/// Turn `conv` of the session or subagent `id`.
pub(crate) fn read_turn(
    db: &Connection,
    id: &str,
    conv: i64,
) -> Result<Option<StoredTurn>, StoreError> {
    let key = params![id, conv];
    let mut query = db.prepare(
        "SELECT id, role, conv, digest, content FROM messages
         WHERE session = ?1 AND conv = ?2 ORDER BY id",
    )?;
    let lines = read_lines(query.query(key)?)?;
    if lines.is_empty() {
        return Ok(None);
    }
    let mut query = db.prepare(
        "SELECT name, substr(args, 1, 200), output FROM tools
         WHERE session = ?1 AND conv = ?2 ORDER BY id",
    )?;
    let tools = query.query_map(key, |row| {
        let output: Option<String> = row.get(2)?;
        Ok((row.get(0)?, row.get(1)?, output))
    })?;
    let tools = tools.map(|row| {
        let (name, args, output) = row?;
        let output = output.map(|id| id.parse()).transpose();
        let output = output.map_err(|_| StoreError::Corrupt("output id"))?;
        Ok(StoredCall { name, args, output })
    });
    let tools = tools.collect::<Result<_, StoreError>>()?;
    Ok(Some(StoredTurn { lines, tools }))
}

/// Reads rows of id, role, conv, digest and content.
fn read_lines(mut rows: rusqlite::Rows<'_>) -> Result<Vec<Line>, StoreError> {
    let mut lines = Vec::new();
    while let Some(row) = rows.next()? {
        lines.push(Line {
            id: row.get(0)?,
            role: parse_role(row.get_ref(1)?.as_str().unwrap_or_default())?,
            conv: conv_id(row.get(2)?).map_err(|_| StoreError::Corrupt("conv number"))?,
            digest: row.get(3)?,
            content: row.get(4)?,
        });
    }
    Ok(lines)
}

impl Ledger for Session {
    fn append(&self, msg: NewMessage) -> Result<ConvId, LedgerError> {
        // Held to the end, so no line lands in a session that closes meanwhile.
        let closed = self.closed.lock();
        if *closed {
            return Err(LedgerError::Invalid("the session is closed".into()));
        }
        append(&self.db, &self.id.to_string(), &msg)
    }

    fn record_tool(&self, tool: ToolRecord<'_>) -> Result<(), LedgerError> {
        let closed = self.closed.lock();
        if *closed {
            return Err(LedgerError::Invalid("the session is closed".into()));
        }
        record_tool(&self.db, &self.id.to_string(), &tool)
    }

    fn save_fold(&self, fold: &ArchiveFold) -> Result<(), LedgerError> {
        let closed = self.closed.lock();
        if *closed {
            return Err(LedgerError::Invalid("the session is closed".into()));
        }
        self.write_fold(fold).map_err(ledger_error)
    }
}

/// Saves a line of the session or subagent `id`.
pub(crate) fn append(db: &Db, id: &str, msg: &NewMessage) -> Result<ConvId, LedgerError> {
    check(msg)?;
    insert(db, id, msg).map_err(ledger_error)?
}

/// Saves a tool call in the last conv of the session or subagent `id`.
pub(crate) fn record_tool(db: &Db, id: &str, tool: &ToolRecord<'_>) -> Result<(), LedgerError> {
    let status = if tool.failed { "error" } else { "success" };
    let args = redact(&tool.args[..tool.args.floor_char_boundary(ARGS_MAX)]);
    // The conv comes from the last line, so a call before any line writes no row.
    let written = db
        .lock()
        .prepare_cached(
            "INSERT INTO tools (session, conv, name, status, at, duration, bytes, args, output)
             SELECT session, conv, ?2, ?3, ?4, ?5, ?6, ?7, ?8 FROM messages
             WHERE session = ?1 ORDER BY id DESC LIMIT 1",
        )
        .and_then(|mut insert| {
            insert.execute(params![
                id,
                tool.name,
                status,
                now_ms(),
                tool.duration,
                i64::try_from(tool.bytes).unwrap_or(i64::MAX),
                args,
                tool.output.as_ref().map(ToolId::as_str),
            ])
        })
        .map_err(ledger_error)?;
    if written == 0 {
        return Err(LedgerError::Invalid("no conv to join".into()));
    }
    Ok(())
}

/// The rules a line must keep, checked before any write.
fn check(msg: &NewMessage) -> Result<(), LedgerError> {
    let has_reply_facts = msg.digest.is_some() || msg.usage.is_some() || msg.duration.is_some();
    if msg.role == Role::User && has_reply_facts {
        let why = "a user line has no digest, no usage and no duration";
        return Err(LedgerError::Invalid(why.into()));
    }
    let bytes = msg.content.len();
    if bytes > LINE_MAX {
        let max = LINE_MAX;
        return Err(LedgerError::TooLarge { bytes, max });
    }
    Ok(())
}

/// Writes the line and the session's time in one transaction. The outer error is SQLite's, the inner one a
/// refusal; both leave nothing written.
fn insert(db: &Db, id: &str, msg: &NewMessage) -> rusqlite::Result<Result<ConvId, LedgerError>> {
    let now = now_ms();
    let mut db = db.lock();
    let tx = db.transaction()?;
    let last: Option<i64> = tx
        .prepare_cached("SELECT conv FROM messages WHERE session = ?1 ORDER BY id DESC LIMIT 1")?
        .query_row([id], |row| row.get(0))
        .optional()?;
    let conv = match (msg.turn, last) {
        (Turn::New, None) => 0,
        (Turn::New, Some(last)) => last.saturating_add(1),
        (Turn::Same, Some(last)) => last,
        (Turn::Same, None) => {
            return Ok(Err(LedgerError::Invalid("no conv to join".into())));
        }
    };
    // Checked before the write: the file can hold a number lazyrig never gave.
    let conv_id = match conv_id(conv) {
        Ok(conv_id) => conv_id,
        Err(e) => return Ok(Err(e)),
    };
    let usage = msg.usage.as_ref();
    tx.prepare_cached(
        "INSERT INTO messages (session, conv, role, at, duration, provider, model,
                               input, output, cache_read, cache_write, digest, content)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
    )?
    .execute(params![
        id,
        conv,
        role_text(msg.role),
        now,
        msg.duration,
        usage.map(|u| u.provider.as_str()),
        usage.map(|u| &*u.model),
        usage.map(|u| u.counts.input),
        usage.map(|u| u.counts.output),
        usage.map(|u| u.counts.cache_read),
        usage.map(|u| u.counts.cache_write),
        msg.digest,
        msg.content,
    ])?;
    tx.prepare_cached("UPDATE sessions SET updated_at = ?2 WHERE id = ?1")?
        .execute(params![id, now])?;
    tx.commit()?;
    Ok(Ok(conv_id))
}

/// The conv's number as an id: `0` is `c0000000`.
fn conv_id(conv: i64) -> Result<ConvId, LedgerError> {
    let number = u64::try_from(conv).ok();
    number
        .and_then(|number| numbered(b'c', number))
        .ok_or_else(|| LedgerError::Corrupt("conv number out of range".into()))
}

/// The number behind an id from [`conv_id`].
fn conv_number(id: ConvId) -> i64 {
    // Seven base 36 digits always fit.
    i64::from_str_radix(&id.to_string()[1..], 36).unwrap_or(-1)
}

/// The role as stored.
fn role_text(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
    }
}

/// The role from its stored text.
fn parse_role(text: &str) -> Result<Role, StoreError> {
    match text {
        "user" => Ok(Role::User),
        "assistant" => Ok(Role::Assistant),
        _ => Err(StoreError::Corrupt("role")),
    }
}

/// SQLite's error as the port tells it. Its text names tables and codes, never a stored value.
#[expect(clippy::needless_pass_by_value, reason = "the shape `map_err` takes")]
fn ledger_error(err: rusqlite::Error) -> LedgerError {
    let detail = err.to_string().into();
    match err.sqlite_error_code() {
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => LedgerError::Corrupt(detail),
        _ => LedgerError::Io(detail),
    }
}

#[cfg(test)]
mod tests {
    use lazyrig_core::{ledger::Usage, prompt::UsageDelta};

    use super::*;
    use crate::session::tests::{start, store};

    fn line(turn: Turn, role: Role, content: &str) -> NewMessage {
        NewMessage {
            turn,
            role,
            content: content.to_owned(),
            digest: None,
            usage: None,
            duration: None,
        }
    }

    #[test]
    fn lines_come_back_in_order_and_convs_count_up() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let (session, other) = (start(&store), start(&store));
        let mut convs = Vec::new();
        for (turn, role, text) in [
            (Turn::New, Role::User, "q1"),
            (Turn::Same, Role::Assistant, "a1"),
            (Turn::New, Role::User, "q2"),
        ] {
            convs.push(session.append(line(turn, role, text)).unwrap().to_string());
            other.append(line(Turn::New, Role::User, "x")).unwrap();
        }

        assert_eq!(convs, ["c0000000", "c0000000", "c0000001"]);
        let lines = session.lines_after(0).unwrap();
        let texts: Vec<_> = lines.iter().map(|l| (l.role, l.content.as_str())).collect();
        assert_eq!(
            texts,
            [
                (Role::User, "q1"),
                (Role::Assistant, "a1"),
                (Role::User, "q2")
            ]
        );
        assert_eq!(session.lines_after(lines[1].id).unwrap(), lines[2..]);
    }

    #[test]
    fn a_turn_comes_back_whole_with_its_digest_and_tools() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let (session, other) = (start(&store), start(&store));
        other.append(line(Turn::New, Role::User, "other")).unwrap();
        // Past one digit, so the id is more than its last one.
        for n in 0..40 {
            session
                .append(line(Turn::New, Role::User, &format!("q{n}")))
                .unwrap();
        }
        let tool = ToolRecord {
            name: "look",
            args: &format!("token=abcdefgh1 {}", "x".repeat(300)),
            failed: false,
            duration: 1,
            bytes: 1,
            output: Some("t0000003".parse().unwrap()),
        };
        session.record_tool(tool).unwrap();
        let mut reply = line(Turn::Same, Role::Assistant, "a39");
        reply.digest = Some("q → a".into());
        let id = session.append(reply).unwrap();

        let turn = session.turn(id).unwrap().unwrap();
        let texts: Vec<_> = turn.lines.iter().map(|l| (l.conv, &*l.content)).collect();
        assert_eq!(texts, [(id, "q39"), (id, "a39")]);
        assert_eq!(turn.lines[1].digest.as_deref(), Some("q → a"));
        let call = StoredCall {
            name: "look".to_owned(),
            args: format!("token=[redacted] {}", "x".repeat(183)),
            output: tool.output,
        };
        assert_eq!(turn.tools, [call]);
        assert_eq!(session.turn("czzzzzzz".parse().unwrap()).unwrap(), None);
        assert_eq!(other.turn(id).unwrap(), None);
    }

    #[test]
    fn a_tool_call_joins_the_last_conv() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let session = start(&store);
        let args = "é".repeat(ARGS_MAX);
        let tool = ToolRecord {
            name: "read_file",
            args: &args,
            failed: true,
            duration: 3,
            bytes: 10,
            output: None,
        };
        assert!(matches!(
            session.record_tool(tool),
            Err(LedgerError::Invalid(_))
        ));

        for _ in 0..2 {
            session.append(line(Turn::New, Role::User, "q")).unwrap();
        }
        session.record_tool(tool).unwrap();

        let sql = "SELECT conv, name, status, length(CAST(args AS BLOB)) FROM tools";
        let row: (i64, String, String, i64) = store
            .db
            .lock()
            .query_row(sql, [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap();
        assert_eq!(row, (1, "read_file".into(), "error".into(), 16 << 10));
    }

    #[test]
    fn a_bad_line_is_refused_and_not_stored() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let session = start(&store);
        let mut with_usage = line(Turn::New, Role::User, "q");
        with_usage.usage = Some(Usage {
            provider: "p".parse().unwrap(),
            model: "m1".into(),
            counts: UsageDelta::default(),
        });

        let invalid = |msg| matches!(session.append(msg), Err(LedgerError::Invalid(_)));
        assert!(invalid(with_usage));
        assert!(invalid(line(Turn::Same, Role::Assistant, "a")));
        let big = line(Turn::New, Role::User, &"x".repeat(LINE_MAX + 1));
        assert!(matches!(
            session.append(big),
            Err(LedgerError::TooLarge { .. })
        ));
        assert!(session.lines_after(0).unwrap().is_empty());

        session.append(line(Turn::New, Role::User, "q")).unwrap();
        session.close().unwrap();
        assert!(invalid(line(Turn::New, Role::User, "late")));
        let tool = ToolRecord {
            name: "t",
            args: "{}",
            failed: false,
            duration: 0,
            bytes: 0,
            output: None,
        };
        assert!(matches!(
            session.record_tool(tool),
            Err(LedgerError::Invalid(_))
        ));
    }

    #[test]
    fn a_damaged_conv_number_stops_the_write() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let session = start(&store);
        session.append(line(Turn::New, Role::User, "q")).unwrap();
        for (damaged, turn) in [(-1, Turn::Same), (i64::MAX, Turn::New)] {
            let sql = "UPDATE messages SET conv = ?1";
            store.db.lock().execute(sql, [damaged]).unwrap();

            let got = session.append(line(turn, Role::Assistant, "a"));

            assert!(matches!(got, Err(LedgerError::Corrupt(_))), "{got:?}");
            let sql = "SELECT count(*) FROM messages";
            let count = store
                .db
                .lock()
                .query_row(sql, [], |row| row.get::<_, i64>(0));
            assert_eq!(count.unwrap(), 1);
        }
    }

    #[test]
    fn conv_ids_are_base36() {
        assert_eq!(conv_id(35).unwrap().as_str(), "c000000z");
        assert_eq!(conv_id(36).unwrap().as_str(), "c0000010");
        assert!(conv_id(36_i64.pow(7)).is_err());
        assert!(conv_id(-1).is_err());
    }
}
