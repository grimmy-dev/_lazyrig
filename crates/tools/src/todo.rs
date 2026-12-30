//! `write_todos` and `complete_todos`: the model's own step list. The first step that is not done is the active
//! one, so nobody has to say so.

use std::sync::Arc;

use lazyrig_core::{
    ledger::{TodoItem, todo_lines},
    prompt::ToolDef,
};
use lazyrig_ports::PreparedCall;
use lazyrig_store::Session;
use serde::{Deserialize, de::DeserializeOwned};

use crate::{Done, blocking, error::ToolError, failed, output};

/// Most steps of a list. It goes out with each turn.
const STEPS_MAX: usize = 20;
/// Longest step, in chars.
const STEP_MAX: usize = 200;

/// What the model sees.
pub(crate) const WRITE: ToolDef = ToolDef {
    name: "write_todos",
    description: "Plan work of three steps or more: set the steps that are still to do, in order. It replaces \
                  every step that is not done, and keeps the done ones until all are done. The first step not done is the \
                  active one. The user sees the list.",
    params: r#"{"type":"object","properties":{"items":{"type":"array","items":{"type":"string"},"description":"The steps, each a short line"}},"required":["items"]}"#,
};

/// What the model sees.
pub(crate) const COMPLETE: ToolDef = ToolDef {
    name: "complete_todos",
    description: "Mark steps of the list as done, by their numbers, as soon as each is done.",
    params: r#"{"type":"object","properties":{"ids":{"type":"array","items":{"type":"integer"},"description":"The numbers of the steps"}},"required":["ids"]}"#,
};

/// A change of the list.
trait Change: DeserializeOwned + Send + 'static {
    /// Changes `list`, or says why not. After an error nothing is saved.
    fn apply(self, list: &mut Vec<TodoItem>) -> Result<(), ToolError>;
}

/// Arguments from the model.
#[derive(Deserialize)]
struct Write {
    items: Vec<String>,
}

/// Arguments from the model.
#[derive(Deserialize)]
struct Complete {
    ids: Vec<usize>,
}

/// Checks a `write_todos` call.
pub(crate) fn prepare_write<'a>(session: &Arc<Session>, args: &str) -> PreparedCall<'a> {
    prepare::<Write>(session, args)
}

/// Checks a `complete_todos` call.
pub(crate) fn prepare_complete<'a>(session: &Arc<Session>, args: &str) -> PreparedCall<'a> {
    prepare::<Complete>(session, args)
}

/// Checks a call. It needs no yes: the list is the model's own.
fn prepare<'a, C: Change>(session: &Arc<Session>, args: &str) -> PreparedCall<'a> {
    let change: C = match serde_json::from_str(args) {
        Ok(change) => change,
        Err(err) => return failed("", err.into()),
    };
    let session = Arc::clone(session);
    PreparedCall {
        label: "".into(),
        ask: None,
        run: Box::pin(async move {
            let done = blocking(move |_| {
                let mut list = session.todo()?;
                change.apply(&mut list)?;
                session.save_todo(&list)?;
                let text = todo_lines(&list).unwrap_or_else(|| "(no step is left)".to_owned());
                Ok((Done::from(text), list))
            });
            match done.await {
                Ok((done, list)) => {
                    let mut output = output(Ok(done));
                    output.todo = Some(list);
                    output
                }
                Err(why) => output(Err(why)),
            }
        }),
    }
}

impl Change for Write {
    fn apply(self, list: &mut Vec<TodoItem>) -> Result<(), ToolError> {
        // A finished list belongs to work that is over. Kept, it would fill up the room for good.
        if list.iter().all(|item| item.done) {
            list.clear();
        }
        list.retain(|item| item.done);
        let items = self.items.iter().map(|text| one_line(text));
        list.extend(items.filter(|text| !text.is_empty()).map(|text| TodoItem {
            text: text.into(),
            done: false,
        }));
        if list.len() > STEPS_MAX {
            return Err(ToolError::ManySteps(STEPS_MAX));
        }
        Ok(())
    }
}

impl Change for Complete {
    fn apply(self, list: &mut Vec<TodoItem>) -> Result<(), ToolError> {
        let steps = list.len();
        for id in self.ids {
            let item = id.checked_sub(1).and_then(|at| list.get_mut(at));
            item.ok_or(ToolError::NoSuchStep { id, steps })?.done = true;
        }
        Ok(())
    }
}

/// `text` on one line, cut short and without control characters: the user sees it too.
fn one_line(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let line = words.join(" ");
    let clean = line.chars().filter(|c| !c.is_control());
    clean.take(STEP_MAX).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::session;

    fn write(items: &[&str]) -> String {
        serde_json::json!({ "items": items }).to_string()
    }

    #[tokio::test]
    async fn the_list_changes_step_by_step() {
        let (_home, session) = session();
        let many: Vec<String> = (0..20).map(|n| n.to_string()).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        for (is_write, args, want) in [
            (
                true,
                write(&["a\n b", "", "b", "c"]),
                "1 [>] a b\n2 [ ] b\n3 [ ] c",
            ),
            (
                false,
                r#"{"ids":[1]}"#.to_owned(),
                "1 [x] a b\n2 [>] b\n3 [ ] c",
            ),
            // One wrong number changes nothing.
            (
                false,
                r#"{"ids":[2,9]}"#.to_owned(),
                "error: there is no step 9, the list has 3",
            ),
            (
                false,
                r#"{"ids":[0]}"#.to_owned(),
                "error: there is no step 0, the list has 3",
            ),
            (true, write(&many), "error: a list has at most 20 steps"),
            // The plan changes, finished work stays.
            (true, write(&["d"]), "1 [x] a b\n2 [>] d"),
            (false, r#"{"ids":[1,2]}"#.to_owned(), "(no step is left)"),
            // New work starts a new list.
            (true, write(&["e"]), "1 [>] e"),
            (true, write(&[]), "(no step is left)"),
        ] {
            let call = if is_write {
                prepare_write(&session, &args)
            } else {
                prepare_complete(&session, &args)
            };
            assert!(call.ask.is_none());
            let got = call.run.await;
            assert_eq!(got.text, want, "{args}");
            assert_eq!(got.todo.is_none(), got.failed, "{args}");
            if let Some(list) = got.todo {
                assert_eq!(list, session.todo().unwrap());
            }
        }
    }
}
