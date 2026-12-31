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
    #[error("read the file first, then change it")]
    NotRead,
    #[error("the file changed since you last read it, read it again")]
    Changed,
    #[error(
        "old is not in the file. It must match exactly, spaces too, and without the line numbers"
    )]
    NoMatch,
    #[error("old is not in the file. The file ends its lines with \\r\\n, so old and new must too")]
    NoMatchCrlf,
    #[error("old matches {0} places. Add more lines around it, or set all to replace every one")]
    ManyMatches(usize),
    #[error("name one file or folder that does not hold the project itself, without .. at the end")]
    HoldsProject,
    #[error("the {kind} is not valid: {got:?}")]
    Invalid { kind: &'static str, got: Box<str> },
    #[error("cannot read it: {0}")]
    Read(io::ErrorKind),
    #[error("cannot write it: {0}")]
    Write(io::ErrorKind),
    #[error("the command is longer than {0} bytes. Write a script file and run that")]
    LongCommand(usize),
    #[error("cannot run it: {0}")]
    Spawn(io::ErrorKind),
    #[error("there is no such id here, take one from ARCHIVE, from Memory or from a tool result")]
    NoSuchId,
    #[error("the URL is refused: {0}")]
    Refused(#[from] crate::fetch_url::Refused),
    #[error("cannot reach it: {0}")]
    Network(Box<str>),
    #[error("no answer in {0} s")]
    Slow(u64),
    #[error("the page cannot be read")]
    Unreadable,
    #[error("too many commands run in the background, stop one first")]
    ManyCommands,
    #[error("choose another title, with a few plain words in a-z")]
    BadTitle,
    #[error("a list has at most {0} steps")]
    ManySteps(usize),
    #[error("there is no step {id}, the list has {steps}")]
    NoSuchStep { id: usize, steps: usize },
    #[error("there is no such skill, list_plugins gives the names")]
    NoSuchSkill,
    #[error("only the user can load this skill, by typing / and its name")]
    OnlyUser,
    #[error("the skill does not work: {0}")]
    Skill(#[from] lazyrig_skills::SkillError),
    #[error("the target must be server:tool, such as github:get_issue")]
    BadTarget,
    #[error("the server has no such tool, get_mcp_schema shows its tools")]
    NoSuchMcpTool,
    #[error("the server gave no answer in time")]
    McpTime,
    #[error("the MCP server failed: {0}")]
    Mcp(#[from] lazyrig_mcp::McpError),
    #[error("the session cannot be read")]
    Session(#[from] lazyrig_store::StoreError),
    #[error("the user stopped it")]
    Stopped,
    #[error("the tool crashed")]
    Crashed,
}

impl ToolError {
    /// A failed write.
    pub(crate) fn write(err: lazyrig_disk::Error) -> Self {
        match err {
            lazyrig_disk::Error::Io { source, .. } => Self::Write(source.kind()),
            other => other.into(),
        }
    }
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
