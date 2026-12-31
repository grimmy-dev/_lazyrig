//! Makes what a subagent works with.

use std::sync::Arc;

use lazyrig_core::{id::SubagentId, provider::EntityParams};

use crate::{Context, Ledger, LedgerError, ToolRunner};

/// What one subagent works with. All of it is its own, so nothing of it reaches the talk of its parent.
pub struct Child {
    /// Its id.
    pub id: SubagentId,
    /// Where its lines are kept.
    pub ledger: Arc<dyn Ledger>,
    /// What its model sees.
    pub ctx: Box<dyn Context>,
    /// The tools it may use.
    pub tools: Arc<dyn ToolRunner>,
}

/// Makes subagents for one session. An agent without it cannot start any.
pub trait Children: Send + Sync {
    /// A new subagent for `task`, which will run on `params`.
    ///
    /// # Errors
    ///
    /// See [`LedgerError`].
    fn new_child(&self, task: &str, params: &EntityParams) -> Result<Child, LedgerError>;
}
