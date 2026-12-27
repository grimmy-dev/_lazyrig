//! The line frontend: lines in on stdin, model text out on stdout, everything else on stderr.

use std::{borrow::Cow, io::IsTerminal};

use lazyrig_core::{
    event::{CredError, Event, EventKind, Failure},
    status::Status,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Stdout},
    select,
    signal::ctrl_c,
    sync::mpsc,
};

use crate::protocol::Command;

/// How a plain session ended. The binary picks the exit code from it.
#[derive(Debug, Default)]
pub struct PlainEnd {
    /// The last turn ended in an error.
    pub last_failed: bool,
    /// The user pressed Ctrl-C.
    pub interrupted: bool,
}

/// Read lines until EOF or Ctrl-C. Each line is one turn, and the next prompt waits for its end.
pub async fn run(
    commands: mpsc::Sender<Command>,
    mut events: mpsc::Receiver<Event>,
    header: &str,
) -> PlainEnd {
    eprintln!("{header}");
    let tty = std::io::stdin().is_terminal();
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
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

        match wait_turn(&commands, &mut events, &mut out).await {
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
    commands: &mpsc::Sender<Command>,
    events: &mut mpsc::Receiver<Event>,
    out: &mut Stdout,
) -> Option<TurnDone> {
    let mut wrote = false;
    let mut failure = None;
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
                }
                EventKind::Retrying { attempt, after, reason } => eprintln!(
                    "  retrying · attempt {attempt} failed ({reason:?}), next in {}s",
                    after.as_secs()
                ),
                EventKind::Failed(f) => failure = Some(f),
                EventKind::TurnEnd { status } => {
                    if wrote {
                        let _ = out.write_all(b"\n").await;
                        let _ = out.flush().await;
                    }
                    eprintln!("{}", footer(status, failure.as_deref()));
                    return Some(TurnDone { failed: status == Status::Error, interrupted });
                }
                _ => {}
            },
        }
    }
}

/// The stderr line that closes a turn.
fn footer(status: Status, failure: Option<&Failure>) -> String {
    match status {
        Status::Closed => "* done".to_owned(),
        Status::Cancelled => "* stopped".to_owned(),
        Status::Error => format!("* failed · {}", reason(failure)),
        Status::Active | Status::Idle => "* ended".to_owned(),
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
