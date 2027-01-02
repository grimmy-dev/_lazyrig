//! In-memory ports for agent tests.

use std::{
    collections::VecDeque,
    num::NonZeroU64,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::{StreamExt, stream};
use lazyrig_agent::{Adapters, Rig, Setup};
use lazyrig_core::{
    event::{ApprovalRequest, Event},
    id::{ConvId, ToolId},
    ledger::{ArchiveFold, NewMessage, ToolRecord},
    prompt::{Frame, Msg, Part, Running, Step, StopReason, ToolCall, ToolDef, ToolResult},
    provider::{Dialect, EntityParams, Generation, ProviderRecord},
    pulse::Pulse,
    scope::Scope,
    time::{Expiry, TickId, TickKind, WatchKind},
};
use lazyrig_ports::{
    Background, Child, Children, Clock, Context, ContextError, FoldRequest, FrameStream, Ledger,
    LedgerError, Limits, ModelCall, ModelError, Models, NamedFuture, NotSaved, PrepareFuture,
    PreparedCall, Settings, Stops, ToolOutput, ToolRunner, Watch,
};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// What every turn takes on the fake clock.
pub const TURN: Duration = Duration::from_millis(1500);

/// Keeps every appended line.
#[derive(Default)]
pub struct FakeLedger {
    pub lines: Mutex<Vec<NewMessage>>,
    /// Every fold that was saved.
    pub folds: Mutex<Vec<ArchiveFold>>,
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

    fn record_tool(&self, _: ToolRecord<'_>) -> Result<(), LedgerError> {
        Ok(())
    }

    fn save_fold(&self, fold: &ArchiveFold) -> Result<(), LedgerError> {
        self.folds.lock().unwrap().push(fold.clone());
        Ok(())
    }
}

/// Asks for `folds` folds before it builds.
#[derive(Default)]
pub struct FakeContext {
    pub folds: usize,
    messages: Vec<Msg>,
    /// What each build got from the files that the user named.
    pub named: Arc<Mutex<Vec<String>>>,
    /// Every tool result.
    fed: Arc<Mutex<Vec<String>>>,
}

impl FakeContext {
    pub fn folding(folds: usize) -> Self {
        Self {
            folds,
            ..Self::default()
        }
    }
}

impl Context for FakeContext {
    fn build(&mut self, _: &[Running], named: &str) -> Result<(), ContextError> {
        self.named.lock().unwrap().push(named.to_owned());
        if self.folds == 0 {
            return Ok(());
        }
        self.folds -= 1;
        Err(ContextError::HeadTooBig(Box::new(FoldRequest {
            system: FOLD,
            rows: Msg::User(Vec::new()),
            first: "c0000000".parse().unwrap(),
            upto: "c0000006".parse().unwrap(),
            turns: 7,
        })))
    }

    fn step(&mut self, step: Step) {
        self.messages.push(Msg::Assistant(step.parts));
    }

    fn feed(&mut self, results: Vec<ToolResult>) {
        let texts = results.iter().map(|result| result.text.clone());
        self.fed.lock().unwrap().extend(texts);
        self.messages.push(Msg::Tool(results));
    }

    fn messages(&self) -> &[Msg] {
        &self.messages
    }
}

/// Frames the fake model sends, in order.
pub type Script = Vec<Result<Frame, ModelError>>;

/// Plays one script per call, then ends, or waits forever when `hang` is set. With no script left it
/// replies with the last tool result.
struct FakeModels {
    scripts: Mutex<VecDeque<Script>>,
    /// The same for the calls of subagents.
    child_scripts: Mutex<VecDeque<Script>>,
    hang: bool,
}

impl Models for FakeModels {
    fn send(&self, call: ModelCall<'_>) -> FrameStream<'_> {
        assert!(call.system == SYSTEM || call.system == FOLD && call.tools.is_empty());
        // Only a session has the tool that starts a subagent.
        let is_child = !call.tools.iter().any(|def| def.name == "start_subagent");
        let scripts = if is_child && !call.tools.is_empty() {
            &self.child_scripts
        } else {
            &self.scripts
        };
        let script = scripts.lock().unwrap().pop_front();
        let script = script.unwrap_or_else(|| match call.messages {
            [.., Msg::Assistant(parts), Msg::Tool(results)] => {
                assert!(matches!(parts.last(), Some(Part::Call(_))), "{parts:?}");
                vec![
                    Ok(Frame::Text(results[0].text.as_str().into())),
                    Ok(Frame::Done(StopReason::End)),
                ]
            }
            _ => Vec::new(),
        });
        if self.hang {
            Box::pin(stream::iter(script).chain(stream::pending()))
        } else {
            Box::pin(stream::iter(script))
        }
    }
}

/// The system prompt of every call. The fake model checks it.
const SYSTEM: &str = "be brief";
/// The system prompt of a fold.
const FOLD: &str = "sum up";

/// Model calls in one turn.
pub const STEPS: usize = 50;
/// The path that a rule forbids.
pub const FORBIDDEN: &str = ".forbidden";

/// Remembers what was allowed, and never saves it.
#[derive(Default)]
struct FakeSettings(Mutex<Vec<String>>);

impl Settings for FakeSettings {
    fn system(&self) -> Arc<str> {
        SYSTEM.into()
    }

    fn limits(&self) -> Limits {
        Limits {
            steps: STEPS,
            subagents: 4,
        }
    }

    fn is_denied(&self, tool: &str, subject: &str) -> bool {
        (tool, subject) == ("peek", FORBIDDEN)
    }

    fn is_allowed(&self, tool: &str, arg: &str) -> bool {
        self.0.lock().unwrap().contains(&format!("{tool} {arg}"))
    }

    fn remember(&self, tool: &str, arg: &str) -> Result<(), NotSaved> {
        self.0.lock().unwrap().push(format!("{tool} {arg}"));
        Err(NotSaved("no disk".into()))
    }

    fn providers(&self) -> Arc<[ProviderRecord]> {
        Arc::new([ProviderRecord {
            name: "gemini".parse().unwrap(),
            dialect: Dialect::ChatCompletions,
            base_url: "https://example.invalid".into(),
        }])
    }
}

/// Ends the job of `serve`.
pub static SERVED: Notify = Notify::const_new();

/// A job that runs until it is stopped. The one of `serve` also ends when `SERVED` is told: one test only can
/// use it, because all tests share that signal.
fn job(agent: &CancellationToken, tool: &str) -> Background {
    static IDLE: AtomicU32 = AtomicU32::new(100);

    let ends = tool == "serve";
    let id = if ends {
        "t0000005".to_owned()
    } else {
        format!("t{:07}", IDLE.fetch_add(1, Ordering::Relaxed))
    };
    let (tell, done) = oneshot::channel();
    let cancel = agent.child_token();
    let ended = cancel.clone();
    tokio::spawn(async move {
        let how = tokio::select! {
            () = ended.cancelled() => "stopped",
            () = SERVED.notified(), if ends => "exit 0",
        };
        tell.send(how.into()).unwrap();
    });
    Background {
        id: id.parse().unwrap(),
        label: tool.into(),
        done,
        cancel,
    }
}

/// `save` has started.
pub static SAVING: Notify = Notify::const_new();

/// `look` says what it was asked. `peek` does the same, once the user allows it. `save` and
/// `hang` run until the turn stops. Only `save` tells `SAVING`, so one test only can use it.
struct FakeTools;

impl ToolRunner for FakeTools {
    fn defs(&self) -> &[ToolDef] {
        const {
            &[
                ToolDef {
                    name: "look",
                    description: "",
                    params: "{}",
                },
                ToolDef {
                    name: "peek",
                    description: "",
                    params: "{}",
                },
                ToolDef {
                    name: "serve",
                    description: "",
                    params: "{}",
                },
                ToolDef {
                    name: "idle",
                    description: "",
                    params: "{}",
                },
                ToolDef {
                    name: "hang",
                    description: "",
                    params: "{}",
                },
                ToolDef {
                    name: "save",
                    description: "",
                    params: "{}",
                },
            ]
        }
    }

    fn prepare<'a>(&'a self, call: &'a ToolCall, stops: Stops<'a>) -> PrepareFuture<'a> {
        Box::pin(async {
            PreparedCall {
                label: "here".into(),
                subject: None,
                ask: (&*call.name == "peek").then(|| ApprovalRequest {
                    tool: "peek".into(),
                    target: ".env".into(),
                    why: "secret".into(),
                    change: None,
                    always: Some(".env".into()),
                }),
                run: Box::pin(async {
                    if &*call.name == "save" {
                        SAVING.notify_one();
                    }
                    if matches!(&*call.name, "save" | "hang") {
                        stops.turn.cancelled().await;
                    }
                    ToolOutput {
                        text: format!("saw {}", call.args),
                        failed: false,
                        change: None,
                        kept: None,
                        todo: (&*call.name == "look").then(Vec::new),
                        background: ["serve", "idle"]
                            .contains(&&*call.name)
                            .then(|| job(stops.agent, &call.name)),
                    }
                }),
            }
        })
    }

    // Asks for a hidden path only.
    fn show<'a>(&'a self, path: &'a str, _: Stops<'a>) -> NamedFuture<'a> {
        Box::pin(async move {
            let call = ToolCall {
                id: "@".into(),
                name: "peek".into(),
                args: "{}".into(),
                extra: None,
            };
            let ask = ApprovalRequest {
                tool: "peek".into(),
                target: path.into(),
                why: "secret".into(),
                change: None,
                always: Some(path.into()),
            };
            let ready = PreparedCall {
                label: path.into(),
                subject: Some(path.into()),
                ask: path.starts_with('.').then_some(ask),
                run: Box::pin(async move {
                    ToolOutput {
                        text: format!("text of {path}\n"),
                        failed: false,
                        change: None,
                        kept: None,
                        todo: None,
                        background: None,
                    }
                }),
            };
            (call, ready)
        })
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
        Box::new(FakeWatch)
    }
}

/// A timer that never fires.
struct FakeWatch;

impl Watch for FakeWatch {
    fn id(&self) -> TickId {
        TickId::new(NonZeroU64::MIN)
    }

    fn pulse(&self) -> Pulse {
        Pulse::new(Instant::now())
    }

    fn expired(&self) -> Option<Expiry> {
        None
    }

    fn reclassify(&mut self, _: WatchKind) {}

    fn finish(self: Box<Self>) -> Duration {
        TURN
    }
}

/// Gives subagents the ids `sa000000`, `sa000001` and so on, one ledger for all, and the fake tools.
#[derive(Default)]
pub struct FakeChildren {
    made: AtomicU32,
    pub ledger: Arc<FakeLedger>,
    /// Every tool result that a subagent got.
    pub fed: Arc<Mutex<Vec<String>>>,
}

impl Children for FakeChildren {
    fn new_child(&self, _: &str, _: &EntityParams) -> Result<Child, LedgerError> {
        let n = self.made.fetch_add(1, Ordering::Relaxed);
        Ok(Child {
            id: format!("sa{n:06}").parse().unwrap(),
            ledger: Arc::clone(&self.ledger) as _,
            ctx: Box::new(FakeContext {
                fed: Arc::clone(&self.fed),
                ..FakeContext::default()
            }),
            tools: Arc::new(FakeTools),
        })
    }
}

/// A session rig on fakes that plays `scripts`, its event receiver, a session setup and its ledger.
pub fn setup(
    scripts: Vec<Script>,
    hang: bool,
) -> (Arc<Rig>, mpsc::Receiver<Event>, Setup, Arc<FakeLedger>) {
    setup_with_children(scripts, Vec::new(), Arc::default(), hang)
}

/// [`setup`] with subagents that play `child_scripts`.
pub fn setup_with_children(
    scripts: Vec<Script>,
    child_scripts: Vec<Script>,
    children: Arc<FakeChildren>,
    hang: bool,
) -> (Arc<Rig>, mpsc::Receiver<Event>, Setup, Arc<FakeLedger>) {
    let (events, rx) = mpsc::channel(256);
    let rig = Rig::new(
        Adapters {
            models: Arc::new(FakeModels {
                scripts: Mutex::new(scripts.into()),
                child_scripts: Mutex::new(child_scripts.into()),
                hang,
            }),
            settings: Arc::new(FakeSettings::default()),
            tools: Arc::new(FakeTools),
            clock: Arc::new(FakeClock),
            children: Some(children),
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
        ctx: Box::new(FakeContext::folding(0)),
    };
    (rig, rx, setup, ledger)
}
