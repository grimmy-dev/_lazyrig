//! One turn, from the user line to `TurnEnd`.

use lazyrig_core::{
    event::{Accepted, EventKind, Failure},
    ledger::{NewMessage, Role, Turn},
    status::Status,
};
use tokio_util::sync::CancellationToken;

use crate::worker::Worker;

/// Run one turn for `text`: record the line, build the context, end the turn. The model
/// call and the frame loop land in C4.
pub(crate) async fn run(w: &mut Worker, text: String, _cancel: &CancellationToken) {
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
            return fail(w, Failure::Ledger { detail }).await;
        }
    };
    w.emit(EventKind::TurnStart { conv }).await;
    w.emit(EventKind::Accepted(Accepted::Message)).await;

    if let Err(err) = w.ctx.build() {
        let detail = err.to_string().into();
        return fail(w, Failure::Context { detail }).await;
    }

    w.emit(EventKind::TurnEnd {
        status: Status::Closed,
    })
    .await;
}

/// Report why the turn failed, then end it as `Error`.
async fn fail(w: &mut Worker, failure: Failure) {
    w.emit(EventKind::Failed(Box::new(failure))).await;
    w.emit(EventKind::TurnEnd {
        status: Status::Error,
    })
    .await;
}
