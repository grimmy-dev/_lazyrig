//! Keeps the archive small: a model call turns the oldest archive rows into one.

use std::{slice, sync::Arc};

use futures_util::StreamExt;
use lazyrig_core::{
    event::{EventKind, Failure},
    ledger::ArchiveFold,
    prompt::Frame,
    provider::{Effort, Generation, ProviderRecord},
};
use lazyrig_ports::{ContextError, FoldRequest, ModelCall, Models};
use tokio_util::sync::CancellationToken;

use crate::{
    turn::{Outcome, or_stop},
    worker::Worker,
};

/// Most folds before one turn. Each takes half of the rows.
const FOLDS_MAX: usize = 3;
/// Most tokens of one summary.
const OUTPUT_MAX: u32 = 512;

/// Builds the context for a turn, and folds the archive first when it takes too much room. What was folded is
/// saved, so a turn that fails here leaves less to do for the next one.
pub(crate) async fn build(
    w: &mut Worker,
    record: &ProviderRecord,
    named: &str,
    cancel: &CancellationToken,
) -> Result<(), Outcome> {
    for folds in 0.. {
        let request = match w.ctx.build(&w.jobs.running(), named) {
            Ok(()) => return Ok(()),
            Err(ContextError::HeadTooBig(request)) if folds < FOLDS_MAX => request,
            Err(err) => {
                let detail = err.to_string().into();
                return Err(Outcome::Failed(Failure::Context { detail }));
            }
        };
        w.emit(EventKind::CondenseStart).await;
        let folded = fold(w, record, &request, cancel).await;
        // Also after a stop or a failure: the screen shows the wait until this comes.
        w.emit(EventKind::CondenseEnd).await;
        folded?;
    }
    Ok(())
}

/// One fold: summary, then save. With no summary the row only says how many turns it stands for.
async fn fold(
    w: &mut Worker,
    record: &ProviderRecord,
    request: &FoldRequest,
    cancel: &CancellationToken,
) -> Result<(), Outcome> {
    let models = Arc::clone(&w.rig.adapters.models);
    let summary = summary(&*models, record, &w.params.model, request);
    let summary = or_stop(cancel, summary).await?;
    tracing::info!(
        turns = request.turns,
        summed = summary.is_some(),
        "archive folded"
    );
    let text = summary.unwrap_or_else(|| format!("({} older turns, recall by id)", request.turns));
    let fold = ArchiveFold {
        first: request.first,
        upto: request.upto,
        turns: request.turns,
        text: text.into(),
    };
    w.ledger.save_fold(&fold).map_err(|err| {
        let detail = err.to_string().into();
        Outcome::Failed(Failure::Ledger { detail })
    })
}

/// The model's text for the rows, or `None` when it gave none.
async fn summary(
    models: &dyn Models,
    record: &ProviderRecord,
    model: &str,
    request: &FoldRequest,
) -> Option<String> {
    let mut stream = models.send(ModelCall {
        provider: record,
        model,
        system: request.system,
        messages: slice::from_ref(&request.rows),
        tools: &[],
        generation: Generation {
            effort: Effort::Low,
            max_output: OUTPUT_MAX,
            temperature: None,
        },
    });
    let mut text = String::new();
    while let Some(frame) = stream.next().await {
        match frame {
            Ok(Frame::Text(delta)) => text.push_str(&delta),
            Ok(Frame::Done(_)) => break,
            Ok(_) => {}
            // The client logs why.
            Err(_) => return None,
        }
    }
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}
