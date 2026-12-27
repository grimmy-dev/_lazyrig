//! What every agent of one session shares.

use std::sync::Arc;

use lazyrig_core::event::Event;
use lazyrig_ports::{Clock, Models, Settings, ToolRunner};
use tokio::sync::mpsc;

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
}

impl Rig {
    /// Wrap the ports and the event sender for one session.
    #[must_use]
    pub fn new(adapters: Adapters, events: mpsc::Sender<Event>) -> Arc<Self> {
        Arc::new(Self { adapters, events })
    }
}
