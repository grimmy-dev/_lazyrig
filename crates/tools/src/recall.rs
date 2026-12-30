//! `recall`: an old turn of this session in full.

use std::{fmt::Write, sync::Arc};

use lazyrig_core::{id::ConvId, ledger::Role, prompt::ToolDef};
use lazyrig_ports::PreparedCall;
use lazyrig_store::{Session, StoredTurn};
use serde::Deserialize;

use crate::{
    blocking,
    error::ToolError,
    failed, output, printable,
    text::{LINE_MAX, TEXT_MAX, push_line},
};

/// What the model sees.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "recall",
    description: "Get an older turn of this talk back in full, by its id from ARCHIVE: what the user said, \
                  what you replied and which tools you called. Says how to continue when there is more.",
    params: r#"{"type":"object","properties":{"id":{"type":"string","description":"The id, such as c0000004"},"offset":{"type":"integer","description":"First line to read, from 1"}},"required":["id"]}"#,
};

/// Arguments from the model.
#[derive(Deserialize)]
struct Args {
    id: String,
    offset: Option<usize>,
}

/// Checks a call. It needs no yes: the talk is what the model saw already.
pub(crate) fn prepare<'a>(session: &Arc<Session>, args: &str) -> PreparedCall<'a> {
    let args: Args = match serde_json::from_str(args) {
        Ok(args) => args,
        Err(err) => return failed("", err.into()),
    };
    let label = printable(&args.id);
    let Ok(id) = args.id.trim().parse::<ConvId>() else {
        return failed(&args.id, ToolError::NoSuchTurn);
    };
    let session = Arc::clone(session);
    PreparedCall {
        label,
        ask: None,
        run: Box::pin(async move {
            let read = blocking(move |_| {
                let turn = session.turn(id)?.ok_or(ToolError::NoSuchTurn)?;
                Ok(window(&render(id, &turn), args.offset.unwrap_or(1).max(1)).into())
            });
            output(read.await)
        }),
    }
}

/// The turn as text: its lines, then its tool calls.
fn render(id: ConvId, turn: &StoredTurn) -> String {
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
        for (name, args) in &turn.tools {
            let _ = writeln!(text, "{name} {}", args.replace('\n', " "));
        }
    }
    text
}

/// The lines of `text` from number `first` on, up to the bound of a call. A very long line counts as several,
/// so nothing of it is cut.
fn window(text: &str, first: usize) -> String {
    let mut out = String::new();
    for (i, line) in text.lines().flat_map(pieces).enumerate().skip(first - 1) {
        if out.len() >= TEXT_MAX {
            let _ = write!(out, "(more lines follow, continue with offset={})", i + 1);
            return out;
        }
        push_line(&mut out, line.as_bytes());
    }
    if out.is_empty() {
        return format!("(the turn ends before line {first})");
    }
    out
}

/// `line` in pieces of at most [`LINE_MAX`] chars. An empty line is one piece.
fn pieces(line: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(line);
    std::iter::from_fn(move || {
        let line = rest.take()?;
        let Some((end, _)) = line.char_indices().nth(LINE_MAX) else {
            return Some(line);
        };
        rest = Some(&line[end..]);
        Some(&line[..end])
    })
}
