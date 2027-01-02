//! `edit_file`: replaces an exact piece of a text file.

use std::path::Path;

use lazyrig_core::{event::FileChange, prompt::ToolDef};
use lazyrig_disk::edit::{ReplaceStatus, replace};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::{Done, Tool, Work, change, error::ToolError, seen::Seen};

/// What the model sees.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "edit_file",
    description: "Replace text in a file of the user's project. Read the file first. old must match the \
                  file exactly, without the line numbers, and only once unless all is true. Gives the \
                  changed lines. The user is asked first for a hidden file, a secret file or one outside \
                  the project.",
    params: r#"{"type":"object","properties":{"path":{"type":"string","description":"Path of the file, from the project folder"},"old":{"type":"string","description":"The exact text to replace, with enough lines around it to match once"},"new":{"type":"string","description":"The text to put there"},"all":{"type":"boolean","description":"Replace every match"}},"required":["path","old","new"]}"#,
};

/// Arguments from the model.
#[derive(Deserialize)]
pub(crate) struct Args {
    path: String,
    old: String,
    new: String,
    #[serde(default)]
    all: bool,
}

impl Tool for Args {
    const WRITES: bool = true;

    fn path(&self) -> &str {
        &self.path
    }

    fn preview(&self, work: &Work) -> Result<Option<FileChange>, ToolError> {
        let (_, change) = self.apply(&work.seen, &work.path)?;
        Ok(Some(change))
    }

    fn run(&self, work: &Work, _: &CancellationToken) -> Result<Done, ToolError> {
        let (bytes, change) = self.apply(&work.seen, &work.path)?;
        work.seen.replace(&work.path, &bytes)?;
        let text = format!(
            "edited (+{} -{})\n{}",
            change.added,
            change.removed,
            change::for_model(&change)
        );
        Ok(Done {
            text,
            change: Some(change),
        })
    }
}

impl Args {
    /// The new content, and what is different. Writes nothing.
    fn apply(&self, seen: &Seen, path: &Path) -> Result<(Vec<u8>, FileChange), ToolError> {
        let before = seen.read(path)?;
        match replace(&before, self.old.as_bytes(), self.new.as_bytes(), self.all) {
            ReplaceStatus::Done { bytes, .. } => {
                let change = change::between(&before, &bytes);
                Ok((bytes, change))
            }
            ReplaceStatus::Ambiguous { count } => Err(ToolError::ManyMatches(count)),
            // A model writes `\n`, so its text of several lines never matches such a file.
            ReplaceStatus::NoMatch
                if self.old.contains('\n')
                    && !self.old.contains('\r')
                    && before.windows(2).any(|two| two == b"\r\n") =>
            {
                Err(ToolError::NoMatchCrlf)
            }
            ReplaceStatus::NoMatch => Err(ToolError::NoMatch),
        }
    }
}
