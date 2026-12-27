//! The tools a model can use.

use std::{future::Future, pin::Pin};

use lazyrig_core::prompt::{ToolCall, ToolDef};

/// A running tool call. Boxed so `ToolRunner` stays object safe.
pub type ToolFuture<'a> = Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>>;

/// What a call gave back. A failure is text for the model too, so it can try another way.
#[derive(Debug)]
pub struct ToolOutput {
    /// What the call worked on, for the user's screen. No control characters.
    pub label: Box<str>,
    /// Text for the model, bounded by the tool.
    pub text: String,
    /// `text` says what went wrong.
    pub failed: bool,
}

/// Runs tool calls. The tools crate implements it.
pub trait ToolRunner: Send + Sync {
    /// The tools to offer. The same list for the whole run, so providers can cache it.
    fn defs(&self) -> &[ToolDef];

    /// Run one call. The name and arguments come from the model: nothing in them is checked yet.
    fn run<'a>(&'a self, call: &'a ToolCall) -> ToolFuture<'a>;
}
