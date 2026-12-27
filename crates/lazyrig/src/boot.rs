//! Wire the adapters into a running agent. The one place that names concrete types.

use std::sync::Arc;

use anyhow::bail;
use lazyrig_agent::{Adapters, Agent, Rig, Setup};
use lazyrig_config::{Config, Defaults, INIT_FILE};
use lazyrig_core::{event::Event, scope::Scope};
use lazyrig_disk::paths;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::testkit::{EchoModels, Memory, MemoryContext};

/// Event slots between the agents and the frontend.
const EVENTS: usize = 256;

/// A started session: its agent, the events it sends and the header line.
pub(crate) struct Booted {
    pub agent: Agent,
    pub events: mpsc::Receiver<Event>,
    pub header: String,
}

/// Start one session on the model set in the config. Config warnings go to stderr.
///
/// # Errors
/// Fails when home or the config cannot be read, or when no usable model is set.
pub(crate) fn boot(root: &CancellationToken) -> anyhow::Result<Booted> {
    let home = paths::ensure_home()?;
    let config = Config::load(&home)?;
    for warning in config.warnings() {
        eprintln!("config: {warning}");
    }
    let Defaults::Ready(params) = config.defaults().clone() else {
        bail!(
            "no model is set. Declare a provider and a model in {}:\n\n  \
             providers.<name> = {{ dialect = \"chat-completions\", base_url = \"https://...\" }}\n  \
             model = \"<name>/<model id>\"",
            home.join(INIT_FILE).display()
        );
    };

    let (events_tx, events) = mpsc::channel(EVENTS);
    let adapters = Adapters {
        models: Arc::new(EchoModels),
        settings: Arc::new(config),
    };
    let rig = Rig::new(adapters, events_tx);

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
    Ok(Booted {
        agent,
        events,
        header,
    })
}
