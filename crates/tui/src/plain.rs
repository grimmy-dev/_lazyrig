//! The line frontend: lines in on stdin, model text out on stdout, everything else on stderr.

use std::{borrow::Cow, io::IsTerminal, time::Duration};

use lazyrig_core::{
    event::{CredError, Cut, Event, EventKind, Failure, ToolDone},
    prompt::UsageDelta,
    status::Status,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    select,
    signal::ctrl_c,
    sync::mpsc,
};

use crate::protocol::Command;

/// What a plain session shows on stderr.
#[derive(Debug)]
pub struct Options {
    /// First line, before any prompt.
    pub header: String,
    /// Add each turn's tokens to its footer.
    pub usage: bool,
}

/// How a plain session ended. The binary picks the exit code from it.
#[derive(Debug, Default)]
pub struct PlainEnd {
    /// The last turn ended in an error.
    pub last_failed: bool,
    /// The user pressed Ctrl-C.
    pub interrupted: bool,
}

/// Read stdin until EOF or Ctrl-C. Each line is one turn, and the next prompt waits for its end.
pub async fn run(
    options: &Options,
    commands: mpsc::Sender<Command>,
    events: mpsc::Receiver<Event>,
) -> PlainEnd {
    let input = BufReader::new(tokio::io::stdin());
    run_on(options, commands, events, input, tokio::io::stdout()).await
}

/// [`run`] on any input and output, so a test needs no process.
pub async fn run_on(
    options: &Options,
    commands: mpsc::Sender<Command>,
    mut events: mpsc::Receiver<Event>,
    input: impl AsyncBufRead + Unpin,
    mut out: impl AsyncWrite + Unpin,
) -> PlainEnd {
    eprintln!("{}", options.header);
    let tty = std::io::stdin().is_terminal();
    let mut lines = input.lines();
    let mut end = PlainEnd::default();

    loop {
        // A pipe gets no prompt, so a log holds no noise.
        if tty {
            eprint!("› ");
        }

        let line = select! {
            biased;
            _ = ctrl_c() => {
                end.interrupted = true;
                break;
            }
            line = lines.next_line() => line,
        };

        match line {
            Ok(Some(text)) if text.trim().is_empty() => continue,
            Ok(Some(text)) => {
                if commands.send(Command::Send { text }).await.is_err() {
                    break;
                }
            }
            Ok(None) | Err(_) => break,
        }

        match wait_turn(options, &commands, &mut events, &mut out).await {
            None => break,
            Some(turn) => {
                end.last_failed = turn.failed;
                if turn.interrupted {
                    end.interrupted = true;
                    break;
                }
            }
        }
    }

    end
}

/// How one turn ended, as plain needs it.
struct TurnDone {
    failed: bool,
    interrupted: bool,
}

/// Print the turn's events until `TurnEnd`. `None` when the agent is gone.
async fn wait_turn(
    options: &Options,
    commands: &mpsc::Sender<Command>,
    events: &mut mpsc::Receiver<Event>,
    out: &mut (impl AsyncWrite + Unpin),
) -> Option<TurnDone> {
    let mut wrote = false;
    let mut mid_line = false;
    let mut failure = None;
    let mut used = UsageDelta::default();
    let mut interrupted = false;

    loop {
        select! {
            biased;
            // The guard keeps a second Ctrl-C from sending a second stop.
            _ = ctrl_c(), if !interrupted => {
                let _ = commands.send(Command::Stop).await;
                interrupted = true;
            }
            event = events.recv() => match event?.kind {
                EventKind::Text(delta) => {
                    // A closed stdout (`| head`) must not end the turn, so write errors are dropped.
                    let _ = out.write_all(delta.as_bytes()).await;
                    let _ = out.flush().await;
                    wrote = true;
                    mid_line = !delta.ends_with('\n');
                }
                EventKind::Retrying { attempt, after, reason } => eprintln!(
                    "  retrying · attempt {attempt} failed ({reason:?}), next in {}s",
                    after.as_secs()
                ),
                EventKind::Usage(step) => used.add(step.counts),
                EventKind::Tool(tool) => {
                    // On a terminal both streams share the screen, so the line must not follow half a text line.
                    if mid_line && std::io::stdout().is_terminal() {
                        eprintln!();
                    }
                    mid_line = false;
                    eprintln!("{}", tool_line(&tool));
                }
                EventKind::Failed(f) => failure = Some(f),
                EventKind::TurnEnd { status, took, cut } => {
                    if wrote {
                        let _ = out.write_all(b"\n").await;
                        let _ = out.flush().await;
                    }
                    let used = options.usage.then_some(used);
                    eprintln!("{}", footer(status, took, cut, failure.as_deref(), used));
                    return Some(TurnDone { failed: status == Status::Error, interrupted });
                }
                _ => {}
            },
        }
    }
}

/// The stderr line of a tool call.
fn tool_line(tool: &ToolDone) -> String {
    let how = if tool.failed { "failed" } else { "done" };
    format!(
        "  {} {} · {how} in {}",
        tool.name,
        tool.label,
        span(tool.took)
    )
}

/// The stderr line that closes a turn.
fn footer(
    status: Status,
    took: Duration,
    cut: Option<Cut>,
    failure: Option<&Failure>,
    used: Option<UsageDelta>,
) -> String {
    let took = span(took);
    let tokens = used.map(tokens).unwrap_or_default();
    match status {
        Status::Closed => match cut {
            Some(cut) => format!("* done in {took} · {}{tokens}", cut.mark()),
            None => format!("* done in {took}{tokens}"),
        },
        Status::Cancelled => format!("* stopped after {took}{tokens}"),
        Status::Error => format!("* failed after {took} · {}{tokens}", reason(failure)),
        Status::Active | Status::Idle => format!("* ended after {took}{tokens}"),
    }
}

/// The token part of a footer.
fn tokens(used: UsageDelta) -> String {
    let (input, output) = (used.input, used.output);
    match used.cache_read {
        0 => format!(" · {input} in, {output} out"),
        cached => format!(" · {input} in, {output} out, {cached} cached"),
    }
}

/// `3.2s`, or `2m 05s` from a minute on.
fn span(took: Duration) -> String {
    let secs = took.as_secs();
    if secs < 60 {
        format!("{:.1}s", took.as_secs_f64())
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

/// A short reason for a failed turn, with the fix when it is a key.
fn reason(failure: Option<&Failure>) -> Cow<'_, str> {
    match failure {
        Some(Failure::NoProvider { .. }) => "no provider".into(),
        Some(Failure::Credential { provider, kind }) => match kind {
            CredError::Locked => "credential, the keyring is locked".into(),
            CredError::Unavailable => "credential, no keyring service".into(),
            CredError::Missing | CredError::Rejected | CredError::Unreadable => {
                format!("credential, run `lazyrig key set {provider}`").into()
            }
        },
        Some(Failure::Auth { provider, status }) => {
            format!("{provider} refused the key (HTTP {status})").into()
        }
        Some(Failure::Truncated { .. }) => "stream cut".into(),
        Some(
            Failure::Provider { detail, .. }
            | Failure::Context { detail }
            | Failure::Ledger { detail },
        ) => (&**detail).into(),
        None => "unknown".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_footer_tells_time_reason_and_tokens() {
        let took = Duration::from_millis(3240);
        let mut used = UsageDelta {
            input: 24,
            output: 7,
            ..UsageDelta::default()
        };
        assert_eq!(
            footer(Status::Closed, took, None, None, None),
            "* done in 3.2s"
        );
        assert_eq!(
            footer(Status::Closed, took, Some(Cut::StepLimit), None, Some(used)),
            "* done in 3.2s · [step limit reached] · 24 in, 7 out"
        );
        used.cache_read = 5;
        let failure = Failure::Truncated { bytes: 1 };
        assert_eq!(
            footer(
                Status::Error,
                Duration::from_secs(125),
                None,
                Some(&failure),
                Some(used)
            ),
            "* failed after 2m 05s · stream cut · 24 in, 7 out, 5 cached"
        );
    }
}
