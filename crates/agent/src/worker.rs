//! The task that owns one scope and runs its turns.

use std::sync::Arc;

use lazyrig_core::{
    event::{Event, EventKind},
    provider::EntityParams,
    scope::Scope,
};
use lazyrig_ports::{Context, Ledger};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, field::Empty};

use crate::{
    agent::{OpenQuestion, Setup, TurnStop},
    rig::Rig,
    turn,
};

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
    inbox: mpsc::Receiver<Input>,
    token: CancellationToken,
    turn_stop: TurnStop,
}

impl Worker {
    pub(crate) fn new(
        rig: Arc<Rig>,
        setup: Setup,
        inbox: mpsc::Receiver<Input>,
        token: CancellationToken,
        (turn_stop, question): (TurnStop, OpenQuestion),
    ) -> Self {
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
            inbox,
            token,
            turn_stop,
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
                    Some(Input::Send(text)) => self.run_turn(text).await,
                    None => break,
                },
            }
        }
    }

    async fn run_turn(&mut self, text: String) {
        let cancel = self.token.child_token();
        // Each lock is one statement, so no guard lives across an await.
        *self.turn_stop.lock() = Some(cancel.clone());
        // Every line logged inside a turn carries these, whatever crate it comes from.
        let span = tracing::info_span!("turn", scope = %self.scope, conv = Empty);
        turn::run(self, text, &cancel).instrument(span).await;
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
