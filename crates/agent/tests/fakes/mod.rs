//! In-memory ports for agent tests.

use std::{
    num::NonZeroU64,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::{StreamExt, stream};
use lazyrig_agent::{Adapters, Rig, Setup};
use lazyrig_core::{
    event::Event,
    id::{ConvId, ToolId},
    ledger::NewMessage,
    prompt::{Frame, Msg, Step},
    provider::{Dialect, EntityParams, Generation, ProviderRecord},
    scope::Scope,
    time::{TickId, TickKind, WatchKind},
};
use lazyrig_ports::{
    Clock, Context, ContextError, FrameStream, Ledger, LedgerError, ModelCall, ModelError, Models,
    Settings, Watch,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// What every turn takes on the fake clock.
pub const TURN: Duration = Duration::from_millis(1500);

/// Keeps every appended line.
#[derive(Default)]
pub struct FakeLedger {
    pub lines: Mutex<Vec<NewMessage>>,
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

/// Frames the fake model sends, in order.
pub type Script = Vec<Result<Frame, ModelError>>;

/// Plays one script, then ends, or waits forever when `hang` is set.
struct FakeModels {
    script: Mutex<Option<Script>>,
    hang: bool,
}

impl Models for FakeModels {
    fn send(&self, _call: ModelCall<'_>) -> FrameStream<'_> {
        let script = self.script.lock().unwrap().take().unwrap_or_default();
        if self.hang {
            Box::pin(stream::iter(script).chain(stream::pending()))
        } else {
            Box::pin(stream::iter(script))
        }
    }
}

struct FakeSettings;

impl Settings for FakeSettings {
    fn providers(&self) -> Arc<[ProviderRecord]> {
        Arc::new([ProviderRecord {
            name: "gemini".parse().unwrap(),
            dialect: Dialect::ChatCompletions,
            base_url: "https://example.invalid".into(),
        }])
    }
}

/// Every tick ran for `TURN`.
struct FakeClock;

impl Clock for FakeClock {
    fn start(&self, _: TickKind, _: Scope, _: Option<ToolId>, _: Option<Arc<str>>) -> TickId {
        TickId::new(NonZeroU64::MIN)
    }

    fn stop(&self, _: TickId) -> Option<Duration> {
        Some(TURN)
    }

    fn elapsed(&self, _: TickId) -> Option<Duration> {
        Some(TURN)
    }

    fn stop_all(&self, _: Scope) -> Duration {
        TURN
    }

    fn watch(
        &self,
        _: WatchKind,
        _: Scope,
        _: Option<ToolId>,
        _: Option<Arc<str>>,
        _: Option<Duration>,
        _: CancellationToken,
    ) -> Box<dyn Watch> {
        unreachable!("a turn arms no timer")
    }
}

/// A session rig on fakes that plays `script`, its event receiver, a session setup and its ledger.
pub fn setup(
    script: Script,
    hang: bool,
) -> (Arc<Rig>, mpsc::Receiver<Event>, Setup, Arc<FakeLedger>) {
    let (events, rx) = mpsc::channel(256);
    let rig = Rig::new(
        Adapters {
            models: Arc::new(FakeModels {
                script: Mutex::new(Some(script)),
                hang,
            }),
            settings: Arc::new(FakeSettings),
            clock: Arc::new(FakeClock),
        },
        events,
    );
    let ledger = Arc::new(FakeLedger::default());
    let setup = Setup {
        scope: Scope::Session,
        params: EntityParams {
            provider: "gemini".parse().unwrap(),
            model: "gemini-test".into(),
            generation: Generation::default(),
        },
        ledger: Arc::clone(&ledger) as Arc<dyn Ledger>,
        ctx: Box::new(FakeContext(Vec::new())),
    };
    (rig, rx, setup, ledger)
}
