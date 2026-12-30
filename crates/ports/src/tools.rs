//! The tools a model can use.

use std::{future::Future, pin::Pin};

use lazyrig_core::{
    event::{ApprovalRequest, FileChange},
    id::ToolId,
    ledger::TodoItem,
    prompt::{ToolCall, ToolDef},
};
use tokio_util::sync::CancellationToken;

/// A running tool call. Boxed so `ToolRunner` stays object safe.
pub type ToolFuture<'a> = Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>>;

/// A call being checked. Boxed like [`ToolFuture`].
pub type PrepareFuture<'a> = Pin<Box<dyn Future<Output = PreparedCall<'a>> + Send + 'a>>;

/// A checked call that has not started.
pub struct PreparedCall<'a> {
    /// What the call works on, for the user's screen. No control characters.
    pub label: Box<str>,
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
}

/// Runs tool calls. The tools crate implements it.
pub trait ToolRunner: Send + Sync {
    /// The tools to offer. The same list for the whole run, so providers can cache it.
    fn defs(&self) -> &[ToolDef];

    /// Check one call and get it ready. The name and arguments come from the model: nothing in them is
    /// checked yet. A bad call gives work that only says what is wrong.
    ///
    /// When `stop` is cancelled, started work ends by itself, soon and cleanly. The caller waits for that,
    /// so whatever the work changed is still reported.
    fn prepare<'a>(&'a self, call: &'a ToolCall, stop: &'a CancellationToken) -> PrepareFuture<'a>;
}
