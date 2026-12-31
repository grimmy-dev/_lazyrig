//! The task that owns one scope and runs its turns.

use std::{sync::Arc, time::Duration};

use lazyrig_core::{
    event::{Event, EventKind},
    provider::EntityParams,
    scope::Scope,
};
use lazyrig_ports::{Context, Ledger};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, field::Empty};

use crate::{
    agent::{NextParams, OpenQuestion, Setup, Shared, TurnStop},
    jobs::{Ended, Jobs},
    rig::Rig,
    turn,
};

/// Most turns in a row that start by themselves.
const UNASKED_MAX: u8 = 10;
/// Longest wait for background work at the end. A command gets 2 s to clean up, then the kill.
const STOP_MAX: Duration = Duration::from_secs(4);

/// A message to the worker.
pub(crate) enum Input {
    /// A user line.
    Send(String),
}

/// Owns one scope and runs its turns one at a time. Nothing else touches its state, so it
/// needs no lock.
pub(crate) struct Worker {
    pub(crate) rig: Arc<Rig>,
    pub(crate) scope: Scope,
    pub(crate) params: EntityParams,
    pub(crate) ledger: Arc<dyn Ledger>,
    pub(crate) ctx: Box<dyn Context>,
    pub(crate) question: OpenQuestion,
    pub(crate) jobs: Jobs,
    /// Turns in a row that no user line started.
    unasked: u8,
    inbox: mpsc::Receiver<Input>,
    pub(crate) token: CancellationToken,
    turn_stop: TurnStop,
    next_params: NextParams,
    job_stopped: Arc<Notify>,
}

impl Worker {
    pub(crate) fn new(
        rig: Arc<Rig>,
        setup: Setup,
        inbox: mpsc::Receiver<Input>,
        token: CancellationToken,
        shared: Shared,
    ) -> Self {
        let Shared {
            turn_stop,
            question,
            next_params,
            running,
            job_stopped,
        } = shared;
        let Setup {
            scope,
            params,
            ledger,
            ctx,
        } = setup;
        Self {
            rig,
            scope,
            params,
            ledger,
            ctx,
            question,
            jobs: Jobs::new(running),
            unasked: 0,
            inbox,
            token,
            turn_stop,
            next_params,
            job_stopped,
        }
    }

    /// Serve the inbox until the agent token fires or the handle is gone.
    pub(crate) async fn run(mut self) {
        loop {
            tokio::select! {
                // A close wins over a queued line.
                biased;
                () = self.token.cancelled() => break,
                input = self.inbox.recv() => match input {
                    Some(Input::Send(text)) => {
                        self.unasked = 0;
                        self.run_turn(Some(text)).await;
                    }
                    None => break,
                },
                // The user is there, so the end of that job may start a turn again.
                () = self.job_stopped.notified() => self.unasked = 0,
                // Later ends wait for the next user line, so a model cannot go on alone for ever.
                Some(ended) = self.jobs.next(), if self.unasked < UNASKED_MAX => {
                    self.unasked += 1;
                    self.jobs.put_back(ended);
                    self.run_turn(None).await;
                }
            }
        }
        self.jobs.stop_all(STOP_MAX).await;
    }

    /// The lines for the model about the jobs that ended. The user sees each one too.
    pub(crate) async fn landed(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        for ended in self.jobs.ended() {
            lines.push(ended.line());
            let Ended { id, how } = ended;
            self.emit(EventKind::ShellEnd { id, how }).await;
        }
        lines
    }

    /// One turn for a user line, for jobs that ended, or for both.
    async fn run_turn(&mut self, text: Option<String>) {
        let next = self.next_params.lock().take();
        if let Some(params) = next {
            self.params = params;
        }
        let landed = self.landed().await;
        let cancel = self.token.child_token();
        // Each lock is one statement, so no guard lives across an await.
        *self.turn_stop.lock() = Some(cancel.clone());
        // Every line logged inside a turn carries these, whatever crate it comes from.
        let span = tracing::info_span!("turn", scope = %self.scope, conv = Empty);
        turn::run(self, text, landed, &cancel)
            .instrument(span)
            .await;
        *self.turn_stop.lock() = None;
    }

    /// Send one event for this scope to the frontend.
    pub(crate) async fn emit(&mut self, kind: EventKind) {
        let event = Event {
            scope: self.scope,
            kind,
        };
        // The receiver outlives every agent, so this only fails in teardown, where losing
        // the event is fine.
        let _ = self.rig.events.send(event).await;
    }
}
