//! Harness events: agents send them, the frontend reads them.

use std::time::Duration;

use crate::{
    id::{ConvId, SubagentId, ToolId},
    ledger::{TodoItem, Usage},
    prompt::RetryReason,
    provider::ProviderName,
    scope::Scope,
    status::Status,
};

/// One event. Keep it at 48 bytes or less: one is sent per text delta.
#[derive(Debug)]
pub struct Event {
    /// Owner of the event.
    pub scope: Scope,
    /// What happened.
    pub kind: EventKind,
}

/// What happened.
#[derive(Debug)]
pub enum EventKind {
    /// A turn started.
    TurnStart {
        /// Conv of the turn's first line.
        conv: ConvId,
    },
    /// Reply text delta.
    Text(Box<str>),
    /// A model attempt failed before any text; the next one starts after `after`.
    Retrying {
        /// The attempt that failed, from 1.
        attempt: u8,
        /// Wait before the next attempt.
        after: Duration,
        /// Why the attempt failed.
        reason: RetryReason,
    },
    /// A tool call waits for the user's yes or no. More than one can wait, each from another scope.
    Approval(AskId, Box<ApprovalRequest>),
    /// An "always" was not saved and counts for this run only. Holds the reason.
    NotSaved(Box<str>),
    /// A tool call starts to run. One that may not run has only its end.
    ToolStart(Box<ToolRun>),
    /// A tool call ended.
    Tool(Box<ToolDone>),
    /// A background command ended.
    ShellEnd {
        /// The id of its output.
        id: ToolId,
        /// How, in a few words.
        how: Box<str>,
    },
    /// A subagent started. Its own events have its scope, this one has the scope of who started it.
    SubagentStart {
        /// Its id.
        id: SubagentId,
        /// What it works on, in a few words.
        name: Box<str>,
    },
    /// A subagent ended.
    SubagentEnd(Box<SubagentDone>),
    /// The model changed its plan. Holds all of it.
    Todo(Box<[TodoItem]>),
    /// The oldest turns are being summed up, before the first model call of a turn.
    CondenseStart,
    /// The end of `CondenseStart`, however it went.
    CondenseEnd,
    /// One step's tokens.
    Usage(Box<Usage>),
    /// Turn failure, sent right before `TurnEnd`.
    Failed(Box<Failure>),
    /// Turn ended: `Closed`, `Cancelled` or `Error`.
    TurnEnd {
        /// End state.
        status: Status,
        /// How long the turn ran.
        took: Duration,
        /// Why the reply of a closed turn is not whole.
        cut: Option<Cut>,
    },
    /// A user line reached the ledger.
    Accepted(Accepted),
}

/// A tool call that runs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ToolRun {
    /// Tool name.
    pub name: Box<str>,
    /// What it works on, like [`ToolDone::label`].
    pub label: Box<str>,
}

/// How a subagent ended.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SubagentDone {
    /// Its id.
    pub id: SubagentId,
    /// How, in a word or two: `done`, or why not.
    pub how: Box<str>,
    /// Its reply, for the user. The model that started it gets a summary only.
    pub reply: Box<str>,
}

/// Why a turn that did not fail has no whole reply.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cut {
    /// The reply hit `max_output`.
    OutputLimit,
    /// The model refused.
    Refused,
    /// The model still wanted tools after the last allowed step.
    StepLimit,
    /// The user said no to a tool call.
    NotAllowed,
}

impl Cut {
    /// The text that marks it, in the ledger and on the screen.
    #[must_use]
    pub const fn mark(self) -> &'static str {
        match self {
            Self::OutputLimit => MARK_OUTPUT_LIMIT,
            Self::Refused => MARK_REFUSED,
            Self::StepLimit => MARK_STEP_LIMIT,
            Self::NotAllowed => MARK_NOT_ALLOWED,
        }
    }
}

/// Most turns in a row that start by themselves, when background work ends. Then a user line must come first.
pub const UNASKED_MAX: u8 = 10;

/// Longest text, in bytes, that an "always" can cover.
pub const ALWAYS_MAX: usize = 512;

/// What the user must allow before a tool call runs. Safe to print: no control characters, but `target` can
/// have line breaks and tabs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ApprovalRequest {
    /// Tool name.
    pub tool: Box<str>,
    /// The quoted path it would really open, or the whole command it would run. Odd characters are escaped.
    pub target: Box<str>,
    /// Why it needs a yes.
    pub why: Box<str>,
    /// What it would change, when it writes.
    pub change: Option<FileChange>,
    /// What an "always" covers: the path or the command, unescaped. `None` when each such call must ask.
    pub always: Option<Box<str>>,
}

/// Names one question of a session, so an answer can reach no other.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AskId(pub u32);

/// The answer to an [`ApprovalRequest`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    /// The call may run.
    Yes,
    /// The call may run, and the same one from now on without a question.
    Always,
    /// The user does not want it.
    No,
    /// Nobody is there to answer, as with a piped stdin.
    Unattended,
}

/// What a call changes in one file.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FileChange {
    /// Lines added.
    pub added: usize,
    /// Lines removed.
    pub removed: usize,
    /// The changed lines with their numbers and the lines around them. A `…` stands between two places. Safe to
    /// print.
    pub lines: Box<str>,
    /// How many more there are, when `lines` does not have all.
    pub left: usize,
}

impl FileChange {
    /// At most the first `max` lines, and how many lines are missing then.
    #[must_use]
    pub fn first(&self, max: usize) -> (&str, usize) {
        let (mut end, mut count, mut left) = (0, 0, self.left);
        for line in self.lines.split_inclusive('\n') {
            let is_line = usize::from(line.trim() != "…");
            if count == max {
                left += is_line;
            } else {
                count += is_line;
                end += line.len();
            }
        }
        (&self.lines[..end], left)
    }
}

/// A finished tool call, as the user sees it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ToolDone {
    /// Tool name.
    pub name: Box<str>,
    /// What it worked on, such as a path. Safe to print: no control characters.
    pub label: Box<str>,
    /// How it ended.
    pub end: CallEnd,
    /// How long it ran.
    pub took: Duration,
    /// What it changed, when it wrote.
    pub change: Option<FileChange>,
}

/// How a tool call ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CallEnd {
    /// It did its work.
    Done,
    /// It started a command that goes on in the background.
    Started,
    /// It gave an error back.
    Failed,
    /// It did not run: the user said no, or nobody was there to allow it.
    NotAllowed,
    /// It did not run: a rule of the user forbids it.
    Forbidden,
}

/// What the ledger accepted. Sent in send order per scope.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Accepted {
    /// A user message or steer.
    Message,
}

/// Why a provider key is unusable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CredError {
    /// No key stored.
    Missing,
    /// Provider refused the key.
    Rejected,
    /// Keyring is locked.
    Locked,
    /// No keyring service.
    Unavailable,
    /// Stored key is not valid text.
    Unreadable,
}

/// Why a turn failed. The frontend renders it.
#[derive(Clone, PartialEq, Debug)]
pub enum Failure {
    /// The entity's provider is not declared.
    NoProvider {
        /// Undeclared provider.
        provider: ProviderName,
    },
    /// Key unusable.
    Credential {
        /// Failing provider.
        provider: ProviderName,
        /// Key problem.
        kind: CredError,
    },
    /// Provider rejected auth.
    Auth {
        /// Failing provider.
        provider: ProviderName,
        /// HTTP status, 401 or 403.
        status: u16,
    },
    /// Provider error after retries.
    Provider {
        /// Failing provider.
        provider: ProviderName,
        /// HTTP status; `None` on network failure.
        status: Option<u16>,
        /// Provider message, truncated.
        detail: Box<str>,
        /// A retry may succeed.
        retryable: bool,
        /// Wait the provider asked for.
        retry_after: Option<Duration>,
    },
    /// Stream cut after content began.
    Truncated {
        /// Bytes received.
        bytes: usize,
    },
    /// Context build failed.
    Context {
        /// Cause.
        detail: Box<str>,
    },
    /// Ledger write failed.
    Ledger {
        /// Cause.
        detail: Box<str>,
    },
}

impl Failure {
    /// Appends `[stream truncated]` or `[failed: <word>]` to an assistant line.
    pub fn push_marker(&self, content: &mut String) {
        if let Self::Truncated { .. } = self {
            content.push_str(MARK_TRUNCATED);
            return;
        }
        content.push_str(MARK_FAILED);
        content.push_str(self.kind());
        content.push(']');
    }

    /// One word for the kind of failure. Safe to log: it holds nothing from the provider.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Truncated { .. } => "truncated",
            Self::NoProvider { .. } => "no provider",
            Self::Credential { .. } => "credential",
            Self::Auth { .. } => "auth",
            Self::Provider { .. } => "provider",
            Self::Context { .. } => "context",
            Self::Ledger { .. } => "ledger",
        }
    }
}

/// Reply hit `max_output`.
pub const MARK_OUTPUT_LIMIT: &str = "[output limit reached]";
/// Model refused.
pub const MARK_REFUSED: &str = "[refused by model]";
/// The turn used all its steps.
pub const MARK_STEP_LIMIT: &str = "[step limit reached]";
/// The user said no to a tool call.
pub const MARK_NOT_ALLOWED: &str = "[stopped: a tool call was not allowed]";
/// User stopped the turn.
pub const MARK_CANCELLED: &str = "[cancelled by user]";
/// Ends the line of a subagent that was stopped, by whoever did it or by its time limit.
pub const MARK_STOPPED: &str = "[stopped before the end]";
/// Stream died mid-reply.
pub const MARK_TRUNCATED: &str = "[stream truncated]";
/// Failure marker prefix; a word and `]` follow.
pub const MARK_FAILED: &str = "[failed: ";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_fits_its_budget() {
        assert!(size_of::<Event>() <= 48, "{}", size_of::<Event>());
    }

    #[test]
    fn the_first_lines_of_a_change_tell_how_many_are_missing() {
        let change = FileChange {
            added: 2,
            removed: 0,
            lines: "   1 + a\n   …\n   9 + b\n  10   …\n".into(),
            left: 5,
        };
        for (max, want) in [
            (0, ("", 8)),
            (1, ("   1 + a\n", 7)),
            (2, ("   1 + a\n   …\n   9 + b\n", 6)),
            (3, (&*change.lines, 5)),
            (9, (&*change.lines, 5)),
        ] {
            assert_eq!(change.first(max), want, "{max}");
        }
    }

    #[test]
    fn push_marker_names_the_failure() {
        let mut line = String::from("partial ");
        Failure::Credential {
            provider: "gemini".parse().unwrap(),
            kind: CredError::Missing,
        }
        .push_marker(&mut line);
        assert_eq!(line, "partial [failed: credential]");

        let mut line = String::new();
        Failure::Truncated { bytes: 3 }.push_marker(&mut line);
        assert_eq!(line, MARK_TRUNCATED);
    }
}
