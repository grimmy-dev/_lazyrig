//! The handle the binary holds for one scope.

use std::{error::Error, fmt, sync::Arc};

use lazyrig_core::{event::Answer, provider::EntityParams, scope::Scope};
use lazyrig_ports::{Context, Ledger};
use parking_lot::Mutex;
use tokio::{
    sync::{
        mpsc::{self, error::TrySendError},
        oneshot,
    },
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

use crate::{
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

/// Handle to one running scope. End it with `close`; dropping it aborts the worker.
pub struct Agent {
    scope: Scope,
    inbox: mpsc::Sender<Input>,
    token: CancellationToken,
    turn_stop: TurnStop,
    question: OpenQuestion,
    task: Option<JoinHandle<()>>,
}

impl Agent {
    /// Spawn the worker for `setup.scope`. Its token is a child of `root`, so cancelling
    /// `root` stops it too.
    #[must_use]
    pub fn start_session(rig: Arc<Rig>, setup: Setup, root: &CancellationToken) -> Self {
        let (inbox, rx) = mpsc::channel(INBOX);
        let token = root.child_token();
        let turn_stop = TurnStop::default();
        let question = OpenQuestion::default();
        let scope = setup.scope;
        let shared = (Arc::clone(&turn_stop), Arc::clone(&question));
        let worker = Worker::new(rig, setup, rx, token.clone(), shared);
        let task = tokio::spawn(worker.run());
        Self {
            scope,
            inbox,
            token,
            turn_stop,
            question,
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
        if let Some(turn) = self.turn_stop.lock().as_ref() {
            turn.cancel();
        }
    }

    /// Answer the open `Approval`. With none open it does nothing, so a late yes allows nothing.
    pub fn answer(&self, answer: Answer) {
        if let Some(question) = self.question.lock().take() {
            // The turn may have stopped just now: then nobody waits for it.
            let _ = question.send(answer);
        }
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
