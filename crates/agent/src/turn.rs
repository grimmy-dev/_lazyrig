//! One turn, from the user line to `TurnEnd`.

use std::{sync::Arc, time::Duration};

use futures_util::StreamExt;
use lazyrig_core::{
    event::{Accepted, EventKind, Failure, MARK_CANCELLED, MARK_OUTPUT_LIMIT, MARK_REFUSED},
    ledger::{NewMessage, Role, Turn, Usage},
    prompt::{Frame, Part, Step, StopReason, UsageDelta},
    provider::ProviderName,
    status::Status,
    time::{TickId, TickKind},
};
use lazyrig_ports::{ModelCall, ModelError};
use tokio_util::sync::CancellationToken;

use crate::worker::Worker;

/// Run one turn for `text`: record the line, call the model, record the reply.
pub(crate) async fn run(w: &mut Worker, text: String, cancel: &CancellationToken) {
    let clock = &w.rig.adapters.clock;
    let tick = clock.start(TickKind::Turn, w.scope, None, None);
    let line = NewMessage {
        turn: Turn::New,
        role: Role::User,
        content: text,
        usage: None,
        duration: None,
    };
    let conv = match w.ledger.append(line) {
        Ok(conv) => conv,
        Err(err) => {
            let detail = err.to_string().into();
            return fail(w, Failure::Ledger { detail }, tick).await;
        }
    };
    tracing::Span::current().record("conv", tracing::field::display(conv));
    w.emit(EventKind::TurnStart { conv }).await;
    w.emit(EventKind::Accepted(Accepted::Message)).await;

    let mut step = Step::default();
    let outcome = call_model(w, cancel, &mut step).await;
    finish(w, outcome, step, tick).await;
}

/// End a turn whose user line never reached the ledger. There is no conv to reply into.
async fn fail(w: &mut Worker, failure: Failure, tick: TickId) {
    let took = stop(w, tick);
    log_end(Status::Error, took, UsageDelta::default(), Some(&failure));
    w.emit(EventKind::Failed(Box::new(failure))).await;
    w.emit(EventKind::TurnEnd {
        status: Status::Error,
        took,
    })
    .await;
}

/// End the turn's tick and say how long it ran.
fn stop(w: &Worker, tick: TickId) -> Duration {
    w.rig.adapters.clock.stop(tick).unwrap_or_default()
}

/// One log line per turn. The provider's own text stays out: it can echo the prompt.
fn log_end(status: Status, took: Duration, used: UsageDelta, failure: Option<&Failure>) {
    let (input, output) = (used.input, used.output);
    match failure {
        None => tracing::info!(?status, ?took, input, output, "turn ended"),
        Some(Failure::Context { detail } | Failure::Ledger { detail }) => {
            tracing::error!(?took, %detail, "turn failed on session data");
        }
        Some(failure) => {
            let why = failure.kind();
            tracing::warn!(why, ?took, input, output, "turn failed");
        }
    }
}

/// How the model part of a turn ended.
enum Outcome {
    /// The model finished.
    Done,
    /// The reply hit `max_output`.
    OutputLimit,
    /// The model refused.
    Refused,
    /// The user stopped the turn.
    Cancelled,
    /// Something broke.
    Failed(Failure),
}

impl Outcome {
    /// The status `TurnEnd` reports.
    fn status(&self) -> Status {
        match self {
            Self::Done | Self::OutputLimit | Self::Refused => Status::Closed,
            Self::Cancelled => Status::Cancelled,
            Self::Failed(_) => Status::Error,
        }
    }

    /// Append this outcome's marker to the reply, on its own line.
    fn marker(&self, content: &mut String) {
        let mark = match self {
            Self::Done => return,
            Self::OutputLimit => MARK_OUTPUT_LIMIT,
            Self::Refused => MARK_REFUSED,
            Self::Cancelled => MARK_CANCELLED,
            Self::Failed(failure) => {
                new_line(content);
                failure.push_marker(content);
                return;
            }
        };
        new_line(content);
        content.push_str(mark);
    }
}

/// Start a new line, unless the text is empty.
fn new_line(content: &mut String) {
    if !content.is_empty() {
        content.push('\n');
    }
}

/// Map a port error to the failure the frontend shows. `provider` fills in for `Decode`.
fn model_failure(err: ModelError, provider: ProviderName) -> Failure {
    match err {
        ModelError::Auth { provider, status } => Failure::Auth { provider, status },
        ModelError::Credential { provider, kind } => Failure::Credential { provider, kind },
        ModelError::Http {
            provider,
            status,
            detail,
            retryable,
            retry_after,
        } => Failure::Provider {
            provider,
            status,
            detail,
            retryable,
            retry_after,
        },
        ModelError::Truncated { bytes } => Failure::Truncated { bytes },
        ModelError::Decode(detail) => Failure::Provider {
            provider,
            status: None,
            detail,
            retryable: false,
            retry_after: None,
        },
    }
}

/// Build the context, call the model and stream the reply into `step` and the frontend.
/// Writes nothing to the ledger; `finish` does.
async fn call_model(w: &mut Worker, cancel: &CancellationToken, step: &mut Step) -> Outcome {
    if let Err(err) = w.ctx.build() {
        let detail = err.to_string().into();
        return Outcome::Failed(Failure::Context { detail });
    }
    let provider = w.params.provider.clone();
    let enabled = w.rig.adapters.settings.providers();
    let Some(record) = enabled.iter().find(|record| record.name == provider) else {
        return Outcome::Failed(Failure::NoProvider { provider });
    };

    // A local Arc, so the stream borrows it and not `w`: `emit` below needs `&mut w`.
    let models = Arc::clone(&w.rig.adapters.models);
    let model: Arc<str> = Arc::from(&*w.params.model);
    let call = ModelCall {
        provider: record,
        model: &w.params.model,
        messages: w.ctx.messages(),
        generation: w.params.generation,
    };
    let mut stream = models.send(call);

    loop {
        tokio::select! {
            // A stop press wins over a waiting frame.
            biased;
            () = cancel.cancelled() => return Outcome::Cancelled,
            frame = stream.next() => match frame {
                Some(Ok(Frame::Text(delta))) => {
                    // Copy into the step first: the event takes the box.
                    step.push_text(&delta);
                    w.emit(EventKind::Text(delta)).await;
                }
                Some(Ok(Frame::Usage(counts))) => {
                    step.usage = counts;
                    let usage = Usage { provider: provider.clone(), model: Arc::clone(&model), counts };
                    w.emit(EventKind::Usage(Box::new(usage))).await;
                }
                // Not content: the step keeps nothing, the frontend shows the wait.
                Some(Ok(Frame::Retrying { attempt, after, reason })) => {
                    w.emit(EventKind::Retrying { attempt, after, reason }).await;
                }
                Some(Ok(Frame::Done(StopReason::End))) => return Outcome::Done,
                Some(Ok(Frame::Done(StopReason::MaxTokens))) => return Outcome::OutputLimit,
                Some(Ok(Frame::Done(StopReason::Refusal))) => return Outcome::Refused,
                Some(Err(err)) => return Outcome::Failed(model_failure(err, provider)),
                // The stream ended without `Done`: the connection dropped mid-reply.
                None => return Outcome::Failed(Failure::Truncated { bytes: text_len(step) }),
            },
        }
    }
}

/// Bytes of reply text in the step.
fn text_len(step: &Step) -> usize {
    step.parts
        .iter()
        .map(|Part::Text { text }| text.len())
        .sum()
}

/// Write the assistant line, then report how the turn ended. Every turn with a conv ends here.
async fn finish(w: &mut Worker, outcome: Outcome, step: Step, tick: TickId) {
    let took = stop(w, tick);
    let mut content = String::new();
    // By value, so each part's String moves out instead of being copied.
    for Part::Text { text } in step.parts {
        if content.is_empty() {
            content = text;
        } else {
            content.push_str(&text);
        }
    }
    outcome.marker(&mut content);

    // All-zero counts mean the model never answered: nothing worth storing.
    let usage = (step.usage != UsageDelta::default()).then(|| Usage {
        provider: w.params.provider.clone(),
        model: Arc::from(&*w.params.model),
        counts: step.usage,
    });
    let line = NewMessage {
        turn: Turn::Same,
        role: Role::Assistant,
        content,
        usage,
        duration: Some(u32::try_from(took.as_millis()).unwrap_or(u32::MAX)),
    };
    // A reply that could not be saved makes the turn an error, whatever the model did.
    let outcome = match w.ledger.append(line) {
        Ok(_) => outcome,
        Err(err) => {
            let detail = err.to_string().into();
            Outcome::Failed(Failure::Ledger { detail })
        }
    };

    // Read the status first: the `if let` below moves the failure out.
    let status = outcome.status();
    let failure = match &outcome {
        Outcome::Failed(failure) => Some(failure),
        _ => None,
    };
    log_end(status, took, step.usage, failure);
    if let Outcome::Failed(failure) = outcome {
        w.emit(EventKind::Failed(Box::new(failure))).await;
    }
    w.emit(EventKind::TurnEnd { status, took }).await;
}
