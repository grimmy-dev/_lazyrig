//! What a frontend asks the binary to do.

use std::time::SystemTime;

use lazyrig_core::{
    event::{Answer, AskId, Event},
    id::ToolId,
    prompt::Running,
    provider::Effort,
    usage::Report,
};
use tokio::sync::{mpsc, oneshot};

/// A user intent, sent from a frontend to the control task.
#[derive(Debug)]
pub enum Command {
    /// Send a user line.
    Send {
        /// The line.
        text: String,
    },
    /// Answer the `Approval` with this id.
    Answer(AskId, Answer),
    /// Stop the running turn.
    Stop,
    /// Leave this session for a new one, or for the one with this id.
    Open(Option<Box<str>>, Reply<Opened>),
    /// Ask for something that no turn is needed for.
    Ask(Ask),
}

/// Where an answer goes. The error says why not, for the user.
pub type Reply<T> = oneshot::Sender<Result<T, Box<str>>>;

/// A question about the open session or the project, or a small change to them. Each has its own type of answer.
#[derive(Debug)]
pub enum Ask {
    /// The last used sessions of the project.
    Sessions(Reply<Vec<SessionRow>>),
    /// Name this session. Gives the name as saved.
    Rename(Box<str>, Reply<Box<str>>),
    /// What was used.
    Usage(UsageOf, Reply<Report>),
    /// The commands and subagents that run in the background.
    Tasks(Reply<Vec<Running>>),
    /// What goes on in the background, MCP servers too.
    Background(Reply<Background>),
    /// The end of what a command in the background printed. `None` when nothing is kept.
    OutputEnd(ToolId, Reply<Option<String>>),
    /// The git branch of the project. `None` when it is in no repository.
    Branch(Reply<Option<Branch>>),
    /// Stop the one with this id.
    StopTask(Box<str>, Reply<()>),
    /// What the next turn runs on.
    Model(Reply<ModelInfo>),
    /// Run the next turns on this `provider/model`. With no effort the one of now stays.
    SetModel(Box<str>, Option<Effort>, Reply<ModelInfo>),
    /// The skills of the user.
    Skills(Reply<Vec<SkillRow>>),
    /// Load the skill with this name. False when there is none.
    LoadSkill(Box<str>, Reply<bool>),
    /// The MCP servers of the user.
    Mcp(Reply<Vec<ServerRow>>),
    /// The settings that count, as key and value.
    Config(Reply<Vec<(String, String)>>),
    /// Set each key to its value, or none of them.
    SetConfig(Vec<(Box<str>, Box<str>)>, Reply<ConfigChange>),
    /// Take the look from the file at this path. With `is_dry` only say what would change.
    ImportConfig {
        /// The path, as typed.
        file: Box<str>,
        /// Write nothing.
        is_dry: bool,
        /// Where the answer goes.
        reply: Reply<ConfigChange>,
    },
}

/// What goes on in the background.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Background {
    /// The commands and subagents, oldest first.
    pub jobs: Vec<Running>,
    /// The MCP servers that run, each with its number of tools once it was asked.
    pub servers: Vec<(Box<str>, Option<usize>)>,
}

/// A git branch.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Branch {
    /// Its name, or the start of the commit when there is none.
    pub name: Box<str>,
    /// A file differs from the last commit, or is new.
    pub has_changes: bool,
}

/// What [`Ask::Usage`] adds up.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UsageOf {
    /// This session.
    Session,
    /// Every session of the project.
    Project,
}

/// One session in a list.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SessionRow {
    /// Its id.
    pub id: Box<str>,
    /// When its last line was saved.
    pub used_at: SystemTime,
    /// Its name, or else the first thing the user said, as typed.
    pub title: Box<str>,
    /// It is the open one.
    pub is_open: bool,
}

/// One skill in a list.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SkillRow {
    /// Its name.
    pub name: Box<str>,
    /// What it is for.
    pub about: Box<str>,
    /// This session has it.
    pub is_loaded: bool,
}

/// One MCP server in a list.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ServerRow {
    /// Its name.
    pub name: Box<str>,
    /// Its process runs.
    pub is_running: bool,
    /// How many tools it has, once it was asked.
    pub tools: Option<usize>,
    /// Why its last start failed, then the last lines that it wrote.
    pub problem: Vec<Box<str>>,
}

/// What a change of the settings does, or would do.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ConfigChange {
    /// The settings that get another value.
    pub rows: Vec<ChangeRow>,
    /// What else the user has to know, one line each.
    pub notes: Vec<Box<str>>,
    /// It is saved.
    pub is_written: bool,
}

/// One setting that gets another value.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ChangeRow {
    /// Its `group.name`.
    pub key: Box<str>,
    /// The value before, when there was one.
    pub old: Option<Box<str>>,
    /// The value then.
    pub new: Box<str>,
    /// Something in lazyrig acts on it already.
    pub is_used: bool,
}

/// A session that was opened. The one before is gone, and so are its events.
#[derive(Debug)]
pub struct Opened {
    /// The line that says what runs.
    pub header: String,
    /// The events of its agent.
    pub events: mpsc::Receiver<Event>,
    /// The id of the session before, when there is something to go back to.
    pub left: Option<Box<str>>,
}

/// What a session runs on, and what it could run on.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModelInfo {
    /// `provider/model`.
    pub model: Box<str>,
    /// How much it thinks.
    pub effort: Effort,
    /// The declared providers.
    pub providers: Vec<Box<str>>,
}
