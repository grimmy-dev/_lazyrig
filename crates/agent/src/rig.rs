//! What every agent of one session shares.

use std::sync::Arc;

use lazyrig_core::{event::Event, prompt::ToolDef};
use lazyrig_ports::{Children, Clock, Models, Settings, ToolRunner};
use tokio::sync::mpsc;

use crate::{asks::Asks, subagent};

/// Ends background work. The agent has it, because it holds that work.
pub(crate) const STOP_TASK: ToolDef = ToolDef {
    name: "stop_task",
    description: "Stop a command or a subagent that you started in the background, by its id, such as t0000003.",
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
    /// Makes subagents. Without it the model gets no tools to start them.
    pub children: Option<Arc<dyn Children>>,
}

/// One per session: the shared ports and the event channel to the frontend.
pub struct Rig {
    pub(crate) adapters: Adapters,
    pub(crate) events: mpsc::Sender<Event>,
    /// The tools of the tool runner, then the agent's own.
    pub(crate) defs: Vec<ToolDef>,
    pub(crate) asks: Arc<Asks>,
}

impl Rig {
    /// Wrap the ports and the event sender for one session.
    #[must_use]
    pub fn new(adapters: Adapters, events: mpsc::Sender<Event>) -> Arc<Self> {
        Self::with_asks(adapters, events, Arc::default())
    }

    /// The rig of a subagent: the same session, with tools of its own and no subagents.
    pub(crate) fn for_child(&self, tools: Arc<dyn ToolRunner>) -> Arc<Self> {
        let from = &self.adapters;
        let adapters = Adapters {
            models: Arc::clone(&from.models),
            settings: Arc::clone(&from.settings),
            tools,
            clock: Arc::clone(&from.clock),
            children: None,
        };
        Self::with_asks(adapters, self.events.clone(), Arc::clone(&self.asks))
    }

    fn with_asks(adapters: Adapters, events: mpsc::Sender<Event>, asks: Arc<Asks>) -> Arc<Self> {
        let mut defs = adapters.tools.defs().to_vec();
        defs.push(STOP_TASK);
        if adapters.children.is_some() {
            defs.extend([subagent::START, subagent::SEND]);
        }
        Arc::new(Self {
            adapters,
            events,
            defs,
            asks,
        })
    }
}
