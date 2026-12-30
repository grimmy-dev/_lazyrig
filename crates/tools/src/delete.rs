//! `delete`: moves a file or a folder to the OS trash.

use std::path::Path;

use lazyrig_core::prompt::ToolDef;
use lazyrig_disk::trash;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::{
    Done, Tool, Work,
    error::ToolError,
    project::{self, Place},
};

/// What the model sees.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "delete",
    description: "Move a file or a folder with everything in it to the user's trash. The user is always \
                  asked first.",
    params: r#"{"type":"object","properties":{"path":{"type":"string","description":"Path of the file or folder, from the project folder"}},"required":["path"]}"#,
};

/// Arguments from the model.
#[derive(Deserialize)]
pub(crate) struct Args {
    path: String,
}

impl Tool for Args {
    const WRITES: bool = true;

    fn path(&self) -> &str {
        &self.path
    }

    fn place(&self, root: &Path) -> Result<Place, ToolError> {
        let place = project::find_entry(root, &self.path)?;
        let is_folder = place.real.symlink_metadata()?.is_dir();
        Ok(place.because(if is_folder {
            "moves the folder and everything in it to the trash"
        } else {
            "moves it to the trash"
        }))
    }

    fn run(&self, work: &Work, _: &CancellationToken) -> Result<Done, ToolError> {
        trash::put(&work.path).map_err(ToolError::write)?;
        Ok("moved to the trash".to_owned().into())
    }
}
