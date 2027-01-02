//! Makes subagents from the concrete crates.

use std::{sync::Arc, time::Duration};

use lazyrig_context::TaskContext;
use lazyrig_core::provider::EntityParams;
use lazyrig_disk::paths::Project;
use lazyrig_mcp::Servers;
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
    /// The MCP servers, when the user has any.
    pub servers: Option<Arc<Servers>>,
    /// Most tokens of one, before old tool results are dropped.
    pub limit: u32,
    /// How long a web page may take.
    pub web_timeout: Duration,
}

impl Children for Subagents {
    fn new_child(&self, task: &str, params: &EntityParams) -> Result<Child, LedgerError> {
        let ledger = self.session.new_subagent(params);
        let ledger = ledger.map_err(|err| LedgerError::Io(err.to_string().into()))?;
        let (clock, session) = (Arc::clone(&self.clock), Arc::clone(&self.session));
        let mut tools = Tools::for_subagent(&self.project, clock, session, self.web_timeout);
        if let Some(servers) = &self.servers {
            tools = tools.with_servers(Arc::clone(servers));
        }
        Ok(Child {
            id: ledger.id(),
            ledger: Arc::new(ledger),
            ctx: Box::new(TaskContext::new(task, self.limit)),
            tools: Arc::new(tools),
        })
    }
}
