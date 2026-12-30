//! `write_file`: a new text file, or the whole new content of an old one.

use std::path::Path;

use lazyrig_core::{event::FileChange, prompt::ToolDef};
use lazyrig_disk::write::is_there;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::{
    Done, Tool, Work, change,
    error::ToolError,
    project::{self, Place},
    seen::Seen,
};

/// What the model sees.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "write_file",
    description: "Write a whole text file in the user's project. Makes missing folders. To write over a \
                  file, read it first; for a small change use edit_file. The user is asked first for a \
                  hidden file, a secret file or one outside the project.",
    params: r#"{"type":"object","properties":{"path":{"type":"string","description":"Path of the file, from the project folder"},"content":{"type":"string","description":"The whole content"}},"required":["path","content"]}"#,
};

/// Arguments from the model.
#[derive(Deserialize)]
pub(crate) struct Args {
    path: String,
    content: String,
}

impl Tool for Args {
    const WRITES: bool = true;

    fn path(&self) -> &str {
        &self.path
    }

    fn place(&self, root: &Path) -> Result<Place, ToolError> {
        project::find_new(root, &self.path)
    }

    fn preview(&self, work: &Work) -> Result<Option<FileChange>, ToolError> {
        let (_, change) = self.compare(&work.seen, &work.path)?;
        Ok(Some(change))
    }

    fn run(&self, work: &Work, _: &CancellationToken) -> Result<Done, ToolError> {
        let (is_new, change) = self.compare(&work.seen, &work.path)?;
        let bytes = self.content.as_bytes();
        // Counts only: the model wrote these lines itself.
        let text = if is_new {
            work.seen.create(&work.path, bytes)?;
            format!("created (+{})", change.added)
        } else {
            work.seen.replace(&work.path, bytes)?;
            format!("overwrote (+{} -{})", change.added, change.removed)
        };
        Ok(Done {
            text,
            change: Some(change),
        })
    }
}

impl Args {
    /// Whether the file is new, and what is different. Writes nothing.
    fn compare(&self, seen: &Seen, path: &Path) -> Result<(bool, FileChange), ToolError> {
        let is_new = !is_there(path)?;
        let before = if is_new { Vec::new() } else { seen.read(path)? };
        Ok((is_new, change::between(&before, self.content.as_bytes())))
    }
}
