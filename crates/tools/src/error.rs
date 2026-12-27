//! Why a tool call gave nothing. The text goes to the model, so it says what to do and holds no path.

use std::io;

/// A failed call.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ToolError {
    #[error("there is no such tool")]
    UnknownTool,
    #[error("the arguments are not valid: {0}")]
    Args(#[from] serde_json::Error),
    #[error("no such file")]
    NoSuchFile,
    #[error("it is outside the project folder, and lazyrig cannot ask the user yet")]
    Outside,
    #[error("it is a hidden or secret file, and lazyrig cannot ask the user yet")]
    Secret,
    #[error("it is not a file")]
    NotAFile,
    #[error("it is larger than {0} MiB")]
    TooLarge(u64),
    #[error("images and PDFs are not supported yet")]
    Unsupported,
    #[error("it is a binary file")]
    Binary,
    #[error("cannot read it: {0}")]
    Read(io::ErrorKind),
    #[error("the read crashed")]
    Crashed,
}

impl From<io::Error> for ToolError {
    fn from(err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::NotFound => Self::NoSuchFile,
            kind => Self::Read(kind),
        }
    }
}

impl From<lazyrig_disk::Error> for ToolError {
    fn from(err: lazyrig_disk::Error) -> Self {
        match err {
            lazyrig_disk::Error::Io { source, .. } => source.into(),
            _ => Self::Read(io::ErrorKind::Other),
        }
    }
}
