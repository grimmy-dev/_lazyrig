//! Reads what the user named with `@path`, so the model starts with it.

use std::{fmt::Write, sync::Arc};

use lazyrig_core::mention::at_paths;
use lazyrig_ports::Stops;
use tokio_util::sync::CancellationToken;

use crate::{
    turn::{Outcome, Said, or_stop, run_call},
    worker::Worker,
};

/// Most paths of one message. The model can read the others itself.
const PATHS_MAX: usize = 8;

/// The first paths that `text` names, each once.
pub(crate) fn paths(text: &str) -> Vec<Box<str>> {
    let mut paths: Vec<Box<str>> = Vec::new();
    for path in at_paths(text) {
        if paths.len() == PATHS_MAX {
            break;
        }
        if !paths.iter().any(|known| **known == *path) {
            paths.push(path.into());
        }
    }
    paths
}

/// Reads each path as a tool call and gives the text for the model. A private one asks first, because a
/// pasted text can name it too. What was not read says why, and the turn goes on.
pub(crate) async fn read(
    w: &mut Worker,
    paths: &[Box<str>],
    cancel: &CancellationToken,
) -> Result<String, Outcome> {
    let tools = Arc::clone(&w.rig.adapters.tools);
    let agent = w.token.clone();
    let stops = Stops {
        turn: cancel,
        agent: &agent,
    };
    let mut text = String::new();
    for path in paths {
        let (call, ready) = or_stop(cancel, tools.show(path, stops)).await?;
        // A no is about this file only, so the answers do not end the turn.
        let shown = run_call(w, cancel, &call, ready, &mut Said::default()).await?;
        let _ = write!(text, "\n## @{path}\n{}", shown.trim_end());
    }
    Ok(text)
}
