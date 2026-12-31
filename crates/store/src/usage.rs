//! What a session or the whole project used, added up from its rows.

use lazyrig_core::usage::{ModelUse, Report, ToolUse};
use rusqlite::{Connection, ToSql};

use crate::{Session, Store, StoreError};

impl Session {
    /// What this session used, its subagents included.
    ///
    /// # Errors
    /// Fails when the database cannot be read.
    pub fn usage(&self) -> Result<Report, StoreError> {
        let id = self.id.to_string();
        let own = "WHERE session IN (SELECT id FROM sessions WHERE id = ?1 OR parent = ?1)";
        report(&self.db.lock(), own, &[&id])
    }
}

impl Store {
    /// What every session of the project used.
    ///
    /// # Errors
    /// Fails when the database cannot be read.
    pub fn usage(&self) -> Result<Report, StoreError> {
        report(&self.db.lock(), "WHERE true", &[])
    }
}

/// The rows that `filter` keeps, added up. `filter` is always text of this file.
fn report(
    conn: &Connection,
    filter: &'static str,
    params: &[&dyn ToSql],
) -> Result<Report, StoreError> {
    let count = |n: i64| u64::try_from(n).unwrap_or_default();
    let mut query = conn.prepare(&format!(
        "SELECT provider || '/' || model, count(*), total(input), total(output), total(cache_read)
         FROM messages {filter} AND provider IS NOT NULL
         GROUP BY provider, model ORDER BY total(input) + total(output) DESC, 1"
    ))?;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "`total` gives a float and never fails on a big sum; a count of tokens is whole and not negative"
    )]
    let tokens = |n: f64| n as u64;
    let models = query.query_map(params, |row| {
        Ok(ModelUse {
            model: row.get(0)?,
            turns: count(row.get(1)?),
            input: tokens(row.get(2)?),
            output: tokens(row.get(3)?),
            cache_read: tokens(row.get(4)?),
        })
    })?;
    let models = models.collect::<Result<_, _>>()?;

    let mut query = conn.prepare(&format!(
        "SELECT name, count(*), count(*) FILTER (WHERE status = 'error')
         FROM tools {filter} GROUP BY name ORDER BY count(*) DESC, name"
    ))?;
    let tools = query.query_map(params, |row| {
        Ok(ToolUse {
            name: row.get(0)?,
            calls: count(row.get(1)?),
            failed: count(row.get(2)?),
        })
    })?;
    let tools = tools.collect::<Result<_, _>>()?;
    Ok(Report { models, tools })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use lazyrig_core::{
        ledger::{NewMessage, Role, ToolRecord, Turn, Usage},
        prompt::UsageDelta,
    };
    use lazyrig_ports::Ledger;

    use super::*;
    use crate::session::tests::{start, store};

    fn turn(session: &Session, model: &str, input: u32) {
        let line = |turn, role, usage| NewMessage {
            turn,
            role,
            content: "x".to_owned(),
            digest: None,
            usage,
            duration: None,
        };
        let counts = UsageDelta {
            input,
            output: 1,
            cache_read: 2,
            cache_write: 0,
        };
        let usage = Usage {
            provider: "p".parse().unwrap(),
            model: Arc::from(model),
            counts,
        };
        session.append(line(Turn::New, Role::User, None)).unwrap();
        session
            .append(line(Turn::Same, Role::Assistant, Some(usage)))
            .unwrap();
        for failed in [false, true] {
            session
                .record_tool(ToolRecord {
                    name: "shell",
                    args: "{}",
                    failed,
                    duration: 1,
                    bytes: 1,
                    output: None,
                })
                .unwrap();
        }
    }

    #[test]
    fn a_session_counts_its_own_rows_and_the_project_all() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let (one, two) = (start(&store), start(&store));
        assert_eq!(one.usage().unwrap(), Report::default());
        turn(&one, "m1", 10);
        turn(&one, "m1", u32::MAX);
        turn(&two, "m2", 5);

        let m1 = ModelUse {
            model: "p/m1".into(),
            turns: 2,
            input: 10 + u64::from(u32::MAX),
            output: 2,
            cache_read: 4,
        };
        let shell = |calls| ToolUse {
            name: "shell".into(),
            calls,
            failed: calls / 2,
        };
        let got = one.usage().unwrap();
        assert_eq!((got.models, got.tools), (vec![m1.clone()], vec![shell(4)]));
        let got = store.usage().unwrap();
        assert_eq!((&got.models[0], got.models.len()), (&m1, 2));
        assert_eq!(got.tools, [shell(6)]);
    }
}
