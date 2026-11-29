//! What every agent of one session shares.

use std::sync::Arc;

use lazyrig_core::event::Event;
use lazyrig_ports::{Models, Settings};
use tokio::sync::mpsc;

/// The ports shared by every agent of a session.
pub struct Adapters {
    /// The model endpoint.
    pub models: Arc<dyn Models>,
    /// The user's settings.
    pub settings: Arc<dyn Settings>,
}

/// One per session: the shared ports and the event channel to the frontend.
pub struct Rig {
    #[expect(dead_code, reason = "the turn loop calls the model from C4")]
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
