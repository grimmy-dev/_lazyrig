//! What goes on in the background, and how the user looks at it: the counts below the input, the list, and the end of
//! what a command printed.

use std::{
    mem,
    time::{Duration, Instant},
};

use lazyrig_core::{
    event::{EventKind, ToolRun},
    id::{JobId, SubagentId, ToolId},
    prompt::Running,
};
use tokio::sync::oneshot;

use crate::{
    calls::words,
    protocol::{Ask, Background, Command},
};

use super::{
    model::{Edit, Effect, PAUSE, Press},
    text::clean,
};

/// How often an open list is read again.
const FRESH: Duration = Duration::from_secs(1);

/// The kinds of background work, in the order of the screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Group {
    Agents,
    Shells,
    Servers,
}

impl Group {
    pub(super) const ALL: [Self; 3] = [Self::Agents, Self::Shells, Self::Servers];

    /// The name of its list.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Shells => "shells",
            Self::Servers => "mcp",
        }
    }

    fn has(self, job: &Running) -> bool {
        match job.id {
            JobId::Subagent(_) => self == Self::Agents,
            JobId::Shell(_) => self == Self::Shells,
        }
    }
}

/// Where the keys go.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Focus {
    Input,
    /// A count in the status line is marked.
    Count(Group),
    /// The list of a group is open.
    List(Group),
    /// The end of an output is open.
    Output,
}

/// A subagent that runs, as its own events tell.
struct Agent {
    id: SubagentId,
    name: Box<str>,
    /// Its last call.
    doing: String,
    tokens: u64,
}

/// What a command in the background printed last.
pub(super) struct Output {
    id: ToolId,
    pub(super) command: Box<str>,
    pub(super) since: Instant,
    /// `None` until it is read.
    pub(super) text: Option<String>,
    /// How it ended. `None` while it runs.
    pub(super) end: Option<Box<str>>,
}

/// One row of a list.
pub(super) struct Row<'a> {
    pub(super) name: &'a str,
    /// What it does, or what it has.
    pub(super) detail: String,
    pub(super) since: Option<Instant>,
    pub(super) tokens: Option<u64>,
}

/// The background work of a session.
pub(super) struct Jobs {
    now: Background,
    agents: Vec<Agent>,
    focus: Focus,
    /// The row that a key acts on, in the open list.
    marked: usize,
    /// From here on `x` stops the marked row. The row under the mark can have changed by itself.
    settled: Option<Instant>,
    output: Option<Output>,
    /// Something started or ended since the last look.
    is_stale: bool,
    looked: Option<Instant>,
}

impl Jobs {
    pub(super) fn new() -> Self {
        Self {
            now: Background::default(),
            agents: Vec::new(),
            focus: Focus::Input,
            marked: 0,
            settled: None,
            output: None,
            is_stale: true,
            looked: None,
        }
    }

    pub(super) fn focus(&self) -> Focus {
        self.focus
    }

    pub(super) fn count(&self, group: Group) -> usize {
        match group {
            Group::Servers => self.now.servers.len(),
            group => self.of(group).count(),
        }
    }

    pub(super) fn marked(&self) -> usize {
        self.marked
    }

    pub(super) fn output(&self) -> Option<&Output> {
        self.output.as_ref()
    }

    /// The subagents and commands that the model waits for. Nobody waits for a server.
    pub(super) fn waits_for(&self) -> &[Running] {
        &self.now.jobs
    }

    /// The name of a subagent that runs.
    pub(super) fn name_of(&self, id: SubagentId) -> Option<&str> {
        let agent = self.agents.iter().find(|agent| agent.id == id);
        agent.map(|agent| &*agent.name)
    }

    /// The rows of a list.
    pub(super) fn rows<'a>(&'a self, group: Group) -> Vec<Row<'a>> {
        if group == Group::Servers {
            let servers = self.now.servers.iter();
            let row = |(name, tools): &'a (Box<str>, Option<usize>)| Row {
                name,
                detail: tools.map_or(String::new(), |count| format!("{count} tools")),
                since: None,
                tokens: None,
            };
            return servers.map(row).collect();
        }
        let row = |job: &'a Running| {
            let Running { id, label, since } = job;
            let agent = match id {
                JobId::Subagent(id) => self.agents.iter().find(|agent| agent.id == *id),
                JobId::Shell(_) => None,
            };
            Row {
                name: label,
                detail: agent.map(|agent| agent.doing.clone()).unwrap_or_default(),
                since: Some(*since),
                tokens: agent.map(|agent| agent.tokens),
            }
        };
        self.of(group).map(row).collect()
    }

    /// Goes from the input to the first count. Nothing happens when there is none.
    pub(super) fn enter(&mut self) {
        let first = self.groups().next();
        if let Some(group) = first {
            self.focus = Focus::Count(group);
        }
    }

    /// Takes a key. `None` when it is not for the background work.
    pub(super) fn press(&mut self, press: &Press, now: Instant) -> Option<Effect> {
        match self.focus {
            Focus::Input => return None,
            Focus::Count(group) => match press {
                Press::Edit(Edit::Left) => self.focus = Focus::Count(self.beside(group, true)),
                Press::Edit(Edit::Right) => self.focus = Focus::Count(self.beside(group, false)),
                Press::Edit(Edit::Down) => {}
                Press::Enter => self.open(group),
                Press::Escape | Press::Edit(Edit::Up) => self.focus = Focus::Input,
                Press::PageUp | Press::PageDown | Press::ToEnd => return None,
                // The user goes on with the text.
                _ => {
                    self.focus = Focus::Input;
                    return None;
                }
            },
            Focus::List(group) => match press {
                Press::Edit(Edit::Up) | Press::Char('k') => {
                    self.marked = self.marked.saturating_sub(1);
                }
                Press::Edit(Edit::Down) | Press::Char('j') => {
                    self.marked = (self.marked + 1).min(self.count(group).saturating_sub(1));
                }
                Press::Edit(Edit::Left) => self.open(self.beside(group, true)),
                Press::Edit(Edit::Right) => self.open(self.beside(group, false)),
                Press::Enter if group == Group::Shells => self.open_output(),
                Press::Char('x') if self.settled.is_none_or(|settled| now >= settled) => {
                    let job = self.of(group).nth(self.marked);
                    return Some(job.map_or(Effect::None, |job| stop(job.id)));
                }
                Press::Escape => self.focus = Focus::Count(group),
                Press::PageUp | Press::PageDown | Press::ToEnd => return None,
                _ => {}
            },
            Focus::Output => match (press, &self.output) {
                (Press::Char('x'), Some(Output { id, end: None, .. })) => {
                    return Some(stop(JobId::Shell(*id)));
                }
                (Press::Escape, _) => {
                    self.output = None;
                    self.focus = Focus::List(Group::Shells);
                    self.keep_focus();
                }
                (Press::PageUp | Press::PageDown | Press::ToEnd, _) => return None,
                _ => {}
            },
        }
        Some(Effect::None)
    }

    /// Takes what an event tells of the background. `who` is the subagent that it comes from.
    pub(super) fn event(&mut self, kind: &EventKind, who: Option<SubagentId>) {
        let agent = self.agents.iter_mut().find(|agent| Some(agent.id) == who);
        match (kind, agent) {
            (EventKind::ToolStart(run), Some(agent)) => agent.doing = doing(run),
            (EventKind::Usage(step), Some(agent)) => agent.tokens += u64::from(step.counts.output),
            (EventKind::SubagentStart { id, name }, _) => {
                self.agents.push(Agent {
                    id: *id,
                    name: clean(name).into(),
                    doing: String::new(),
                    tokens: 0,
                });
                self.is_stale = true;
            }
            (EventKind::SubagentEnd(done), _) => {
                self.agents.retain(|agent| agent.id != done.id);
                self.is_stale = true;
            }
            (EventKind::ShellEnd { id, how }, _) => {
                if let Some(output) = self.output.as_mut().filter(|output| output.id == *id) {
                    output.end = Some(clean(how).into());
                }
                self.is_stale = true;
            }
            // A call can start a command or a server.
            (EventKind::Tool(_) | EventKind::TurnEnd { .. }, _) => self.is_stale = true,
            _ => {}
        }
    }

    /// Takes what runs now.
    pub(super) fn update(&mut self, now: Background, at: Instant) {
        let was_marked = match self.focus {
            Focus::List(group) => self.of(group).nth(self.marked).map(|job| job.id),
            _ => None,
        };
        self.now = now;
        if let Some(output) = &mut self.output
            && output.end.is_none()
            && !self
                .now
                .jobs
                .iter()
                .any(|job| job.id == JobId::Shell(output.id))
        {
            output.end = Some("ended".into());
        }
        if let (Focus::List(group), Some(id)) = (self.focus, was_marked) {
            // The mark stays on its row. When that is gone, `x` must not hit the one that took its place.
            let place = self.of(group).position(|job| job.id == id);
            if place.is_none() {
                self.settled = Some(at + PAUSE);
            }
            self.marked = place.unwrap_or(self.marked);
        }
        if let Focus::List(group) = self.focus {
            self.marked = self.marked.min(self.count(group).saturating_sub(1));
        }
        self.keep_focus();
    }

    /// Takes the end of an output. One that is not open any more is dropped.
    pub(super) fn set_output(&mut self, id: ToolId, text: Result<Option<String>, Box<str>>) {
        if let Some(output) = self.output.as_mut().filter(|output| output.id == id) {
            output.text = Some(match text {
                Ok(text) => text.unwrap_or_default(),
                Err(why) => format!("the output cannot be read: {}", clean(&why)),
            });
        }
    }

    /// Whether it is time for another look at what runs, and at the open output.
    pub(super) fn wants_a_look(&mut self, now: Instant) -> bool {
        let is_open = matches!(self.focus, Focus::List(_) | Focus::Output);
        let is_old = self.looked.is_none_or(|looked| now >= looked + FRESH);
        let wants = mem::take(&mut self.is_stale) || is_open && is_old;
        if wants {
            self.looked = Some(now);
        }
        wants
    }

    /// The output that is open and can still grow or was never read.
    pub(super) fn wants_output(&self) -> Option<ToolId> {
        self.output.as_ref().map(|output| output.id)
    }

    /// When the screen changes by itself: the times of what runs have seconds.
    pub(super) fn next_change(&self, now: Instant) -> Option<Instant> {
        (!self.now.jobs.is_empty() || self.output.is_some()).then(|| now + FRESH)
    }

    /// The jobs of a group, oldest first.
    fn of(&self, group: Group) -> impl Iterator<Item = &Running> {
        self.now.jobs.iter().filter(move |job| group.has(job))
    }

    /// The groups with something in them.
    fn groups(&self) -> impl DoubleEndedIterator<Item = Group> {
        let groups = Group::ALL.into_iter();
        groups.filter(|group| self.count(*group) > 0)
    }

    /// The next group on one side, or the same one at the edge.
    fn beside(&self, group: Group, is_left: bool) -> Group {
        let at = |group: Group| group as usize;
        let found = if is_left {
            self.groups().rev().find(|other| at(*other) < at(group))
        } else {
            self.groups().find(|other| at(*other) > at(group))
        };
        found.unwrap_or(group)
    }

    fn open(&mut self, group: Group) {
        if self.focus != Focus::List(group) {
            (self.focus, self.marked) = (Focus::List(group), 0);
        }
    }

    fn open_output(&mut self) {
        let job = self.of(Group::Shells).nth(self.marked);
        let Some(Running {
            id: JobId::Shell(id),
            label,
            since,
        }) = job
        else {
            return;
        };
        self.output = Some(Output {
            id: *id,
            command: label.clone(),
            since: *since,
            text: None,
            end: None,
        });
        self.focus = Focus::Output;
        self.is_stale = true;
    }

    /// Leaves a group that is empty now.
    fn keep_focus(&mut self) {
        let (Focus::Count(group) | Focus::List(group)) = self.focus else {
            return;
        };
        if self.count(group) == 0 {
            let other = self.groups().next();
            self.focus = other.map_or(Focus::Input, Focus::Count);
        }
    }
}

/// Stops a job. Its end comes as an event, so nobody waits for the answer.
fn stop(id: JobId) -> Effect {
    let (reply, _) = oneshot::channel();
    let ask = Ask::StopTask(id.to_string().into(), reply);
    Effect::Send(vec![Command::Ask(ask)])
}

/// What a call does, in words.
fn doing(run: &ToolRun) -> String {
    let verb = words(&run.name).map_or("Working", |words| words.running);
    clean(format!("{verb} {}", run.label).trim_end()).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: &str, label: &str, since: Instant) -> Running {
        let id = id.parse().unwrap();
        let label = label.into();
        Running { id, label, since }
    }

    fn at_work(start: Instant) -> Jobs {
        let mut jobs = Jobs::new();
        let now = Background {
            jobs: vec![
                job("sa000001", "callers", start),
                job("t0000001", "watch", start),
                job("t0000002", "serve", start),
            ],
            servers: vec![("github".into(), Some(12))],
        };
        jobs.update(now, start);
        jobs
    }

    #[test]
    fn the_keys_go_down_to_the_list_and_back() {
        let start = Instant::now();
        let (left, right) = (Press::Edit(Edit::Left), Press::Edit(Edit::Right));
        let (up, down) = (Press::Edit(Edit::Up), Press::Edit(Edit::Down));
        let mut jobs = at_work(start);
        assert!(jobs.press(&down, start).is_none(), "the input has the keys");
        jobs.enter();
        for (key, want) in [
            (&left, Focus::Count(Group::Agents)),
            (&right, Focus::Count(Group::Shells)),
            (&right, Focus::Count(Group::Servers)),
            (&right, Focus::Count(Group::Servers)),
            (&left, Focus::Count(Group::Shells)),
            (&Press::Enter, Focus::List(Group::Shells)),
            (&down, Focus::List(Group::Shells)),
            (&Press::Char('z'), Focus::List(Group::Shells)),
            (&Press::Enter, Focus::Output),
            (&Press::Escape, Focus::List(Group::Shells)),
            (&Press::Escape, Focus::Count(Group::Shells)),
            (&up, Focus::Input),
        ] {
            assert!(jobs.press(key, start).is_some(), "{key:?}");
            assert_eq!(jobs.focus(), want, "{key:?}");
        }
        // A letter goes on with the text.
        jobs.enter();
        assert!(jobs.press(&Press::Char('x'), start).is_none());
        assert_eq!(jobs.focus(), Focus::Input);
        // With nothing there the keys stay in the input.
        let mut jobs = Jobs::new();
        jobs.enter();
        assert_eq!(jobs.focus(), Focus::Input);
    }

    #[test]
    fn a_stop_hits_the_row_that_the_user_saw() {
        let start = Instant::now();
        let after = |millis| start + Duration::from_millis(millis);
        let stopped = |effect: Option<Effect>| match effect {
            Some(Effect::Send(all)) => format!("{all:?}"),
            other => format!("{other:?}"),
        };
        let mut jobs = at_work(start);
        jobs.enter();
        for key in [Press::Edit(Edit::Right), Press::Enter, Press::Char('j')] {
            jobs.press(&key, start);
        }
        // An older one ends, and the mark stays on its row.
        let now = |ids: &[&str]| Background {
            jobs: ids.iter().map(|id| job(id, "x", start)).collect(),
            servers: Vec::new(),
        };
        jobs.update(now(&["t0000002", "t0000003"]), start);
        let got = stopped(jobs.press(&Press::Char('x'), start));
        assert!(got.contains("t0000002"), "{got}");
        // It is gone, so the next one is under the mark, and the same key again does nothing yet.
        jobs.update(now(&["t0000003"]), after(100));
        let got = stopped(jobs.press(&Press::Char('x'), after(200)));
        assert_eq!(got, "Some(None)");
        let got = stopped(jobs.press(&Press::Char('x'), after(700)));
        assert!(got.contains("t0000003"), "{got}");
        // Nothing is left.
        jobs.update(now(&[]), after(800));
        assert_eq!(jobs.focus(), Focus::Input);

        // Servers have no id. The mark still stands on a row that is there.
        let servers = |names: &[&str]| Background {
            jobs: Vec::new(),
            servers: names.iter().map(|name| ((*name).into(), None)).collect(),
        };
        jobs.update(servers(&["a", "b", "c"]), start);
        jobs.enter();
        for key in [Press::Enter, Press::Char('j'), Press::Char('j')] {
            jobs.press(&key, start);
        }
        jobs.update(servers(&["a"]), start);
        assert_eq!(
            (jobs.focus(), jobs.marked()),
            (Focus::List(Group::Servers), 0)
        );
    }

    #[test]
    fn an_open_output_is_read_each_second_and_stays_after_its_end() {
        let start = Instant::now();
        let mut jobs = at_work(start);
        assert!(jobs.wants_a_look(start));
        assert!(!jobs.wants_a_look(start + FRESH), "nothing is open");
        jobs.enter();
        for key in [Press::Edit(Edit::Right), Press::Enter, Press::Enter] {
            jobs.press(&key, start);
        }
        let id = jobs.wants_output().unwrap();
        assert!(jobs.wants_a_look(start));
        assert!(!jobs.wants_a_look(start + FRESH / 2));
        assert!(jobs.wants_a_look(start + FRESH));
        jobs.set_output("t0000009".parse().unwrap(), Ok(Some("other".to_owned())));
        assert!(jobs.output().unwrap().text.is_none());
        jobs.set_output(id, Err("no disk".into()));
        let text = jobs.output().unwrap().text.as_deref();
        assert_eq!(text, Some("the output cannot be read: no disk"));
        jobs.set_output(id, Ok(Some("line".to_owned())));
        let how = "exit 0".into();
        jobs.event(&EventKind::ShellEnd { id, how }, None);
        jobs.update(Background::default(), start);
        let output = jobs.output().unwrap();
        assert_eq!(output.text.as_deref(), Some("line"));
        assert_eq!(output.end.as_deref(), Some("exit 0"));
        jobs.press(&Press::Escape, start);
        assert_eq!(jobs.focus(), Focus::Input);
    }
}
