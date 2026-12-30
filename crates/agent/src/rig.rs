//! What every agent of one session shares.

use std::sync::Arc;

use lazyrig_core::{event::Event, prompt::ToolDef};
use lazyrig_ports::{Clock, Models, Settings, ToolRunner};
use tokio::sync::mpsc;

/// Ends background work. The agent has it, because it holds that work.
pub(crate) const STOP_TASK: ToolDef = ToolDef {
    name: "stop_task",
    description: "Stop a command that you started in the background, by its id, such as t0000003.",
    params: r#"{"type":"object","properties":{"id":{"type":"string","description":"The id"}},"required":["id"]}"#,
};

/// The ports shared by every agent of a session.
pub struct Adapters {
    /// The model endpoint.
    pub models: Arc<dyn Models>,
    /// The user's settings.
    pub settings: Arc<dyn Settings>,
    /// The tools the model may call.
    pub tools: Arc<dyn ToolRunner>,
    /// Times each turn.
    pub clock: Arc<dyn Clock>,
}

/// One per session: the shared ports and the event channel to the frontend.
pub struct Rig {
    pub(crate) adapters: Adapters,
    pub(crate) events: mpsc::Sender<Event>,
    /// The tools of the tool runner, then the agent's own.
    pub(crate) defs: Vec<ToolDef>,
}

impl Rig {
    /// Wrap the ports and the event sender for one session.
    #[must_use]
    pub fn new(adapters: Adapters, events: mpsc::Sender<Event>) -> Arc<Self> {
        let mut defs = adapters.tools.defs().to_vec();
        defs.push(STOP_TASK);
        Arc::new(Self {
            adapters,
            events,
            defs,
        })
    }
}
