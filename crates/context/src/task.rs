//! What the model of a subagent sees: its task, then its own steps. Nothing of the talk it was started from.

use lazyrig_core::{
    ledger::Role,
    prompt::{Msg, Running, Step, ToolResult},
};
use lazyrig_ports::{Context, ContextError};

use crate::{text, trail::Size};

/// Tells the model who reads it and how to end.
const FORMAT: &str = "## FORMAT
TASK: your one job. No user reads you: if something is missing, finish what you can and name the gap at the end.
A line [message] in a tool result is from the one who gave you the task.
A line [landed] <id> tells that your background command ended. All of them end with you.
End your final reply with ¤<what was asked> → <what you did and found: numbers, every file you wrote, open issues>¤ \
on one line. The one who gave you the task reads only that line.
## TASK
";

/// The messages of one subagent. It has one turn, so there is nothing to archive.
pub struct TaskContext {
    /// Most tokens before old tool results are dropped.
    limit: usize,
    messages: Vec<Msg>,
    size: Size,
}

impl TaskContext {
    /// The context for `task`. Over `limit` tokens, old tool results are dropped.
    #[must_use]
    pub fn new(task: &str, limit: u32) -> Self {
        Self {
            limit: limit as usize,
            messages: vec![text(Role::User, format!("{FORMAT}{task}"))],
            size: Size::default(),
        }
    }
}

impl Context for TaskContext {
    /// All is there from the start: the task never changes, and what runs is in the steps.
    fn build(&mut self, _: &[Running], _: &str) -> Result<(), ContextError> {
        Ok(())
    }

    fn step(&mut self, step: Step) {
        self.size.step(&step);
        self.messages.push(Msg::Assistant(step.parts));
    }

    fn feed(&mut self, results: Vec<ToolResult>) {
        self.size.feed(&results);
        self.messages.push(Msg::Tool(results));
        self.size.trim(self.limit, &mut self.messages, 1);
    }

    fn messages(&self) -> &[Msg] {
        &self.messages
    }
}
