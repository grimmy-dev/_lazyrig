//! The handle the binary holds for one scope.

use std::{error::Error, fmt, sync::Arc};

use lazyrig_core::{
    event::Answer, id::ToolId, prompt::Running, provider::EntityParams, scope::Scope,
};
use lazyrig_ports::{Context, Ledger};
use parking_lot::Mutex;
use tokio::{
    sync::{
        Notify,
        mpsc::{self, error::TrySendError},
        oneshot,
    },
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

use crate::{
    jobs::RunningJobs,
    rig::Rig,
    worker::{Input, Worker},
};

/// Lines one agent queues before `send` refuses.
pub const INBOX: usize = 32;

/// What one scope starts with.
pub struct Setup {
    /// The scope this agent runs.
    pub scope: Scope,
    /// Model and knobs for its turns.
    pub params: EntityParams,
    /// The scope's own ledger.
    pub ledger: Arc<dyn Ledger>,
    /// The scope's own context.
    pub ctx: Box<dyn Context>,
}

/// Why `send` refused a line.
#[derive(Debug, PartialEq, Eq)]
pub enum InputError {
    /// The inbox is full. The text comes back so the frontend can keep it.
    Full(String),
    /// The worker has ended.
    Closed,
}

/// Why `close` failed.
#[derive(Debug, PartialEq, Eq)]
pub enum AgentError {
    /// The worker task panicked.
    Crashed,
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full(_) => f.write_str("agent is busy, line not queued"),
            Self::Closed => f.write_str("agent has stopped"),
        }
    }
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Crashed => f.write_str("agent task panicked"),
        }
    }
}

impl Error for InputError {}
impl Error for AgentError {}

/// The running turn's token, shared by the handle and the worker. `None` while idle.
pub(crate) type TurnStop = Arc<Mutex<Option<CancellationToken>>>;

/// Where the answer to the open question goes, shared like [`TurnStop`]. `None` with no question open.
pub(crate) type OpenQuestion = Arc<Mutex<Option<oneshot::Sender<Answer>>>>;

/// What the next turn runs on, when it changed. Shared like [`TurnStop`].
pub(crate) type NextParams = Arc<Mutex<Option<EntityParams>>>;

/// What the handle and the worker share.
#[derive(Clone, Default)]
pub(crate) struct Shared {
    pub(crate) turn_stop: TurnStop,
    pub(crate) question: OpenQuestion,
    pub(crate) next_params: NextParams,
    pub(crate) running: RunningJobs,
    /// The user stopped a job.
    pub(crate) job_stopped: Arc<Notify>,
}

/// Handle to one running scope. End it with `close`; dropping it aborts the worker.
pub struct Agent {
    scope: Scope,
    inbox: mpsc::Sender<Input>,
    token: CancellationToken,
    shared: Shared,
    task: Option<JoinHandle<()>>,
}

impl Agent {
    /// Spawn the worker for `setup.scope`. Its token is a child of `root`, so cancelling
    /// `root` stops it too.
    #[must_use]
    pub fn start_session(rig: Arc<Rig>, setup: Setup, root: &CancellationToken) -> Self {
        let (inbox, rx) = mpsc::channel(INBOX);
        let token = root.child_token();
        let shared = Shared::default();
        let scope = setup.scope;
        let worker = Worker::new(rig, setup, rx, token.clone(), shared.clone());
        let task = tokio::spawn(worker.run());
        Self {
            scope,
            inbox,
            token,
            shared,
            task: Some(task),
        }
    }

    /// Queue a user line. Never waits.
    ///
    /// # Errors
    ///
    /// `Full` gives the text back; `Closed` means the worker has ended.
    pub fn send(&self, text: String) -> Result<(), InputError> {
        self.inbox
            .try_send(Input::Send(text))
            .map_err(|err| match err {
                TrySendError::Full(Input::Send(text)) => InputError::Full(text),
                TrySendError::Closed(_) => InputError::Closed,
            })
    }

    /// Cancel the running turn, if any. The agent stays up for the next line.
    pub fn stop_turn(&self) {
        if let Some(turn) = self.shared.turn_stop.lock().as_ref() {
            turn.cancel();
        }
    }

    /// Answer the open `Approval`. With none open it does nothing, so a late yes allows nothing.
    pub fn answer(&self, answer: Answer) {
        if let Some(question) = self.shared.question.lock().take() {
            // The turn may have stopped just now: then nobody waits for it.
            let _ = question.send(answer);
        }
    }

    /// Run the next turns on `params`. A running turn ends on what it started with.
    pub fn set_params(&self, params: EntityParams) {
        *self.shared.next_params.lock() = Some(params);
    }

    /// The commands that run in the background now, oldest first.
    #[must_use]
    pub fn running(&self) -> Vec<Running> {
        self.shared.running.list()
    }

    /// Stop one background command. Its end comes as an event, and the model hears of it. False when no such
    /// command runs.
    #[must_use]
    pub fn stop_task(&self, id: ToolId) -> bool {
        let is_running = self.shared.running.cancel(id);
        if is_running {
            self.shared.job_stopped.notify_one();
        }
        is_running
    }

    /// The scope this agent runs.
    #[must_use]
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// Stop the worker and wait for it to finish.
    ///
    /// # Errors
    ///
    /// `Crashed` if the worker panicked.
    pub async fn close(mut self) -> Result<(), AgentError> {
        self.token.cancel();
        let Some(task) = self.task.take() else {
            return Ok(());
        };
        match task.await {
            Err(err) if err.is_panic() => Err(AgentError::Crashed),
            _ => Ok(()),
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        // Safety net for a handle dropped without `close`; after `close` the task is gone.
        if let Some(task) = self.task.take() {
            self.token.cancel();
            task.abort();
        }
    }
}
