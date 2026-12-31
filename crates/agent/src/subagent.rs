//! Subagents: a turn of their own in the background, for one task, started by the model of a session.

use std::{fmt, future::ready, pin::Pin};

use lazyrig_core::{
    event::{EventKind, SubagentDone},
    id::{JobId, SubagentId},
    prompt::ToolDef,
    provider::{EntityParams, ProviderRecord, UnknownEffort},
    scope::Scope,
    status::Status,
    time::{Expiry, WatchKind},
};
use lazyrig_ports::{Child, LedgerError, PreparedCall, ToolOutput, Watch};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};

use crate::{
    agent::{INBOX, Setup, Shared},
    jobs::Landed,
    turn::TurnResult,
    worker::{Input, Worker},
};

/// Most subagents of one session at the same time. Each one makes model calls of its own.
const RUNNING_MAX: usize = 4;
/// Most words of a name.
const NAME_WORDS: usize = 4;
/// Most chars of a name.
const NAME_MAX: usize = 40;
/// Most bytes of a result that the model gets by itself.
const TOLD_MAX: usize = 2 << 10;

/// What the model sees.
pub(crate) const START: ToolDef = ToolDef {
    name: "start_subagent",
    description: "Give one task to a subagent: another run of you with the same file, shell and web tools, that knows \
                  nothing of this talk. It works in the background while you go on. Its result comes to you by itself \
                  in a [landed] line, so never wait for it or ask for it: do other work, or end your turn. Use it for \
                  work that stands apart, such as a search through many files, a review or research on the web. At \
                  most 4 run at once. Two of them must not change the same files.",
    params: r#"{"type":"object","properties":{"name":{"type":"string","description":"What it works on, in 1 to 3 words"},"instruction":{"type":"string","description":"The whole task: what to do, every fact it needs, and what to give back"},"model":{"type":"string","description":"Only when the user asks for another model: provider/model"},"effort":{"type":"string","enum":["low","medium","high","xhigh","max"],"description":"How much it thinks, like you when left out"}},"required":["name","instruction"]}"#,
};

/// What the model sees.
pub(crate) const SEND: ToolDef = ToolDef {
    name: "send_message",
    description: "Tell a running subagent something new, by its id, such as sa1b2c3d. It reads it before its next step \
                  and does not answer.",
    params: r#"{"type":"object","properties":{"to":{"type":"string","description":"The id"},"text":{"type":"string"}},"required":["to","text"]}"#,
};

/// Arguments from the model.
#[derive(Deserialize)]
struct Start {
    #[serde(default)]
    name: String,
    instruction: String,
    model: Option<String>,
    effort: Option<String>,
}

/// Arguments from the model.
#[derive(Deserialize)]
struct Message {
    to: String,
    text: String,
}

/// Why no subagent was started. The text goes to the model.
enum StartError {
    NoChildren,
    NoInstruction,
    TooMany,
    Effort(UnknownEffort),
    Model,
    Ledger(LedgerError),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoChildren => f.write_str("a subagent cannot start another one"),
            Self::NoInstruction => f.write_str("the instruction is empty"),
            Self::TooMany => write!(
                f,
                "{RUNNING_MAX} subagents run already, wait for a [landed] line or stop one"
            ),
            Self::Effort(err) => err.fmt(f),
            Self::Model => {
                f.write_str("the model must be provider/model, with a provider that is set up")
            }
            Self::Ledger(err) => err.fmt(f),
        }
    }
}

/// Where a running subagent takes messages.
pub(crate) type Inboxes = Vec<(SubagentId, mpsc::Sender<Input>)>;

/// `start_subagent`: makes one and lets it run. Its end is a job of `w`.
pub(crate) async fn start(w: &mut Worker, args: &str) -> PreparedCall<'static> {
    let args: Start = match serde_json::from_str(args) {
        Ok(args) => args,
        Err(err) => return said("", Err(format!("the arguments are not valid: {err}"))),
    };
    let name = short_name(&args.name, &args.instruction);
    let started = try_start(w, &args, &name).await;
    let started = started.map_err(|err| err.to_string());
    said(
        &name,
        started.map(|id| format!("{id} started. Its result comes by itself in a [landed] line, never write one yourself. With nothing else to do, end your turn now.")),
    )
}

async fn try_start(w: &mut Worker, args: &Start, name: &str) -> Result<SubagentId, StartError> {
    let Some(children) = w.rig.adapters.children.clone() else {
        return Err(StartError::NoChildren);
    };
    if args.instruction.trim().is_empty() {
        return Err(StartError::NoInstruction);
    }
    let running = w.jobs.running();
    let running = running
        .iter()
        .filter(|job| matches!(job.id, JobId::Subagent(_)));
    if running.count() >= RUNNING_MAX {
        return Err(StartError::TooMany);
    }
    let params = params(w, args)?;
    let child = children.new_child(&args.instruction, &params);
    let Child {
        id,
        ledger,
        ctx,
        tools,
    } = child.map_err(StartError::Ledger)?;

    let scope = Scope::Subagent(id);
    let name: Box<str> = name.into();
    let token = w.token.child_token();
    let clock = &w.rig.adapters.clock;
    let watch = clock.watch(WatchKind::Subagent, scope, None, None, None, token.clone());
    let (inbox, messages) = mpsc::channel(INBOX);
    let setup = Setup {
        scope,
        params,
        ledger,
        ctx,
    };
    let rig = w.rig.for_child(tools);
    let worker = Worker::new(rig, setup, messages, token.clone(), Shared::default());
    let (tell, done) = oneshot::channel();

    // Before it runs, so its own events come after this one.
    let label = name.clone();
    w.emit(EventKind::SubagentStart { id, name }).await;
    tracing::info!(%scope, "subagent started");
    tokio::spawn(run(worker, args.instruction.clone(), id, watch, tell));
    w.jobs.add_subagent(id, label, token, done);
    w.inboxes.retain(|(_, inbox)| !inbox.is_closed());
    w.inboxes.push((id, inbox));
    Ok(id)
}

/// What it runs on: like its parent, unless the call says something else.
fn params(w: &Worker, args: &Start) -> Result<EntityParams, StartError> {
    let mut params = w.params.clone();
    if let Some(effort) = &args.effort {
        let effort = effort.parse();
        params.generation.effort = effort.map_err(StartError::Effort)?;
    }
    if let Some(model) = &args.model {
        let providers = w.rig.adapters.settings.providers();
        let find = |(name, id): (&str, &str)| {
            let is_named = |record: &&ProviderRecord| record.name.as_str() == name;
            let record = providers.iter().find(is_named)?;
            let is_ok = !id.is_empty() && !id.contains(char::is_whitespace);
            is_ok.then(|| (record.name.clone(), id.into()))
        };
        let found = model.split_once('/').and_then(find);
        (params.provider, params.model) = found.ok_or(StartError::Model)?;
    }
    Ok(params)
}

/// The one turn of a subagent, then the end of all it started. A boxed future with a named type: it runs the turn
/// that can start it, and the compiler cannot look through that circle.
fn run(
    mut worker: Worker,
    task: String,
    id: SubagentId,
    watch: Box<dyn Watch>,
    tell: oneshot::Sender<Landed>,
) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(async move {
        // Every model call and every tool has its own timer for silence, so here only the hard limit counts.
        let hold = watch.pulse().hold();
        let result = worker.run_once(task).await;
        let landed = landed(id, result, watch.expired());
        drop(hold);
        // Nobody listens when the parent is gone.
        let _ = tell.send(landed);
    })
}

/// The end of a subagent, as its parent model and the user read it.
fn landed(id: SubagentId, result: TurnResult, expired: Option<Expiry>) -> Landed {
    let how = match (result.status, expired) {
        (_, Some(_)) => "out of time",
        (Status::Error, _) => "failed",
        (Status::Cancelled, _) => "stopped",
        _ => "done",
    };
    let whole = result.digest.as_deref().unwrap_or(&result.reply);
    // On one line: the text can come from a file or a page, and must not look like another line of ours.
    let words: Vec<&str> = whole.split_whitespace().collect();
    let line = words.join(" ");
    let shown = &line[..line.floor_char_boundary(TOLD_MAX)];
    let is_all = result.digest.is_none() && shown.len() == line.len();
    let more = if is_all {
        String::new()
    } else {
        format!(" (recall {id} gives all of it)")
    };
    Landed {
        told: format!("{how}: {shown}{more}"),
        done: SubagentDone {
            id,
            how: how.into(),
            reply: result.reply.into(),
        },
    }
}

/// `send_message`: puts a text where the subagent reads it before its next step.
pub(crate) fn send(w: &Worker, args: &str) -> PreparedCall<'static> {
    let args: Message = match serde_json::from_str(args) {
        Ok(args) => args,
        Err(err) => return said("", Err(format!("the arguments are not valid: {err}"))),
    };
    let id = args.to.trim().parse::<SubagentId>().ok();
    let found = w.inboxes.iter().find(|(known, _)| Some(*known) == id);
    let sent = match found.map(|(_, inbox)| inbox.try_send(Input::Send(args.text))) {
        Some(Ok(())) => Ok("sent, it reads it before its next step if it has one left".to_owned()),
        Some(Err(mpsc::error::TrySendError::Full(_))) => {
            Err("it has too many messages to read, try later".to_owned())
        }
        Some(Err(mpsc::error::TrySendError::Closed(_))) | None => {
            Err("no subagent with that id runs".to_owned())
        }
    };
    said(id.as_ref().map_or("", SubagentId::as_str), sent)
}

/// A call that is done already, with what it says to the model.
fn said(label: &str, result: Result<String, String>) -> PreparedCall<'static> {
    let failed = result.is_err();
    PreparedCall {
        label: label.into(),
        ask: None,
        run: Box::pin(ready(ToolOutput {
            text: result.unwrap_or_else(|why| format!("error: {why}")),
            failed,
            change: None,
            kept: None,
            todo: None,
            background: None,
        })),
    }
}

/// The name for the screen: a few words with no control characters, from the task when there is none.
fn short_name(name: &str, instruction: &str) -> String {
    let from = if name.trim().is_empty() {
        instruction
    } else {
        name
    };
    let words: Vec<&str> = from.split_whitespace().take(NAME_WORDS).collect();
    let line = words.join(" ");
    let shown = line.chars().filter(|c| !c.is_control());
    shown.take(NAME_MAX).collect()
}
