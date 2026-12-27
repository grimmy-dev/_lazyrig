//! In-memory stand-ins for the adapters not built yet. Each goes when its real adapter lands.

use std::sync::{Arc, Mutex};

use futures_util::stream;
use lazyrig_core::{
    id::ConvId,
    ledger::{NewMessage, Role},
    prompt::{Frame, Msg, Part, Step, StopReason, UsageDelta},
    provider::{Dialect, ProviderName, ProviderRecord},
};
use lazyrig_ports::{
    Context, ContextError, FrameStream, Ledger, LedgerError, ModelCall, Models, Settings,
};

/// Ledger lines kept in memory. Clones share the lines, so the context reads what the ledger wrote.
#[derive(Clone, Default)]
pub(crate) struct Memory(Arc<Mutex<Vec<NewMessage>>>);

impl Ledger for Memory {
    fn append(&self, msg: NewMessage) -> Result<ConvId, LedgerError> {
        self.0
            .lock()
            .map_err(|_| LedgerError::Corrupt("memory lock poisoned".into()))?
            .push(msg);
        Ok("c0000001".parse().expect("a valid conv id"))
    }
}

/// A context that rebuilds every message from the shared lines each turn.
pub(crate) struct MemoryContext {
    lines: Memory,
    messages: Vec<Msg>,
}

impl MemoryContext {
    pub(crate) fn new(lines: Memory) -> Self {
        Self {
            lines,
            messages: Vec::new(),
        }
    }
}

impl Context for MemoryContext {
    fn build(&mut self) -> Result<(), ContextError> {
        let lines = self
            .lines
            .0
            .lock()
            .map_err(|_| ContextError::Source("memory lock poisoned".into()))?;
        self.messages = lines
            .iter()
            .map(|line| {
                let parts = vec![Part::Text {
                    text: line.content.clone(),
                }];
                match line.role {
                    Role::User => Msg::User(parts),
                    Role::Assistant => Msg::Assistant(parts),
                }
            })
            .collect();
        Ok(())
    }

    fn step(&mut self, _step: Step) {}

    fn messages(&self) -> &[Msg] {
        &self.messages
    }
}

/// A model that replies with the last user line.
pub(crate) struct EchoModels;

impl Models for EchoModels {
    fn send(&self, call: ModelCall<'_>) -> FrameStream<'_> {
        // Copied now, so the stream does not borrow the call.
        let text = call
            .messages
            .iter()
            .rev()
            .find_map(|msg| match msg {
                Msg::User(parts) => parts.first(),
                Msg::Assistant(_) => None,
            })
            .map(|Part::Text { text }| text.clone())
            .unwrap_or_default();
        Box::pin(stream::iter([
            Ok(Frame::Text(text.into())),
            Ok(Frame::Usage(UsageDelta::default())),
            Ok(Frame::Done(StopReason::End)),
        ]))
    }
}

/// Settings with the echo provider enabled.
pub(crate) struct FixedSettings;

impl Settings for FixedSettings {
    fn providers(&self) -> Arc<[ProviderRecord]> {
        Arc::new([ProviderRecord {
            name: echo_provider(),
            dialect: Dialect::ChatCompletions,
            base_url: "https://example.invalid".into(),
        }])
    }
}

/// Name of the stand-in provider the echo model serves.
pub(crate) fn echo_provider() -> ProviderName {
    "echo".parse().expect("echo is a valid provider name")
}
