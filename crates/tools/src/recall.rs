//! `recall`: an old turn of this session, the output of a tool call or a kept fact, in full.

use std::{
    fmt::{Display, Write},
    sync::Arc,
};

use lazyrig_core::{
    id::{ConvId, SubagentId, ToolId},
    ledger::Role,
    prompt::ToolDef,
};
use lazyrig_ports::PreparedCall;
use lazyrig_store::{StoredTurn, SubagentEnd, SubagentTurn};
use serde::Deserialize;

use crate::{
    Tools, blocking,
    error::ToolError,
    failed,
    memory::{self, Slug},
    output,
    output::clean,
    printable,
    text::window,
};

/// What the model sees.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "recall",
    description: "Get something back in full by its id. An id from ARCHIVE gives that turn: what the user said, \
                  what you replied and which tools you called. An id from a tool result, such as t0000002, \
                  gives the whole output of that call. An id of a subagent, such as sa1b2c3d, gives all it did. An id from Memory, such as m:some-name, gives that fact. Says how to continue when there is more.",
    params: r#"{"type":"object","properties":{"id":{"type":"string","description":"The id, such as c0000004"},"offset":{"type":"integer","description":"First line to read, from 1"}},"required":["id"]}"#,
};

/// Arguments from the model.
#[derive(Deserialize)]
struct Args {
    id: String,
    offset: Option<usize>,
}

/// What an id stands for.
enum Id {
    Turn(ConvId),
    Subagent(SubagentId),
    Output(ToolId),
    Fact(Slug),
}

/// Checks a call. It needs no yes: the talk is what the model saw already.
pub(crate) fn prepare<'a>(tools: &Tools, args: &str) -> PreparedCall<'a> {
    let args: Args = match serde_json::from_str(args) {
        Ok(args) => args,
        Err(err) => return failed("", err.into()),
    };
    let label = printable(&args.id);
    let id = args.id.trim();
    let id = match (id.parse(), id.parse(), id.parse(), Slug::from_id(id)) {
        // A subagent does not read the talk that it was started from.
        (Ok(turn), ..) if !tools.is_subagent => Id::Turn(turn),
        (_, Ok(subagent), ..) if !tools.is_subagent => Id::Subagent(subagent),
        (_, _, Ok(output), _) => Id::Output(output),
        (.., Some(fact)) => Id::Fact(fact),
        _ => return failed(id, ToolError::NoSuchId),
    };
    let (session, memory) = (Arc::clone(&tools.session), Arc::clone(&tools.memory));
    let live = tools.live.clone();
    PreparedCall {
        subject: None,
        label,
        ask: None,
        run: Box::pin(async move {
            let read = blocking(move |_| {
                let mut age = None;
                let text = match id {
                    Id::Turn(id) => session.turn(id)?.map(|turn| render(id, &turn)),
                    Id::Subagent(id) => session.subagent_turn(id)?.map(|turn| subagent(id, &turn)),
                    Id::Output(id) => {
                        // Before the read: a command that ends in between must not look over with half its text.
                        age = live.age(id);
                        let bytes = session.output(id)?;
                        let bytes = bytes.or_else(|| age.map(|_| b"(no output yet)".to_vec()));
                        bytes.map(|bytes| clean(&String::from_utf8_lossy(&bytes)))
                    }
                    Id::Fact(slug) => memory::recall(&memory, &slug)?,
                };
                let text = text.ok_or(ToolError::NoSuchId)?;
                let mut text = part(&text, args.offset.unwrap_or(1).max(1));
                if let Some(age) = age {
                    let _ = write!(
                        text,
                        "\n(still running {}s · recall again for more)",
                        age.as_secs()
                    );
                }
                Ok(text.into())
            });
            output(read.await)
        }),
    }
}

/// What a subagent did. Half of its work would only lead the model to do the other half itself.
fn subagent(id: SubagentId, SubagentTurn { turn, end }: &SubagentTurn) -> String {
    match end {
        SubagentEnd::Replied => render(id, turn),
        SubagentEnd::CutOff => format!("{}(it was cut off before its reply)\n", render(id, turn)),
        SubagentEnd::Running => format!(
            "{id} still works. Do not ask again and do not do its work: its result comes to you by itself in a \
             [landed] line. Go on with something else, or end your turn now."
        ),
    }
}

/// The turn as text: its lines, then its tool calls.
fn render(id: impl Display, turn: &StoredTurn) -> String {
    let mut text = format!("[{id}]\n");
    for line in &turn.lines {
        let who = match line.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        let _ = writeln!(text, "{who}: {}", line.content);
    }
    if !turn.tools.is_empty() {
        let _ = writeln!(text, "tools_used({}):", turn.tools.len());
        for call in &turn.tools {
            let _ = write!(text, "{} {}", call.name, call.args.replace('\n', " "));
            let _ = match call.output {
                Some(id) => writeln!(text, " → {id}"),
                None => writeln!(text),
            };
        }
    }
    text
}

/// The lines of `text` from number `first` on, and how to continue.
fn part(text: &str, first: usize) -> String {
    let (mut out, next) = window(text, first);
    if let Some(next) = next {
        let _ = write!(out, "(more lines follow, continue with offset={next})");
    } else if out.is_empty() {
        return format!("(it ends before line {first})");
    }
    out
}
