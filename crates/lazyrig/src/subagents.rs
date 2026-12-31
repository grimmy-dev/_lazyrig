//! Makes subagents from the concrete crates.

use std::sync::Arc;

use lazyrig_context::TaskContext;
use lazyrig_core::provider::EntityParams;
use lazyrig_disk::paths::Project;
use lazyrig_ports::{Child, Children, Clock, LedgerError};
use lazyrig_store::Session;
use lazyrig_tools::Tools;

/// The subagents of one session.
pub(crate) struct Subagents {
    /// Where they work.
    pub project: Project,
    /// The session that starts them. Their rows and kept outputs belong to it.
    pub session: Arc<Session>,
    /// The clock of that session, so its end stops their timers too.
    pub clock: Arc<dyn Clock>,
    /// Most tokens of one, before old tool results are dropped.
    pub limit: u32,
}

impl Children for Subagents {
    fn new_child(&self, task: &str, params: &EntityParams) -> Result<Child, LedgerError> {
        let ledger = self.session.new_subagent(params);
        let ledger = ledger.map_err(|err| LedgerError::Io(err.to_string().into()))?;
        let (clock, session) = (Arc::clone(&self.clock), Arc::clone(&self.session));
        Ok(Child {
            id: ledger.id(),
            ledger: Arc::new(ledger),
            ctx: Box::new(TaskContext::new(task, self.limit)),
            tools: Arc::new(Tools::for_subagent(&self.project, clock, session)),
        })
    }
}
