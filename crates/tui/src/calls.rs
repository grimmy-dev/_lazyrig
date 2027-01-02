//! What tool calls do, in words: one call, or all calls of a step with one line for each kind.

use lazyrig_core::event::{CallEnd, ToolDone};

/// What a command does that goes on by itself.
const STARTED: &str = "Started";
/// Most calls of one kind that are named. More are only counted.
const NAMED_MAX: usize = 2;

/// What a tool does, in words.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Words {
    /// As a question.
    pub(crate) ask: &'static str,
    pub(crate) running: &'static str,
    pub(crate) done: &'static str,
    /// What it works on, when there are many.
    pub(crate) many: &'static str,
}

/// The words of a tool. `None` for one that shows itself in another way, such as the one that keeps the plan.
pub(crate) fn words(tool: &str) -> Option<Words> {
    let (ask, running, done, many) = match tool {
        "shell" => ("Run", "Running", "Ran", "commands"),
        "read_file" => ("Read", "Reading", "Read", "files"),
        "list_dir" => ("List", "Listing", "Listed", "folders"),
        "search_files" => ("Search", "Searching", "Searched", "patterns"),
        "edit_file" => ("Edit", "Editing", "Edited", "files"),
        "write_file" => ("Write", "Writing", "Wrote", "files"),
        "delete" => ("Delete", "Deleting", "Deleted", "files"),
        "fetch_url" => ("Fetch", "Fetching", "Fetched", "pages"),
        "call_mcp_tool" => ("Call", "Calling", "Called", "MCP tools"),
        "get_mcp_schema" => ("Look up", "Looking up", "Looked up", "MCP servers"),
        "load_skill" => ("Load", "Loading", "Loaded", "skills"),
        "list_plugins" => ("List", "Listing", "Listed", "kinds of plugins"),
        "save_memory" => ("Remember", "Remembering", "Remembered", "facts"),
        "recall" => ("Recall", "Recalling", "Recalled", "items"),
        "send_message" => ("Message", "Messaging", "Messaged", "subagents"),
        "stop_task" => ("Stop", "Stopping", "Stopped", "tasks"),
        _ => return None,
    };
    Some(Words {
        ask,
        running,
        done,
        many,
    })
}

impl Words {
    /// The verb for a call that ended. One that did not run did nothing.
    pub(crate) fn after(self, end: CallEnd) -> &'static str {
        match end {
            CallEnd::Done | CallEnd::Failed => self.done,
            CallEnd::Started => STARTED,
            CallEnd::NotAllowed | CallEnd::Forbidden => self.ask,
        }
    }
}

fn has_run(end: CallEnd) -> bool {
    !matches!(end, CallEnd::NotAllowed | CallEnd::Forbidden)
}

/// What stands behind the name of a command that goes on by itself.
pub(crate) fn place(end: CallEnd) -> &'static str {
    match end {
        CallEnd::Started => " in background",
        _ => "",
    }
}

/// Why a call has no result, with ` · ` in front. Empty when it has one.
pub(crate) fn problem(end: CallEnd) -> &'static str {
    match end {
        CallEnd::Done | CallEnd::Started => "",
        CallEnd::Failed => " · failed",
        CallEnd::NotAllowed => " · not allowed",
        CallEnd::Forbidden => " · your rule forbids it",
    }
}

/// The calls with no text of the model between them. A call that changed a file is not in it: that one shows its
/// lines.
#[derive(Default, Debug)]
pub(crate) struct Calls(Vec<Kind>);

/// The calls of one tool. Those that go on in the background are a kind of their own.
#[derive(Debug)]
struct Kind {
    tool: Box<str>,
    goes_on: bool,
    words: Words,
    /// What each one works on, and how it ended. `None` while it runs.
    calls: Vec<(Box<str>, Option<CallEnd>)>,
}

impl Calls {
    /// A call starts.
    pub(crate) fn start(&mut self, tool: &str, label: &str) {
        self.add(tool, label, None);
    }

    /// A call ended. False when it did not start here.
    pub(crate) fn end_started(&mut self, tool: &ToolDone) -> bool {
        let Some((kind, call)) = self.find(tool) else {
            return false;
        };
        let goes_on = tool.end == CallEnd::Started;
        if tool.change.is_none() && !goes_on {
            self.0[kind].calls[call].1 = Some(tool.end);
            return true;
        }
        self.0[kind].calls.remove(call);
        self.0.retain(|kind| !kind.calls.is_empty());
        if goes_on {
            self.add_ended(tool);
        }
        true
    }

    /// Adds a call that ended and that no start told of.
    pub(crate) fn add_ended(&mut self, tool: &ToolDone) {
        self.add(&tool.name, &tool.label, Some(tool.end));
    }

    /// Nothing runs any more.
    pub(crate) fn stop(&mut self) {
        let calls = self.0.iter_mut().flat_map(|kind| &mut kind.calls);
        calls.for_each(|(_, end)| {
            end.get_or_insert(CallEnd::Failed);
        });
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn is_running(&self) -> bool {
        self.ends().any(|end| end.is_none())
    }

    /// Not one of them has a result.
    pub(crate) fn has_only_failed(&self) -> bool {
        self.ends().all(|end| end == Some(CallEnd::Failed))
    }

    /// One line for each kind, in the order in which they came first.
    pub(crate) fn lines(&self) -> impl Iterator<Item = Line> {
        self.0.iter().map(Kind::line)
    }

    fn ends(&self) -> impl Iterator<Item = Option<CallEnd>> {
        self.0
            .iter()
            .flat_map(|kind| &kind.calls)
            .map(|call| call.1)
    }

    /// The running call that `tool` is the end of.
    fn find(&self, tool: &ToolDone) -> Option<(usize, usize)> {
        let is_kind = |kind: &Kind| kind.tool == tool.name && !kind.goes_on;
        let kind = self.0.iter().position(is_kind)?;
        let mut calls = self.0[kind].calls.iter();
        let call = calls.position(|(label, end)| end.is_none() && *label == tool.label)?;
        Some((kind, call))
    }

    fn add(&mut self, tool: &str, label: &str, end: Option<CallEnd>) {
        let Some(words) = words(tool) else {
            return;
        };
        let call = (label.into(), end);
        let goes_on = end == Some(CallEnd::Started);
        let mut kinds = self.0.iter_mut();
        match kinds.find(|kind| &*kind.tool == tool && kind.goes_on == goes_on) {
            Some(kind) => kind.calls.push(call),
            None => self.0.push(Kind {
                tool: tool.into(),
                goes_on,
                words,
                calls: vec![call],
            }),
        }
    }
}

impl Kind {
    fn line(&self) -> Line {
        let all = self.calls.len();
        let count = |is: fn(Option<CallEnd>) -> bool| {
            let calls = self.calls.iter();
            calls.filter(|(_, end)| is(*end)).count()
        };
        let verb = if self.goes_on {
            STARTED
        } else if count(|end| end.is_none()) > 0 {
            self.words.running
        } else if count(|end| end.is_some_and(has_run)) > 0 {
            self.words.done
        } else {
            self.words.ask
        };
        let mut what = if all > NAMED_MAX {
            format!("{all} {}", self.words.many)
        } else {
            let labels: Vec<&str> = self.calls.iter().map(|(label, _)| &**label).collect();
            labels.join(", ")
        };
        if self.goes_on {
            what += place(CallEnd::Started);
        }
        let problems = [
            (CallEnd::Failed, "failed"),
            (CallEnd::NotAllowed, "not allowed"),
            (CallEnd::Forbidden, "forbidden by your rule"),
        ];
        let problems = problems.into_iter().filter_map(|(end, text)| {
            let ended = self.calls.iter().filter(|call| call.1 == Some(end));
            match ended.count() {
                0 => None,
                count if count == all => Some((end, problem(end).to_owned())),
                count => Some((end, format!(" · {count} {text}"))),
            }
        });
        Line {
            verb,
            what,
            problems: problems.collect(),
        }
    }
}

/// The calls of one tool in words.
#[derive(PartialEq, Eq, Debug)]
pub(crate) struct Line {
    pub(crate) verb: &'static str,
    /// The names of what they work on, or how many there are.
    pub(crate) what: String,
    /// What went wrong, each with its own ` · ` in front.
    pub(crate) problems: Vec<(CallEnd, String)>,
}

impl Line {
    /// All of it as plain text.
    pub(crate) fn text(&self) -> String {
        let mut text = format!("{} {}", self.verb, self.what).trim_end().to_owned();
        text.extend(self.problems.iter().map(|(_, problem)| &**problem));
        text
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Duration;

    use super::*;

    /// A call that ended.
    pub(crate) fn ended(tool: &str, label: &str, end: CallEnd) -> ToolDone {
        ToolDone {
            name: tool.into(),
            label: label.into(),
            end,
            took: Duration::ZERO,
            change: None,
        }
    }

    #[test]
    fn calls_of_one_kind_share_a_line_that_says_how_they_went() {
        use CallEnd::{Done, Failed, Forbidden, NotAllowed, Started};

        let (read, shell) = ("read_file", "shell");
        for (calls, want) in [
            (&[(read, "a", Some(Done))][..], &["Read a"][..]),
            (
                &[
                    (read, "a", Some(Done)),
                    (shell, "make", None),
                    (read, "b", Some(Done)),
                ],
                &["Read a, b", "Running make"],
            ),
            (
                &[
                    (read, "a", Some(Done)),
                    (read, "b", Some(Failed)),
                    (read, "c", None),
                ],
                &["Reading 3 files · 1 failed"],
            ),
            (&[(shell, "make", Some(Failed))], &["Ran make · failed"]),
            (
                &[(read, "a", Some(Forbidden)), (read, "b", Some(NotAllowed))],
                &["Read a, b · 1 not allowed · 1 forbidden by your rule"],
            ),
            (
                &[(shell, "rm x", Some(Forbidden))],
                &["Run rm x · your rule forbids it"],
            ),
            (
                &[(shell, "make", Some(Done)), (shell, "watch", Some(Started))],
                &["Ran make", "Started watch in background"],
            ),
            (&[("recall", "", Some(Done))], &["Recalled"]),
            // It shows as the plan.
            (&[("write_todos", "", Some(Done))], &[]),
        ] {
            let mut got = Calls::default();
            for (tool, label, end) in calls {
                got.start(tool, label);
                if let Some(end) = end {
                    assert_eq!(got.end_started(&ended(tool, label, *end)), !got.is_empty());
                }
            }
            let lines: Vec<String> = got.lines().map(|line| line.text()).collect();
            assert_eq!(lines, want);
        }
    }
}
