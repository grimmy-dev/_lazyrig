//! Everything the screen shows, and the only place where it changes. It reads no clock and touches no terminal.

use std::{
    collections::VecDeque,
    mem,
    time::{Duration, Instant},
};

use jiff::ZonedDateTime;
use lazyrig_core::{
    event::{Answer, ApprovalRequest, AskId, Cut, Event, EventKind, Failure},
    ledger::TodoItem,
    prompt::{RetryReason, Running},
    scope::Scope,
    status::Status,
};

use crate::{
    allowed::Allowed,
    bells::Bells,
    clock::Hours,
    compose::{Parsed, Slash, parse},
    live::whole,
    plain::{notice, reason},
    protocol::{Background, Branch, Command, ModelInfo},
    slash::Outcome,
};

use super::{
    background::Jobs,
    input::Input,
    talk::{Kind, Talk},
    text::clean,
};

/// How long a notice stays, also the one that asks for a second ctrl-c.
const NOTICE: Duration = Duration::from_secs(3);
/// So long no key was pressed before one can answer a question. The user can be in the middle of a word.
pub(super) const PAUSE: Duration = Duration::from_millis(500);
/// Time between two pictures while a turn runs.
const PICTURE: Duration = Duration::from_millis(80);
/// What the model does, in a word. Each turn takes the next one.
const DOING: [&str; 8] = [
    "Pondering",
    "Tinkering",
    "Brewing",
    "Mulling",
    "Sketching",
    "Weighing",
    "Puzzling",
    "Untangling",
];

/// The moment something happens.
pub(super) struct Now {
    pub(super) at: Instant,
    /// The same moment, as the user's clock shows it.
    pub(super) local: ZonedDateTime,
}

/// What a key means.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum Press {
    Char(char),
    Paste(String),
    NewLine,
    Enter,
    Escape,
    /// ctrl-c.
    Interrupt,
    PageUp,
    PageDown,
    ToEnd,
    Edit(Edit),
}

/// A key that changes the input or moves in it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Edit {
    Backspace,
    Delete,
    DeleteWord,
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    Up,
    Down,
}

/// What the runner has to do after a change.
#[derive(Debug)]
pub(super) enum Effect {
    None,
    Send(Vec<Command>),
    /// Run what the user typed: a command or a skill.
    Run(String),
    /// Ask what runs in the background, for [`Model::close`].
    AskToQuit,
    Quit,
}

/// A turn that runs.
pub(super) struct Turn {
    pub(super) since: Instant,
    doing: &'static str,
    /// Old turns are summed up first.
    is_compacting: bool,
    /// Tokens of its replies so far.
    pub(super) tokens: u64,
    pub(super) retry: Option<Retry>,
    pub(super) is_stopping: bool,
    failure: Option<Box<Failure>>,
}

impl Turn {
    /// What it does now, in a word or two.
    pub(super) fn doing(&self) -> &'static str {
        if self.is_stopping {
            "Stopping"
        } else if self.is_compacting {
            "Compacting history"
        } else {
            self.doing
        }
    }
}

/// The model call is sent again.
pub(super) struct Retry {
    /// Which attempt comes, from 1.
    pub(super) attempt: u8,
    pub(super) at: Instant,
    pub(super) why: &'static str,
}

/// Something that the user has to decide.
pub(super) struct Question {
    pub(super) subject: Subject,
    /// From here on a key can answer it. `None` while it waits behind another one.
    opens: Option<Instant>,
    /// Which of its [`choices`](Self::choices) `⏎` takes.
    pub(super) marked: usize,
    /// Rows of it above the view, and how many a page has. The view sets both right.
    pub(super) top: usize,
    pub(super) page: usize,
    /// Not all of it is in view. The view sets it.
    pub(super) is_long: bool,
}

/// What a question is about.
pub(super) enum Subject {
    /// A call that may run or not.
    Call {
        id: AskId,
        scope: Scope,
        /// The name of the subagent that asks. `None` for the session itself.
        who: Option<Box<str>>,
        request: Box<ApprovalRequest>,
    },
    /// The end of the session, and what stops then.
    Close(Vec<Stops>),
}

/// Something that stops when the session ends.
pub(super) struct Stops {
    pub(super) what: Box<str>,
    /// A shell or a subagent. Empty for the turn.
    pub(super) kind: &'static str,
    pub(super) since: Instant,
}

/// The keys that answer a question.
const CHOICES: [(char, Answer); 3] = [('a', Answer::Always), ('y', Answer::Yes), ('n', Answer::No)];

impl Question {
    fn new(subject: Subject) -> Self {
        let mut question = Self {
            subject,
            opens: None,
            marked: 0,
            top: 0,
            page: 0,
            is_long: false,
        };
        // A quick key makes no lasting rule, and ends no work.
        let quick = match question.subject {
            Subject::Call { .. } => Answer::Yes,
            Subject::Close(_) => Answer::No,
        };
        let choices = question.choices().iter();
        question.marked = choices.take_while(|choice| choice.1 != quick).count();
        question
    }

    /// What can be answered, from the top.
    pub(super) fn choices(&self) -> &'static [(char, Answer)] {
        match &self.subject {
            Subject::Call { request, .. } if request.always.is_some() => &CHOICES,
            _ => &CHOICES[1..],
        }
    }

    fn can_answer(&self, now: Instant) -> bool {
        self.opens.is_some_and(|opens| now >= opens)
    }

    fn is_call(&self) -> bool {
        matches!(self.subject, Subject::Call { .. })
    }
}

/// A short text that goes by itself.
pub(super) struct Notice {
    pub(super) text: &'static str,
    until: Instant,
    /// A second ctrl-c ends the session.
    asks_to_quit: bool,
}

/// The whole state of the screen.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each says something of its own"
)]
pub(super) struct Model {
    pub(super) talk: Talk,
    pub(super) input: Input,
    pub(super) turn: Option<Turn>,
    pub(super) jobs: Jobs,
    /// The git branch of the project, when it has one.
    pub(super) branch: Option<Branch>,
    /// A turn can have changed files. The runner takes it.
    pub(super) wants_branch: bool,
    /// The steps of the model. Empty with no plan.
    plan: Box<[TodoItem]>,
    /// The first one is on the screen, the others wait.
    pub(super) questions: VecDeque<Question>,
    allowed: Allowed,
    bells: Bells,
    /// The terminal has to ring. The runner takes it.
    pub(super) rings: bool,
    pub(super) notice: Option<Notice>,
    /// What the session runs on, once it is known.
    pub(super) info: Option<ModelInfo>,
    /// The name of the project folder.
    pub(super) folder: String,
    /// Tokens of the last prompt.
    pub(super) context: u64,
    pub(super) hours: Hours,
    /// Columns of the input, set by the view.
    pub(super) columns: usize,
    /// The screen has no room for all parts. Then nobody can read a question.
    pub(super) is_too_small: bool,
    /// A command of the user still runs.
    is_busy: bool,
    /// The user wants to quit, and what runs is not known yet.
    is_closing: bool,
    /// Turns so far.
    turns: usize,
}

impl Model {
    pub(super) fn new(
        folder: String,
        hours: Hours,
        bells: Bells,
        change_max: usize,
        header: String,
    ) -> Self {
        let mut model = Self {
            talk: Talk::new(change_max),
            input: Input::default(),
            turn: None,
            jobs: Jobs::new(),
            branch: None,
            wants_branch: true,
            plan: Box::default(),
            questions: VecDeque::new(),
            allowed: Allowed::default(),
            bells,
            rings: false,
            notice: None,
            info: None,
            folder,
            context: 0,
            hours,
            columns: 0,
            is_too_small: false,
            is_busy: false,
            is_closing: false,
            turns: 0,
        };
        model.talk.push(Kind::Header, header);
        model
    }

    /// Something is wrong, and the session goes on.
    pub(super) fn warn(&mut self, text: &str) {
        self.talk.push(Kind::Warning, clean(text).into_owned());
    }

    /// When the screen changes by itself the next time. `None` when only the clock does.
    pub(super) fn next_change(&self, now: Instant) -> Option<Instant> {
        // With a question open nothing turns.
        let moves = self.turn.is_some() && self.questions.is_empty();
        let picture = moves.then(|| now + PICTURE);
        let notice = self.notice.as_ref().map(|notice| notice.until);
        let jobs = self.jobs.next_change(now);
        picture.into_iter().chain(notice).chain(jobs).min()
    }

    /// How far the plan is, and its next step. `None` with no plan.
    pub(super) fn plan(&self) -> Option<(String, &str)> {
        let all = self.plan.len();
        let done = self.plan.iter().filter(|step| step.done).count();
        let next = self.plan.iter().find(|step| !step.done);
        let next = next.map_or("all done", |step| &step.text);
        (all > 0).then(|| (format!("plan {done}/{all}"), next))
    }

    /// Takes away what is over.
    pub(super) fn pass(&mut self, now: Instant) {
        self.notice.take_if(|notice| notice.until <= now);
    }

    /// The user pressed a key.
    pub(super) fn press(&mut self, press: Press, now: &Now) -> Effect {
        self.pass(now.at);
        if press == Press::Interrupt {
            return self.interrupt(now);
        }
        if !self.questions.is_empty() {
            return self.press_in_question(press, now);
        }
        if let Some(effect) = self.jobs.press(&press, now.at) {
            if matches!(effect, Effect::Send(_)) {
                self.say("it is asked to stop", now);
            }
            return effect;
        }
        match press {
            Press::Char(c) => self.write(c.encode_utf8(&mut [0; 4]), now),
            Press::Paste(text) => self.write(&text, now),
            Press::NewLine => self.write("\n", now),
            Press::Enter => return self.enter(now),
            Press::Escape => return self.escape(),
            Press::PageUp => self.talk.page_up(),
            Press::PageDown => self.talk.page_down(),
            Press::ToEnd => self.talk.follow_end(),
            Press::Edit(edit) => self.edit(edit),
            Press::Interrupt => {}
        }
        Effect::None
    }

    fn edit(&mut self, edit: Edit) {
        let input = &mut self.input;
        match edit {
            Edit::Backspace => input.backspace(),
            Edit::Delete => input.delete(),
            Edit::DeleteWord => input.delete_word(),
            Edit::Left => input.left(),
            Edit::Right => input.right(),
            Edit::WordLeft => input.word_left(),
            Edit::WordRight => input.word_right(),
            Edit::Home => input.home(),
            Edit::End => input.end(),
            Edit::Up => input.up(self.columns),
            Edit::Down => {
                // Below the last row stand the counts.
                if !input.down(self.columns) {
                    self.jobs.enter();
                }
            }
        }
    }

    fn write(&mut self, text: &str, now: &Now) {
        if !self.input.insert(text) {
            self.say("too long, name a file with @", now);
        }
    }

    /// The first one empties the input. In an empty one it asks, and the next one ends the session.
    fn interrupt(&mut self, now: &Now) -> Effect {
        match self.questions.front() {
            // The user insists.
            Some(question) if !question.is_call() => {
                return if question.can_answer(now.at) {
                    Effect::Quit
                } else {
                    Effect::None
                };
            }
            _ => {}
        }
        if self.notice.as_ref().is_some_and(|n| n.asks_to_quit) {
            return self.quit();
        }
        if self.questions.is_empty() && !self.input.text().is_empty() {
            self.input.take();
            return Effect::None;
        }
        self.say("ctrl-c again to quit", now);
        if let Some(notice) = &mut self.notice {
            notice.asks_to_quit = true;
        }
        Effect::None
    }

    /// The user wants to quit. The second time nothing is asked.
    fn quit(&mut self) -> Effect {
        if mem::replace(&mut self.is_closing, true) {
            Effect::Quit
        } else {
            Effect::AskToQuit
        }
    }

    /// Ends the session, or asks first when that stops work. `running` is what runs in the background.
    pub(super) fn close(&mut self, running: Vec<Running>, now: &Now) -> Effect {
        self.is_closing = false;
        let turn = self.turn.as_ref().map(|turn| Stops {
            what: "the turn that runs".into(),
            kind: "",
            since: turn.since,
        });
        let running = running.into_iter().map(|job| Stops {
            what: job.label,
            kind: job.id.kind(),
            since: job.since,
        });
        let stops: Vec<_> = turn.into_iter().chain(running).collect();
        if stops.is_empty() {
            return Effect::Quit;
        }
        if let Some(waits) = self.questions.front_mut() {
            waits.opens = None;
        }
        self.questions
            .push_front(Question::new(Subject::Close(stops)));
        self.open_question(now);
        Effect::None
    }

    /// Stops the turn. With none it goes back to the end of the conversation.
    fn escape(&mut self) -> Effect {
        match &mut self.turn {
            Some(turn) if turn.is_stopping => Effect::None,
            Some(turn) => {
                turn.is_stopping = true;
                Effect::Send(vec![Command::Stop])
            }
            None => {
                self.talk.follow_end();
                Effect::None
            }
        }
    }

    fn enter(&mut self, now: &Now) -> Effect {
        let needs_end = match parse(self.input.text()) {
            Parsed::Empty => {
                self.input.take();
                return Effect::None;
            }
            // They send a message, or leave the session of the turn.
            Parsed::Text(_) | Parsed::Skill(..) | Parsed::Slash(Slash::Clear, _) => true,
            Parsed::Slash(Slash::Resume, id) => !id.is_empty(),
            Parsed::Slash(..) => false,
        };
        if self.is_busy {
            self.say("the last command still runs", now);
            return Effect::None;
        }
        if needs_end && self.turn.is_some() {
            self.say("a turn runs, esc stops it", now);
            return Effect::None;
        }
        let is_message = matches!(parse(self.input.text()), Parsed::Text(_));
        let text = self.input.take();
        if is_message {
            return self.send(text, now);
        }
        self.is_busy = true;
        Effect::Run(text)
    }

    /// Sends a message. Its turn counts from here, so nothing else is sent before it starts.
    fn send(&mut self, text: String, now: &Now) -> Effect {
        self.talk.follow_end();
        self.talk.push(Kind::User, text.trim_end().to_owned());
        self.start_turn(now);
        Effect::Send(vec![Command::Send { text }])
    }

    fn start_turn(&mut self, now: &Now) {
        self.turn.get_or_insert_with(|| {
            self.turns += 1;
            Turn {
                since: now.at,
                doing: DOING[(self.turns - 1) % DOING.len()],
                is_compacting: false,
                tokens: 0,
                retry: None,
                is_stopping: false,
                failure: None,
            }
        });
    }

    /// Answers only after a pause with no key. Any other text goes to the input.
    fn press_in_question(&mut self, press: Press, now: &Now) -> Effect {
        let Some(question) = self.questions.front_mut() else {
            return Effect::None;
        };
        let can_answer = question.can_answer(now.at) && !self.is_too_small;
        let choices = question.choices();
        let of_key = |key| choices.iter().find(|choice| choice.0 == key);
        match press {
            // A no is always safe.
            Press::Escape => return self.answer(Answer::No, true, now),
            Press::Enter if can_answer => {
                let (_, answer) = choices[question.marked];
                return self.answer(answer, false, now);
            }
            Press::Char(key) if can_answer && of_key(key).is_some() => {
                let answer = of_key(key).map_or(Answer::No, |choice| choice.1);
                return self.answer(answer, false, now);
            }
            Press::Edit(Edit::Up) => question.marked = question.marked.saturating_sub(1),
            Press::Edit(Edit::Down) => {
                question.marked = (question.marked + 1).min(choices.len() - 1);
            }
            Press::PageUp => question.top = question.top.saturating_sub(question.page),
            Press::PageDown => question.top += question.page,
            press => {
                question.opens = Some(now.at + PAUSE);
                match press {
                    Press::Char(c) => self.write(c.encode_utf8(&mut [0; 4]), now),
                    Press::Paste(text) => self.write(&text, now),
                    Press::NewLine => self.write("\n", now),
                    Press::Edit(edit) => self.edit(edit),
                    _ => {}
                }
            }
        }
        Effect::None
    }

    /// Answers the question on the screen. With `is_for_all` the calls that wait get the same answer.
    fn answer(&mut self, answer: Answer, is_for_all: bool, now: &Now) -> Effect {
        let Some(question) = self.questions.pop_front() else {
            return Effect::None;
        };
        let mut commands = Vec::new();
        match question.subject {
            Subject::Close(_) if answer == Answer::Yes => return Effect::Quit,
            Subject::Close(_) => {}
            Subject::Call { id, request, .. } => {
                commands.push(Command::Answer(id, answer));
                if answer == Answer::Always {
                    self.allowed.add(&request);
                }
                let allowed = &self.allowed;
                self.questions.retain(|question| {
                    let Subject::Call { id, request, .. } = &question.subject else {
                        return true;
                    };
                    let answer = match answer {
                        Answer::Always if allowed.covers(request) => Answer::Yes,
                        answer if is_for_all => answer,
                        _ => return true,
                    };
                    commands.push(Command::Answer(*id, answer));
                    false
                });
            }
        }
        self.open_question(now);
        Effect::Send(commands)
    }

    /// The first question can be answered after a pause.
    fn open_question(&mut self, now: &Now) {
        if let Some(question) = self.questions.front_mut() {
            question.opens.get_or_insert(now.at + PAUSE);
        }
    }

    /// What runs in the background now.
    pub(super) fn set_background(&mut self, now: Background, at: &Now) {
        self.jobs.update(now, at.at);
    }

    /// Shows a short text for a moment.
    fn say(&mut self, text: &'static str, now: &Now) {
        self.notice = Some(Notice {
            text,
            until: now.at + NOTICE,
            asks_to_quit: false,
        });
    }

    /// A command that the user `typed` has its answer. Another session starts with `opened`.
    pub(super) fn ran(&mut self, typed: &str, outcome: Outcome, now: &Now) -> Effect {
        self.is_busy = false;
        match outcome {
            Outcome::Show(rows) => self.tell(typed, &rows),
            Outcome::Send(rows, text) => {
                self.tell(typed, &rows);
                // One can have started by itself since then.
                if self.turn.is_some() {
                    self.input.insert(&text);
                    self.say("a turn runs, esc stops it", now);
                } else {
                    return self.send(text, now);
                }
            }
            Outcome::Opened(opened) => self.open(opened.header, opened.left.as_deref()),
            Outcome::Exit => return self.quit(),
            Outcome::Gone => return Effect::Quit,
        }
        Effect::None
    }

    /// Shows the lines of a command below what the user typed.
    fn tell(&mut self, typed: &str, rows: &[String]) {
        if rows.is_empty() {
            return;
        }
        let text = format!("{}\n{}", typed.trim(), rows.join("\n"));
        self.talk.push(Kind::Told, clean(&text).into_owned());
        self.talk.follow_end();
    }

    /// Another session is open. What the user typed meanwhile stays.
    fn open(&mut self, header: String, left: Option<&str>) {
        self.talk.clear();
        self.plan = Box::default();
        self.questions.clear();
        self.jobs = Jobs::new();
        self.wants_branch = true;
        (self.turn, self.context) = (None, 0);
        self.talk.push(Kind::Header, header);
        if let Some(id) = left {
            let text = format!("to go back: /resume {id}");
            self.talk.push(Kind::Told, text);
        }
    }

    /// Something happened in an agent. Gives the answer to a question that the user has answered before.
    pub(super) fn event(&mut self, event: Event, now: &Now) -> Option<Command> {
        let scope = event.scope;
        let agent = match scope {
            Scope::Subagent(id) => Some(id),
            _ => None,
        };
        self.jobs.event(&event.kind, agent);
        match event.kind {
            EventKind::Approval(id, request) => {
                if self.allowed.covers(&request) {
                    return Some(Command::Answer(id, Answer::Yes));
                }
                self.rings |= self.bells.approval;
                let name = agent.map(|id| match self.jobs.name_of(id) {
                    Some(name) => name.into(),
                    None => id.to_string().into(),
                });
                let subject = Subject::Call {
                    id,
                    scope,
                    who: name,
                    request,
                };
                self.questions.push_back(Question::new(subject));
                self.open_question(now);
            }
            EventKind::TurnEnd { status, took, cut } => {
                // Nobody waits for the answer any more.
                self.questions.retain(|question| {
                    !matches!(&question.subject, Subject::Call { scope: asks, .. } if *asks == scope)
                });
                self.open_question(now);
                if scope == Scope::Session {
                    self.end_turn(status, took, cut, now);
                }
            }
            // The work of a subagent is told when it ends.
            _ if scope != Scope::Session => {}
            EventKind::TurnStart { .. } => {
                // A plan that is done stays until the next turn.
                if self.plan.iter().all(|step| step.done) {
                    self.plan = Box::default();
                }
                self.start_turn(now);
            }
            EventKind::Text(text) => {
                self.no_retry();
                self.talk.answer(&clean(&text));
            }
            EventKind::ToolStart(run) => {
                self.no_retry();
                self.talk.start_call(&run);
            }
            EventKind::Tool(mut tool) => self.talk.end_call(&mut tool),
            EventKind::Todo(items) => self.plan = items,
            EventKind::Retrying {
                attempt,
                after,
                reason,
            } => {
                if let Some(turn) = &mut self.turn {
                    turn.retry = Some(Retry {
                        attempt: attempt.saturating_add(1),
                        at: now.at + after,
                        why: why(reason),
                    });
                }
            }
            EventKind::Usage(step) => {
                let counts = step.counts;
                let prompt = [counts.input, counts.cache_read, counts.cache_write];
                self.context = prompt.into_iter().map(u64::from).sum();
                if let Some(turn) = &mut self.turn {
                    turn.tokens += u64::from(counts.output);
                }
            }
            EventKind::CondenseStart => self.compacts(true),
            EventKind::CondenseEnd => self.compacts(false),
            EventKind::Failed(failure) => {
                if let Some(turn) = &mut self.turn {
                    turn.failure = Some(failure);
                }
            }
            kind => {
                if let Some(text) = notice(&kind) {
                    let kind = match kind {
                        EventKind::NotSaved(_) => Kind::Warning,
                        _ => Kind::Told,
                    };
                    self.talk.push(kind, clean(text.trim()).into_owned());
                }
            }
        }
        None
    }

    fn compacts(&mut self, is_compacting: bool) {
        if let Some(turn) = &mut self.turn {
            turn.is_compacting = is_compacting;
        }
    }

    fn no_retry(&mut self) {
        if let Some(turn) = &mut self.turn {
            turn.retry = None;
        }
    }

    fn end_turn(&mut self, status: Status, took: Duration, cut: Option<Cut>, now: &Now) {
        // What it says about the turn is over too.
        self.notice.take_if(|notice| !notice.asks_to_quit);
        self.wants_branch = true;
        self.talk.stop_calls();
        self.rings |= self.bells.ends_turn(took);
        let failure = self.turn.take().and_then(|turn| turn.failure);
        let (took, time) = (whole(took), self.hours.time(&now.local));
        let (kind, text) = match status {
            Status::Cancelled => (
                Kind::Stopped,
                format!("Stopped after {took} · what should the model do instead?"),
            ),
            Status::Error => (
                Kind::Failed,
                format!("Failed after {took} · {}", reason(failure.as_deref())),
            ),
            Status::Closed | Status::Active | Status::Idle => {
                let cut = cut.map(|cut| format!(" · {}", cut.mark()));
                let cut = cut.unwrap_or_default();
                (Kind::Done, format!("* Done in {took}{cut} · {time}"))
            }
        };
        self.talk.push(kind, clean(&text).into_owned());
    }
}

/// Why a model call is sent again, for the user.
fn why(reason: RetryReason) -> &'static str {
    match reason {
        RetryReason::RateLimit => "too many requests",
        RetryReason::Overloaded => "the provider is busy",
        RetryReason::Server => "the provider has an error",
        RetryReason::Timeout => "no answer came",
        RetryReason::Network => "no connection",
    }
}

#[cfg(test)]
pub(super) mod tests {
    use lazyrig_core::{event::CallEnd, id::ConvId};

    use super::*;
    use crate::{calls::tests::ended, tui::talk::tests::text_of};

    /// `millis` after `start`, at 10:42 in the morning.
    pub(in crate::tui) fn later(start: Instant, millis: u64) -> Now {
        let day = jiff::civil::date(2027, 1, 1).at(10, 42, 0, 0);
        Now {
            at: start + Duration::from_millis(millis),
            local: day.to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap(),
        }
    }

    pub(in crate::tui) fn model() -> Model {
        let header = "lazyrig 0.1.0 · p/m1 high · /help".to_owned();
        let bells = Bells {
            approval: true,
            completion: Some(Duration::from_secs(30)),
        };
        Model::new("parser".to_owned(), Hours::Twelve, bells, 40, header)
    }

    pub(in crate::tui) fn of_session(kind: EventKind) -> Event {
        let scope = Scope::Session;
        Event { scope, kind }
    }

    pub(in crate::tui) fn ends(status: Status) -> Event {
        let took = Duration::from_secs(42);
        let cut = None;
        of_session(EventKind::TurnEnd { status, took, cut })
    }

    pub(in crate::tui) fn asks(id: u32, target: &str) -> Event {
        let request = ApprovalRequest {
            tool: "shell".into(),
            target: target.into(),
            why: "deletes files".into(),
            change: None,
            always: Some(target.into()),
        };
        of_session(EventKind::Approval(AskId(id), Box::new(request)))
    }

    /// The commands of an effect, as text.
    fn sent(effect: &Effect) -> String {
        match effect {
            Effect::Send(commands) => format!("{commands:?}"),
            effect => format!("{effect:?}"),
        }
    }

    pub(in crate::tui) fn type_in(model: &mut Model, text: &str, now: &Now) {
        for c in text.chars() {
            assert!(matches!(model.press(Press::Char(c), now), Effect::None));
        }
    }

    /// The conversation, one block on each line.
    fn told(model: &mut Model) -> Vec<String> {
        model.talk.fit(200, 1000);
        let rows = model.talk.view();
        rows.map(|(_, row)| text_of(&row.content)).collect()
    }

    #[test]
    fn a_message_is_a_turn_and_the_next_one_waits_for_its_end() {
        let now = later(Instant::now(), 0);
        let mut model = model();
        type_in(&mut model, "hi", &now);
        let sent = model.press(Press::Enter, &now);
        assert!(
            matches!(&sent, Effect::Send(all) if matches!(&all[..], [Command::Send { text }] if text == "hi"))
        );

        // Before the first event too: a second message would start after a stop.
        for kind in [
            None,
            Some(EventKind::TurnStart {
                conv: "c0000001".parse::<ConvId>().unwrap(),
            }),
        ] {
            if let Some(kind) = kind {
                model.event(of_session(kind), &now);
            }
            type_in(&mut model, "x", &now);
            assert!(matches!(model.press(Press::Enter, &now), Effect::None));
        }
        assert_eq!(model.input.text(), "xx", "the draft stays");
        assert!(model.notice.is_some());

        model.event(of_session(EventKind::Text("one \x1b[2J".into())), &now);
        let tool = ended("shell", "make", CallEnd::Forbidden);
        model.event(of_session(EventKind::Tool(Box::new(tool))), &now);
        model.event(of_session(EventKind::Text("\ntwo".into())), &now);
        // A tool that only keeps the plan shows no line, and the texts around it stay apart.
        let plan = ended("write_todos", "", CallEnd::Done);
        model.event(of_session(EventKind::Tool(Box::new(plan))), &now);
        model.event(of_session(EventKind::Text("three".into())), &now);
        model.event(ends(Status::Closed), &now);
        let want = [
            "lazyrig 0.1.0 · p/m1 high · /help",
            "hi",
            "one [2J",
            "Run make · your rule forbids it",
            "two",
            "three",
            "* Done in 42s · 10:42 AM",
        ];
        assert_eq!(told(&mut model), want);
        assert!(model.notice.is_none(), "no turn runs any more");
        let sent = model.press(Press::Enter, &now);
        assert!(
            matches!(&sent, Effect::Send(all) if matches!(&all[..], [Command::Send { text }] if text == "xx"))
        );
    }

    #[test]
    fn a_plan_stays_until_the_turn_after_its_end() {
        let now = later(Instant::now(), 0);
        let mut model = model();
        let step = |text: &str, done| TodoItem {
            text: text.into(),
            done,
        };
        let start = || {
            let conv = "c0000001".parse::<ConvId>().unwrap();
            of_session(EventKind::TurnStart { conv })
        };
        for (second, want) in [(false, ("plan 1/2", "b")), (true, ("plan 2/2", "all done"))] {
            let steps = [step("a", true), step("b", second)];
            model.event(of_session(EventKind::Todo(steps.into())), &now);
            let (done, next) = model.plan().unwrap();
            assert_eq!((&*done, next), want);
            model.event(ends(Status::Closed), &now);
            assert!(model.plan().is_some());
            model.event(start(), &now);
            assert_eq!(model.plan().is_some(), !second);
        }
    }

    #[test]
    fn typing_never_answers_a_question() {
        let start = Instant::now();
        let mut model = model();
        model.event(asks(1, "rm x"), &later(start, 0));
        // The user is in the middle of a message, with no pause of half a second.
        for (at, c) in [(100, 'm'), (500, 'a'), (900, 'y'), (1300, ' ')] {
            let effect = model.press(Press::Char(c), &later(start, at));
            assert!(matches!(effect, Effect::None), "{c}");
        }
        let paste = model.press(Press::Paste("y".to_owned()), &later(start, 9000));
        assert!(matches!(paste, Effect::None));
        assert_eq!(model.input.text(), "may y");
        assert!(matches!(
            model.press(Press::Enter, &later(start, 9_100)),
            Effect::None
        ));
        model.is_too_small = true;
        let blind = model.press(Press::Char('y'), &later(start, 30_000));
        assert!(matches!(blind, Effect::None));
        assert_eq!(model.questions.len(), 1);

        model.is_too_small = false;
        let (up, down) = (Press::Edit(Edit::Up), Press::Edit(Edit::Down));
        for (keys, want) in [
            (vec![Press::Char('y')], "Yes"),
            (vec![Press::Char('n')], "No"),
            (vec![Press::Escape], "No"),
            (vec![Press::Enter], "Yes"),
            (vec![down.clone(), down, Press::Enter], "No"),
            (vec![up.clone(), up, Press::Enter], "Always"),
        ] {
            let mut model = self::model();
            model.event(asks(7, "rm x"), &later(start, 40_000));
            let effects = keys
                .into_iter()
                .map(|key| model.press(key, &later(start, 41_000)));
            let effect = effects.last().unwrap();
            assert_eq!(sent(&effect), format!("[Answer(AskId(7), {want})]"));
            assert!(model.questions.is_empty());
        }
    }

    #[test]
    fn questions_wait_for_each_other_and_an_always_answers_the_same_ones() {
        let start = Instant::now();
        let ask = |model: &mut Model| {
            for (id, target) in [(1, "make"), (2, "rm x"), (3, "make"), (4, "ls")] {
                assert!(model.event(asks(id, target), &later(start, 0)).is_none());
            }
        };
        let mut model = model();
        ask(&mut model);
        assert!(mem::take(&mut model.rings));
        let effect = model.press(Press::Char('a'), &later(start, 1000));
        assert_eq!(
            sent(&effect),
            "[Answer(AskId(1), Always), Answer(AskId(3), Yes)]"
        );
        // The next one came on the screen just now, so the same key does not count for it.
        let effect = model.press(Press::Char('y'), &later(start, 1100));
        assert_eq!(sent(&effect), "None");
        let effect = model.press(Press::Escape, &later(start, 1200));
        assert_eq!(
            sent(&effect),
            "[Answer(AskId(2), No), Answer(AskId(4), No)]"
        );
        // One that was on its way.
        let answer = model.event(asks(5, "make"), &later(start, 1300));
        assert_eq!(format!("{answer:?}"), "Some(Answer(AskId(5), Yes))");
        assert!(model.questions.is_empty() && model.input.text() == "y");
    }

    #[test]
    fn closing_asks_only_when_work_would_stop() {
        let start = Instant::now();
        let now = later(start, 0);
        let job = || Running {
            id: "sa000001".parse().unwrap(),
            label: "callers".into(),
            since: start,
        };
        assert!(matches!(model().close(Vec::new(), &now), Effect::Quit));
        for (key, want) in [
            (Press::Enter, "Send([])"),
            (Press::Char('n'), "Send([])"),
            (Press::Escape, "Send([])"),
            (Press::Char('y'), "Quit"),
            (Press::Interrupt, "Quit"),
        ] {
            let mut model = model();
            model.event(asks(1, "make"), &now);
            let effect = model.close(vec![job()], &later(start, 1000));
            assert!(matches!(effect, Effect::None));
            // Too early, whatever the key is.
            if key != Press::Escape {
                let effect = model.press(Press::Interrupt, &later(start, 1100));
                assert_eq!(format!("{effect:?}"), "None");
            }
            let effect = model.press(key, &later(start, 2000));
            assert_eq!(format!("{effect:?}"), want);
            if want != "Quit" {
                let first = &model.questions[0];
                assert!(first.is_call() && !first.can_answer(later(start, 2100).at));
            }
        }
    }

    #[test]
    fn a_question_goes_with_the_turn_that_asked() {
        let now = later(Instant::now(), 0);
        let mut model = model();
        let subagent = Scope::Subagent("sa000001".parse().unwrap());
        for (scope, stays) in [(Scope::Session, true), (subagent, false)] {
            let mut question = asks(1, "make");
            question.scope = subagent;
            model.event(question, &now);
            let mut end = ends(Status::Cancelled);
            end.scope = scope;
            model.event(end, &now);
            assert_eq!(!model.questions.is_empty(), stays, "{scope}");
        }
    }

    #[test]
    fn escape_stops_once_and_ctrl_c_asks_before_it_quits() {
        let start = Instant::now();
        let now = later(start, 0);
        let mut model = model();
        assert!(matches!(model.press(Press::Escape, &now), Effect::None));
        type_in(&mut model, "hi", &now);
        model.press(Press::Enter, &now);
        let stop = model.press(Press::Escape, &now);
        assert_eq!(sent(&stop), "[Stop]");
        assert!(matches!(model.press(Press::Escape, &now), Effect::None));

        type_in(&mut model, "draft", &now);
        for (at, want) in [
            (0, "None"),
            (0, "None"),
            (3000, "None"),
            (5999, "AskToQuit"),
            (5999, "Quit"),
        ] {
            let effect = model.press(Press::Interrupt, &later(start, at));
            assert_eq!(format!("{effect:?}"), want, "at {at}");
            assert!(model.input.text().is_empty());
        }
    }

    #[test]
    fn a_command_runs_in_a_turn_but_none_that_ends_the_session() {
        let now = later(Instant::now(), 0);
        for (line, runs) in [
            ("/usage", true),
            ("/resume", true),
            ("/resume abc", false),
            ("/clear", false),
            ("/tdd fix it", false),
        ] {
            let mut model = model();
            model.start_turn(&now);
            type_in(&mut model, line, &now);
            let effect = model.press(Press::Enter, &now);
            assert_eq!(matches!(effect, Effect::Run(_)), runs, "{line}");
            assert_eq!(model.input.text().is_empty(), runs, "{line}");
        }
        let mut model = model();
        let rows = vec!["a".to_owned(), "b".to_owned()];
        model.ran("/usage ", Outcome::Show(rows), &now);
        assert_eq!(told(&mut model)[1..], ["/usage", "a", "b"]);
    }
}
