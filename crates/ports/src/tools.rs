//! The tools a model can use.

use std::{future::Future, pin::Pin};

use lazyrig_core::{
    event::{ApprovalRequest, FileChange},
    id::ToolId,
    ledger::TodoItem,
    prompt::{ToolCall, ToolDef},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// A running tool call. Boxed so `ToolRunner` stays object safe.
pub type ToolFuture<'a> = Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>>;

/// A call being checked. Boxed like [`ToolFuture`].
pub type PrepareFuture<'a> = Pin<Box<dyn Future<Output = PreparedCall<'a>> + Send + 'a>>;

/// A path of the user being checked. Boxed like [`ToolFuture`].
pub type NamedFuture<'a> = Pin<Box<dyn Future<Output = (ToolCall, PreparedCall<'a>)> + Send + 'a>>;

/// A checked call that has not started.
pub struct PreparedCall<'a> {
    /// What the call works on, for the user's screen. No control characters.
    pub label: Box<str>,
    /// What a rule of the user is matched with: the path, the command, the URL or `server:tool`, as it is. `None`
    /// when no rule can cover the call.
    pub subject: Option<Box<str>>,
    /// What the user must allow first. With `None` it may run at once.
    pub ask: Option<ApprovalRequest>,
    /// The work. It starts at the first poll and touches exactly what `ask` names.
    pub run: ToolFuture<'a>,
}

/// What a call gave back. A failure is text for the model too, so it can try another way.
#[derive(Debug)]
pub struct ToolOutput {
    /// Text for the model, bounded by the tool.
    pub text: String,
    /// `text` says what went wrong.
    pub failed: bool,
    /// What it changed, for the user's screen.
    pub change: Option<FileChange>,
    /// Where the whole output is kept, when `text` can be a part of it.
    pub kept: Option<ToolId>,
    /// The whole plan, when the call changed it.
    pub todo: Option<Vec<TodoItem>>,
    /// The work that goes on after this call.
    pub background: Option<Background>,
}

/// A command that goes on by itself.
#[derive(Debug)]
pub struct Background {
    /// The id of its output.
    pub id: ToolId,
    /// The command, for the screen and the model. No control characters.
    pub label: Box<str>,
    /// Tells how it ended.
    pub done: oneshot::Receiver<Box<str>>,
    /// Ends it.
    pub cancel: CancellationToken,
}

/// What ends the work of a call.
#[derive(Clone, Copy)]
pub struct Stops<'a> {
    /// The user stopped the turn.
    pub turn: &'a CancellationToken,
    /// The agent closes. Background work hangs on this one, so it outlives its turn.
    pub agent: &'a CancellationToken,
}

/// Runs tool calls. The tools crate implements it.
pub trait ToolRunner: Send + Sync {
    /// The tools to offer. The same list for the whole run, so providers can cache it.
    fn defs(&self) -> &[ToolDef];

    /// Check one call and get it ready. The name and arguments come from the model: nothing in them is
    /// checked yet. A bad call gives work that only says what is wrong.
    ///
    /// When `stops` says so, started work ends by itself, soon and cleanly. The caller waits for that,
    /// so whatever the work changed is still reported.
    fn prepare<'a>(&'a self, call: &'a ToolCall, stops: Stops<'a>) -> PrepareFuture<'a>;

    /// The call that shows what is at `path`, a file or a folder, and the same call ready to run. The path
    /// comes from the user, and nothing is checked yet.
    fn show<'a>(&'a self, path: &'a str, stops: Stops<'a>) -> NamedFuture<'a>;
}
