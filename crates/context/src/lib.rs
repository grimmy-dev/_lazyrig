//! What the model sees of a session: its stored lines, then the steps of the running turn.

use std::sync::Arc;

use lazyrig_core::{
    ledger::Role,
    prompt::{Msg, Part, Step, ToolResult},
};
use lazyrig_ports::{Context, ContextError};
use lazyrig_store::{Session, StoreError};

/// The messages of one session. Keeps what it has read, so each turn reads only the new lines.
pub struct SessionContext {
    session: Arc<Session>,
    /// Stored lines first, then the running turn's steps.
    messages: Vec<Msg>,
    /// How many of `messages` come from stored lines.
    stored: usize,
    /// Last line read.
    last: i64,
}

impl SessionContext {
    /// The context of `session`. Reads nothing yet.
    #[must_use]
    pub fn new(session: Arc<Session>) -> Self {
        Self {
            session,
            messages: Vec::new(),
            stored: 0,
            last: 0,
        }
    }
}

impl Context for SessionContext {
    fn build(&mut self) -> Result<(), ContextError> {
        let lines = self.session.lines_after(self.last).map_err(source)?;
        // The last turn's steps are in its stored line now.
        self.messages.truncate(self.stored);
        for line in lines {
            self.last = line.id;
            // A turn can end with no text, and some providers refuse an empty message.
            if line.content.is_empty() {
                continue;
            }
            let parts = vec![Part::Text { text: line.content }];
            self.messages.push(match line.role {
                Role::User => Msg::User(parts),
                Role::Assistant => Msg::Assistant(parts),
            });
        }
        self.stored = self.messages.len();
        Ok(())
    }

    fn step(&mut self, step: Step) {
        self.messages.push(Msg::Assistant(step.parts));
    }

    fn feed(&mut self, results: Vec<ToolResult>) {
        self.messages.push(Msg::Tool(results));
    }

    fn messages(&self) -> &[Msg] {
        &self.messages
    }
}

/// The store's error as the port tells it.
#[expect(clippy::needless_pass_by_value, reason = "the shape `map_err` takes")]
fn source(err: StoreError) -> ContextError {
    ContextError::Source(err.to_string().into())
}

#[cfg(test)]
mod tests {
    use lazyrig_core::{
        ledger::{NewMessage, Turn},
        provider::{EntityParams, Generation},
    };
    use lazyrig_disk::paths::Project;
    use lazyrig_ports::Ledger;
    use lazyrig_store::Store;

    use super::*;

    fn text(text: &str) -> Vec<Part> {
        vec![Part::Text {
            text: text.to_owned(),
        }]
    }

    #[test]
    fn a_turn_sees_stored_lines_and_drops_old_steps() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::open(&Project {
            home: home.path().to_path_buf(),
            dir: home.path().to_path_buf(),
            key: "p-1".into(),
        })
        .unwrap();
        let params = EntityParams {
            provider: "p".parse().unwrap(),
            model: "m1".into(),
            generation: Generation::default(),
        };
        let session = Arc::new(store.new_session(&params).unwrap());
        let say = |turn, role, content: &str| {
            let line = NewMessage {
                turn,
                role,
                content: content.to_owned(),
                usage: None,
                duration: None,
            };
            session.append(line).unwrap();
        };
        let mut ctx = SessionContext::new(Arc::clone(&session));

        say(Turn::New, Role::User, "q1");
        ctx.build().unwrap();
        ctx.step(Step {
            parts: text("step"),
            ..Step::default()
        });
        let results = vec![ToolResult {
            call_id: "1".into(),
            text: "r".to_owned(),
        }];
        ctx.feed(results.clone());
        assert_eq!(
            ctx.messages(),
            [
                Msg::User(text("q1")),
                Msg::Assistant(text("step")),
                Msg::Tool(results)
            ]
        );

        say(Turn::Same, Role::Assistant, "a1");
        say(Turn::New, Role::User, "q2");
        say(Turn::Same, Role::Assistant, "");
        say(Turn::New, Role::User, "q3");
        ctx.build().unwrap();
        assert_eq!(
            ctx.messages(),
            [
                Msg::User(text("q1")),
                Msg::Assistant(text("a1")),
                Msg::User(text("q2")),
                Msg::User(text("q3")),
            ]
        );
    }
}
