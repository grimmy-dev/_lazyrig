//! In-memory ports for agent tests.

use std::sync::{Arc, Mutex};

use lazyrig_agent::{Adapters, Rig, Setup};
use lazyrig_core::{
    event::Event,
    id::ConvId,
    ledger::NewMessage,
    prompt::{Msg, Step},
    provider::{Provider, Providers},
    scope::Scope,
};
use lazyrig_ports::{
    Context, ContextError, FrameStream, Ledger, LedgerError, ModelCall, Models, Settings,
};
use tokio::sync::mpsc;

/// Keeps every appended line.
#[derive(Default)]
pub struct FakeLedger {
    lines: Mutex<Vec<NewMessage>>,
}

impl FakeLedger {
    /// The text of every line, in order.
    pub fn contents(&self) -> Vec<String> {
        let lines = self.lines.lock().unwrap();
        lines.iter().map(|line| line.content.clone()).collect()
    }
}

impl Ledger for FakeLedger {
    fn append(&self, msg: NewMessage) -> Result<ConvId, LedgerError> {
        self.lines.lock().unwrap().push(msg);
        Ok("c0000001".parse().unwrap())
    }
}

struct FakeContext(Vec<Msg>);

impl Context for FakeContext {
    fn build(&mut self) -> Result<(), ContextError> {
        Ok(())
    }

    fn step(&mut self, _step: Step) {}

    fn messages(&self) -> &[Msg] {
        &self.0
    }
}

struct FakeModels;

impl Models for FakeModels {
    fn send(&self, _call: ModelCall<'_>) -> FrameStream<'_> {
        Box::pin(futures_util::stream::empty())
    }
}

struct FakeSettings;

impl Settings for FakeSettings {
    fn providers(&self) -> Providers {
        Providers::default().with(Provider::Gemini)
    }
}

/// A session rig on fakes, its event receiver, a session setup and its ledger.
pub fn setup() -> (Arc<Rig>, mpsc::Receiver<Event>, Setup, Arc<FakeLedger>) {
    let (events, rx) = mpsc::channel(256);
    let rig = Rig::new(
        Adapters {
            models: Arc::new(FakeModels),
            settings: Arc::new(FakeSettings),
        },
        events,
    );
    let ledger = Arc::new(FakeLedger::default());
    let setup = Setup {
        scope: Scope::Session,
        params: Provider::Gemini.default_params(),
        ledger: Arc::clone(&ledger) as Arc<dyn Ledger>,
        ctx: Box::new(FakeContext(Vec::new())),
    };
    (rig, rx, setup, ledger)
}
