//! In-memory stand-ins for the adapters not built yet. Each goes when its real adapter lands.

use std::sync::{Arc, Mutex};

use lazyrig_core::{
    id::ConvId,
    ledger::{NewMessage, Role},
    prompt::{Msg, Part, Step},
};
use lazyrig_ports::{Context, ContextError, Ledger, LedgerError};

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
