//! Wire the adapters into a running agent. The one place that names concrete types.

use std::sync::Arc;

use lazyrig_agent::{Adapters, Agent, Rig, Setup};
use lazyrig_core::{event::Event, provider::Provider, scope::Scope};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::testkit::{EchoModels, FixedSettings, Memory, MemoryContext};

/// Event slots between the agents and the frontend.
const EVENTS: usize = 256;

/// A started session: its agent, the events it sends and the header line.
pub(crate) struct Booted {
    pub agent: Agent,
    pub events: mpsc::Receiver<Event>,
    pub header: String,
}

/// Start one session on the default provider.
pub(crate) fn boot(root: &CancellationToken) -> Booted {
    let (events_tx, events) = mpsc::channel(EVENTS);
    let adapters = Adapters {
        models: Arc::new(EchoModels),
        settings: Arc::new(FixedSettings),
    };
    let rig = Rig::new(adapters, events_tx);

    let params = Provider::Gemini.default_params();
    let header = format!(
        "lazyrig {} · {}/{}",
        env!("CARGO_PKG_VERSION"),
        params.provider,
        params.model
    );

    let memory = Memory::default();
    let setup = Setup {
        scope: Scope::Session,
        params,
        ledger: Arc::new(memory.clone()),
        ctx: Box::new(MemoryContext::new(memory)),
    };
    let agent = Agent::start_session(rig, setup, root);
    Booted {
        agent,
        events,
        header,
    }
}
