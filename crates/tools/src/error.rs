//! Why a tool call gave nothing. The text goes to the model, so it says what to do and holds no path.

use std::io;

/// A failed call.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ToolError {
    #[error("there is no such tool")]
    UnknownTool,
    #[error("the arguments are not valid: {0}")]
    Args(#[from] serde_json::Error),
    #[error("no such file or folder")]
    NoSuchFile,
    #[error("it is outside the project folder, and lazyrig cannot ask the user yet")]
    Outside,
    #[error("it is hidden or secret, and lazyrig cannot ask the user yet")]
    Secret,
    #[error("it is not a file")]
    NotAFile,
    #[error("it is not a folder")]
    NotAFolder,
    #[error("it is larger than {0} MiB")]
    TooLarge(u64),
    #[error("images and PDFs are not supported yet")]
    Unsupported,
    #[error("it is a binary file")]
    Binary,
    #[error("the {kind} is not valid: {got:?}")]
    Invalid { kind: &'static str, got: Box<str> },
    #[error("cannot read it: {0}")]
    Read(io::ErrorKind),
    #[error("the tool crashed")]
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
            lazyrig_disk::Error::Invalid { kind, got } => Self::Invalid { kind, got },
            _ => Self::Read(io::ErrorKind::Other),
        }
    }
}
