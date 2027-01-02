//! One turn, from the user line to `TurnEnd`.

use std::{fmt::Write, future::ready, sync::Arc, time::Duration};

use futures_util::StreamExt;
use lazyrig_core::{
    event::{
        Accepted, Answer, ApprovalRequest, CallEnd, Cut, EventKind, Failure, MARK_CANCELLED,
        MARK_STOPPED, ToolDone, ToolRun,
    },
    id::JobId,
    ledger::{NewMessage, Role, ToolRecord, Turn, Usage},
    prompt::{Frame, Part, Step, StopReason, ToolCall, ToolDef, ToolResult, UsageDelta},
    provider::{ProviderName, ProviderRecord},
    scope::Scope,
    status::Status,
    time::{TickId, TickKind},
};
use lazyrig_ports::{ModelCall, ModelError, NotSaved, PreparedCall, Settings, Stops, ToolOutput};
use tokio_util::sync::CancellationToken;

use crate::{fold, jobs::Ended, named, rig::STOP_TASK, subagent, worker::Worker};

/// Between the texts of two steps, on the screen and in the ledger.
const STEP_GAP: &str = "\n\n";
/// What the model reads when the user says no.
const REFUSED: &str =
    "error: the user did not allow this call. Do not try to get the same thing another way.";
/// What the model reads when a rule of the user forbids the call.
const DENIED: &str =
    "error: a rule of the user forbids this call. Do not try to get the same thing another way.";
/// What the model reads when nobody can answer.
const UNATTENDED: &str = "error: nobody is there to allow this call. Do without it, and say in your reply what is missing.";

/// How a turn ended, for who waits for it.
pub(crate) struct TurnResult {
    pub(crate) status: Status,
    /// What the turn was about, when the model said so.
    pub(crate) digest: Option<Box<str>>,
    /// The reply with its marker, or why there is none.
    pub(crate) reply: String,
}

/// Run one turn for the user's `text`, the `landed` lines, or both: record them, call the model, record the
/// reply.
pub(crate) async fn run(
    w: &mut Worker,
    text: Option<String>,
    landed: Vec<String>,
    cancel: &CancellationToken,
) -> TurnResult {
    // Only what the user typed: a landed line quotes a command of the model, and the model wrote the task of a
    // subagent.
    let typed = text.as_deref().filter(|_| w.scope == Scope::Session);
    let paths = typed.map(named::paths).unwrap_or_default();
    let clock = &w.rig.adapters.clock;
    let tick = clock.start(TickKind::Turn, w.scope, None, None);
    let mut turn = Turn::New;
    let mut conv = None;
    for content in text.into_iter().chain(landed) {
        let line = NewMessage {
            turn,
            role: Role::User,
            content,
            digest: None,
            usage: None,
            duration: None,
        };
        match w.ledger.append(line) {
            Ok(joined) => conv = Some(joined),
            Err(err) => {
                let detail = err.to_string().into();
                return fail(w, Failure::Ledger { detail }, tick).await;
            }
        }
        turn = Turn::Same;
    }
    let Some(conv) = conv else {
        return TurnResult {
            status: Status::Closed,
            digest: None,
            reply: String::new(),
        };
    };
    tracing::Span::current().record("conv", tracing::field::display(conv));
    w.emit(EventKind::TurnStart { conv }).await;
    w.emit(EventKind::Accepted(Accepted::Message)).await;

    let mut reply = Reply::default();
    let outcome = call_model(w, &paths, cancel, &mut reply).await;
    finish(w, outcome, reply, tick).await
}

/// End a turn whose user line never reached the ledger. There is no conv to reply into.
async fn fail(w: &mut Worker, failure: Failure, tick: TickId) -> TurnResult {
    let took = stop(w, tick);
    log_end(Status::Error, took, UsageDelta::default(), Some(&failure));
    let mut reply = String::new();
    failure.push_marker(&mut reply);
    w.emit(EventKind::Failed(Box::new(failure))).await;
    w.emit(EventKind::TurnEnd {
        status: Status::Error,
        took,
        cut: None,
    })
    .await;
    TurnResult {
        status: Status::Error,
        digest: None,
        reply,
    }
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
pub(crate) enum Outcome {
    /// The model finished.
    Done,
    /// The model stopped with no whole reply.
    Cut(Cut),
    /// The user stopped the turn.
    Cancelled,
    /// Something broke.
    Failed(Failure),
}

impl Outcome {
    /// The status `TurnEnd` reports.
    fn status(&self) -> Status {
        match self {
            Self::Done | Self::Cut(_) => Status::Closed,
            Self::Cancelled => Status::Cancelled,
            Self::Failed(_) => Status::Error,
        }
    }

    /// Append this outcome's marker to the reply of `scope`, on its own line.
    fn marker(&self, scope: Scope, content: &mut String) {
        let mark = match self {
            Self::Done => return,
            Self::Cancelled if scope == Scope::Session => MARK_CANCELLED,
            Self::Cancelled => MARK_STOPPED,
            Self::Failed(failure) => {
                new_line(content);
                failure.push_marker(content);
                return;
            }
            Self::Cut(cut) => cut.mark(),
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

/// The reply of the whole turn: what every step added.
#[derive(Default)]
struct Reply {
    text: String,
    /// From the last step.
    digest: Option<Box<str>>,
    usage: UsageDelta,
}

/// How one step ended.
enum StepEnd {
    /// The model waits for its tool calls.
    Calls,
    /// The turn is over.
    Turn(Outcome),
}

/// Read `paths`, then call the model until it stops asking for tools. Fills `reply` and writes nothing to the
/// ledger but the tool calls; `finish` writes the reply.
async fn call_model(
    w: &mut Worker,
    paths: &[Box<str>],
    cancel: &CancellationToken,
    reply: &mut Reply,
) -> Outcome {
    // Read once, so a config reload does not change a running turn.
    let provider = w.params.provider.clone();
    let enabled = w.rig.adapters.settings.providers();
    let Some(record) = enabled.iter().find(|record| record.name == provider) else {
        return Outcome::Failed(Failure::NoProvider { provider });
    };
    let system = w.rig.adapters.settings.system();
    let named = match named::read(w, paths, cancel).await {
        Ok(named) => named,
        Err(outcome) => return outcome,
    };
    if let Err(outcome) = fold::build(w, record, &named, cancel).await {
        return outcome;
    }

    for _ in 0..w.rig.adapters.settings.limits().steps {
        let mut step = Step::default();
        // The digest of an earlier step tells of a turn that was not done.
        reply.digest = None;
        let end = model_step(w, record, &system, cancel, reply, &mut step).await;
        reply.usage.add(step.usage);
        match end {
            StepEnd::Turn(outcome) => return outcome,
            StepEnd::Calls => {
                if let Err(outcome) = run_tools(w, cancel, step).await {
                    return outcome;
                }
            }
        }
    }
    Outcome::Cut(Cut::StepLimit)
}

/// One model call: stream its text into the reply, the step and the frontend.
async fn model_step(
    w: &mut Worker,
    record: &ProviderRecord,
    system: &str,
    cancel: &CancellationToken,
    reply: &mut Reply,
    step: &mut Step,
) -> StepEnd {
    // Local Arcs, so the stream borrows them and not `w`: `emit` below needs `&mut w`.
    let models = Arc::clone(&w.rig.adapters.models);
    let rig = Arc::clone(&w.rig);
    let model: Arc<str> = Arc::from(&*w.params.model);
    let call = ModelCall {
        provider: record,
        model: &w.params.model,
        system,
        messages: w.ctx.messages(),
        tools: &rig.defs,
        generation: w.params.generation,
    };
    let mut stream = models.send(call);
    let failed = |err| {
        let provider = record.name.clone();
        StepEnd::Turn(Outcome::Failed(model_failure(err, provider)))
    };

    loop {
        tokio::select! {
            // A stop press wins over a waiting frame.
            biased;
            () = cancel.cancelled() => return StepEnd::Turn(Outcome::Cancelled),
            frame = stream.next() => match frame {
                Some(Ok(Frame::Text(delta))) => {
                    if step.parts.is_empty() && !reply.text.is_empty() {
                        reply.text.push_str(STEP_GAP);
                        w.emit(EventKind::Text(STEP_GAP.into())).await;
                    }
                    // Copy first: the event takes the box.
                    step.push_text(&delta);
                    reply.text.push_str(&delta);
                    w.emit(EventKind::Text(delta)).await;
                }
                Some(Ok(Frame::Digest(digest))) => reply.digest = Some(digest),
                Some(Ok(Frame::Call(call))) => step.parts.push(Part::Call(*call)),
                Some(Ok(Frame::Usage(counts))) => {
                    step.usage = counts;
                    let provider = record.name.clone();
                    let usage = Usage { provider, model: Arc::clone(&model), counts };
                    w.emit(EventKind::Usage(Box::new(usage))).await;
                }
                // Not content: the step keeps nothing, the frontend shows the wait.
                Some(Ok(Frame::Retrying { attempt, after, reason })) => {
                    w.emit(EventKind::Retrying { attempt, after, reason }).await;
                }
                Some(Ok(Frame::Done(reason))) => return match reason {
                    StopReason::ToolUse if step.calls().next().is_some() => StepEnd::Calls,
                    StopReason::End | StopReason::ToolUse => StepEnd::Turn(Outcome::Done),
                    StopReason::MaxTokens => StepEnd::Turn(Outcome::Cut(Cut::OutputLimit)),
                    StopReason::Refusal => StepEnd::Turn(Outcome::Cut(Cut::Refused)),
                },
                Some(Err(err)) => return failed(err),
                // The stream ended without `Done`: the connection dropped mid-reply.
                None => return failed(ModelError::Truncated { bytes: reply.text.len() }),
            },
        }
    }
}

/// Run the calls of a step in order, record each and give the results to the context. A no to one call does
/// not touch the others. After them it ends the turn, unless the user said yes to one of them.
async fn run_tools(w: &mut Worker, cancel: &CancellationToken, step: Step) -> Result<(), Outcome> {
    let tools = Arc::clone(&w.rig.adapters.tools);
    let agent = w.token.clone();
    let stops = Stops {
        turn: cancel,
        agent: &agent,
    };
    let mut results = Vec::new();
    let mut said = Said::default();
    for call in step.calls() {
        // A stop during the call before must not start new work, such as a subagent that would outlive the turn.
        if cancel.is_cancelled() {
            return Err(Outcome::Cancelled);
        }
        let has_children = w.rig.adapters.children.is_some();
        let prepared = match &*call.name {
            name if name == STOP_TASK.name => stop_task(w, &call.args).await,
            name if has_children && name == subagent::START.name => {
                subagent::start(w, &call.args).await
            }
            name if has_children && name == subagent::SEND.name => subagent::send(w, &call.args),
            _ => or_stop(cancel, tools.prepare(call, stops)).await?,
        };
        let text = run_call(w, cancel, call, prepared, &mut said).await?;
        results.push(ToolResult {
            call_id: call.id.clone(),
            text,
        });
    }
    // The model reads it before its next step. After the last result, because each one must answer its call.
    let mut landed = w.landed().await;
    landed.extend(w.messages());
    if let Some(last) = results.last_mut() {
        for line in landed {
            let _ = write!(last.text, "\n\n{line}");
        }
    }
    w.ctx.step(step);
    w.ctx.feed(results);
    // The last call can end through a stop, and after the last step nothing else looks for one.
    if cancel.is_cancelled() {
        return Err(Outcome::Cancelled);
    }
    if said.no && !said.yes {
        return Err(Outcome::Cut(Cut::NotAllowed));
    }
    Ok(())
}

/// Ask the user when the call needs it, then run, record and show it. Gives its text for the model, which says
/// why when the call may not run.
pub(crate) async fn run_call(
    w: &mut Worker,
    cancel: &CancellationToken,
    call: &ToolCall,
    prepared: PreparedCall<'_>,
    said: &mut Said,
) -> Result<String, Outcome> {
    let name = known(&w.rig.defs, &call.name);
    let PreparedCall {
        label,
        subject,
        ask,
        run,
    } = prepared;
    let settings = &w.rig.adapters.settings;
    let is_denied = subject.is_some_and(|subject| settings.is_denied(name, &subject));
    let refused = if is_denied {
        tracing::info!(tool = name, "denied by a rule");
        Some((DENIED, CallEnd::Forbidden))
    } else {
        let refused = permit(w, cancel, name, ask, said).await?;
        refused.map(|why| (why, CallEnd::NotAllowed))
    };
    // `stop_task` has told of its start itself.
    if refused.is_none() && name != STOP_TASK.name {
        let run = ToolRun {
            name: name.into(),
            label: label.clone(),
        };
        w.emit(EventKind::ToolStart(Box::new(run))).await;
    }
    let run = match refused {
        None => run,
        Some((why, _)) => Box::pin(ready(ToolOutput {
            text: why.to_owned(),
            failed: true,
            change: None,
            kept: None,
            todo: None,
            background: None,
        })),
    };

    // Starts after the answer: the user's thinking is not the tool's time.
    let clock = Arc::clone(&w.rig.adapters.clock);
    let tick = clock.start(TickKind::Tools, w.scope, None, None);
    // Not cut by a stop: the tool sees the stop itself, and what it did must be reported.
    let done = run.await;
    let took = clock.stop(tick).unwrap_or_default();
    let ToolOutput {
        text,
        failed,
        change,
        kept,
        todo,
        background,
    } = done;

    let goes_on = background.is_some();
    // Before anything can fail: from here on the close waits for its end.
    if let Some(job) = background {
        w.jobs.add(job);
    }

    let bytes = text.len();
    // No arguments and no label: they come from the model and can quote the user.
    tracing::info!(tool = name, failed, ?took, bytes, "tool call");
    let record = ToolRecord {
        name: &call.name,
        args: &call.args,
        failed,
        duration: millis(took),
        bytes,
        output: kept,
    };
    if let Err(err) = w.ledger.record_tool(record) {
        let detail = err.to_string().into();
        return Err(Outcome::Failed(Failure::Ledger { detail }));
    }
    let end = match refused {
        Some((_, end)) => end,
        None if failed => CallEnd::Failed,
        None if goes_on => CallEnd::Started,
        None => CallEnd::Done,
    };
    w.emit(EventKind::Tool(Box::new(ToolDone {
        name: name.into(),
        label,
        end,
        took,
        change,
    })))
    .await;
    if let Some(items) = todo {
        w.emit(EventKind::Todo(items.into())).await;
    }
    Ok(text)
}

/// What the user answered in one step.
#[derive(Default)]
pub(crate) struct Said {
    yes: bool,
    no: bool,
}

/// Asks the user when the call needs it. Gives what the model reads when the call may not run.
async fn permit(
    w: &mut Worker,
    cancel: &CancellationToken,
    name: &'static str,
    ask: Option<ApprovalRequest>,
    said: &mut Said,
) -> Result<Option<&'static str>, Outcome> {
    let Some(request) = ask else {
        return Ok(None);
    };
    let settings = Arc::clone(&w.rig.adapters.settings);
    let always = request.always.clone();
    let allowed = always.as_ref();
    if allowed.is_some_and(|arg| settings.is_allowed(name, arg)) {
        tracing::info!(tool = name, "allowed before");
        return Ok(None);
    }
    let answer = ask_user(w, cancel, request).await?;
    tracing::info!(tool = name, ?answer, "user asked");
    said.yes |= matches!(answer, Answer::Yes | Answer::Always);
    said.no |= answer == Answer::No;
    if let (Answer::Always, Some(arg)) = (answer, always)
        && let Err(why) = remember(settings, name, arg).await
    {
        tracing::warn!(tool = name, "permission not saved");
        w.emit(EventKind::NotSaved(why.0)).await;
    }
    Ok(match answer {
        Answer::Yes | Answer::Always => None,
        Answer::No => Some(REFUSED),
        Answer::Unattended => Some(UNATTENDED),
    })
}

/// Save an "always", off the runtime because it writes a file.
async fn remember(
    settings: Arc<dyn Settings>,
    tool: &'static str,
    arg: Box<str>,
) -> Result<(), NotSaved> {
    let saved = tokio::task::spawn_blocking(move || settings.remember(tool, &arg)).await;
    saved.unwrap_or_else(|_| Err(NotSaved("the save crashed".into())))
}

/// Ask the user and wait for the answer.
async fn ask_user(
    w: &mut Worker,
    cancel: &CancellationToken,
    request: ApprovalRequest,
) -> Result<Answer, Outcome> {
    // Open before the event goes out, so no answer comes too early.
    let (id, answered) = w.rig.asks.open();
    w.emit(EventKind::Approval(id, Box::new(request))).await;
    let answer = or_stop(cancel, answered).await;
    // Closed on every way out, so a late yes finds no question.
    w.rig.asks.close(id);
    // The handle is gone without an answer: nobody is there.
    Ok(answer?.unwrap_or(Answer::Unattended))
}

/// Wait for `work`, unless the turn stops first.
pub(crate) async fn or_stop<T>(
    cancel: &CancellationToken,
    work: impl Future<Output = T>,
) -> Result<T, Outcome> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(Outcome::Cancelled),
        done = work => Ok(done),
    }
}

/// `stop_task`: ends one background command or subagent and says how it went, so its end is no news later.
async fn stop_task(w: &mut Worker, args: &str) -> PreparedCall<'static> {
    let args: serde_json::Value = serde_json::from_str(args).unwrap_or_default();
    let id = args.get("id").and_then(|id| id.as_str());
    let id = id.and_then(|id| id.trim().parse::<JobId>().ok());
    let running = w.jobs.running();
    let job = running.iter().find(|job| Some(job.id) == id);
    let label: Box<str> = match (job, id) {
        (Some(job), _) => job.label.clone(),
        (None, Some(id)) => id.to_string().into(),
        (None, None) => Box::default(),
    };
    // Before the wait for its end, which can take seconds.
    let run = ToolRun {
        name: STOP_TASK.name.into(),
        label: label.clone(),
    };
    w.emit(EventKind::ToolStart(Box::new(run))).await;
    let ended = match id {
        Some(id) => w.jobs.stop(id).await,
        None => None,
    };
    let failed = ended.is_none();
    let text = match ended {
        Some(ended) => {
            let text = format!("stopped {} · {}", ended.id(), ended.how());
            // The user saw it start, and its reply is for the user.
            if matches!(ended, Ended::Subagent(_)) {
                w.emit(ended.event()).await;
            }
            text
        }
        None => "error: nothing with that id runs in the background".to_owned(),
    };
    PreparedCall {
        subject: None,
        label,
        ask: None,
        run: Box::pin(ready(ToolOutput {
            text,
            failed,
            change: None,
            kept: None,
            todo: None,
            background: None,
        })),
    }
}

/// The tool's name when it exists. A made-up name is the model's text, so it is not shown or logged.
fn known(defs: &[ToolDef], name: &str) -> &'static str {
    let def = defs.iter().find(|def| def.name == name);
    def.map_or("unknown", |def| def.name)
}

/// Whole milliseconds, as the ledger keeps them.
fn millis(took: Duration) -> u32 {
    u32::try_from(took.as_millis()).unwrap_or(u32::MAX)
}

/// Write the assistant line, then report how the turn ended. Every turn with a conv ends here.
async fn finish(w: &mut Worker, outcome: Outcome, reply: Reply, tick: TickId) -> TurnResult {
    let took = stop(w, tick);
    let mut content = reply.text;
    outcome.marker(w.scope, &mut content);

    // All-zero counts mean the model never answered: nothing worth storing.
    let usage = (reply.usage != UsageDelta::default()).then(|| Usage {
        provider: w.params.provider.clone(),
        model: Arc::from(&*w.params.model),
        counts: reply.usage,
    });
    // A turn that did not finish has not done what its digest says.
    let digest = reply.digest.filter(|_| matches!(outcome, Outcome::Done));
    let line = NewMessage {
        turn: Turn::Same,
        role: Role::Assistant,
        content: content.clone(),
        digest: digest.clone(),
        usage,
        duration: Some(millis(took)),
    };
    // A reply that could not be saved makes the turn an error, whatever the model did.
    let (outcome, digest) = match w.ledger.append(line) {
        Ok(_) => (outcome, digest),
        Err(err) => {
            let detail = err.to_string().into();
            let outcome = Outcome::Failed(Failure::Ledger { detail });
            outcome.marker(w.scope, &mut content);
            (outcome, None)
        }
    };

    // Read the status first: the `if let` below moves the failure out.
    let status = outcome.status();
    let cut = match &outcome {
        Outcome::Cut(cut) => Some(*cut),
        _ => None,
    };
    let failure = match &outcome {
        Outcome::Failed(failure) => Some(failure),
        _ => None,
    };
    log_end(status, took, reply.usage, failure);
    if let Outcome::Failed(failure) = outcome {
        w.emit(EventKind::Failed(Box::new(failure))).await;
    }
    w.emit(EventKind::TurnEnd { status, took, cut }).await;
    TurnResult {
        status,
        digest,
        reply: content,
    }
}
