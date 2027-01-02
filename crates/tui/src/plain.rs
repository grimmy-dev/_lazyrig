//! The line frontend: lines in on stdin, model text out on stdout, everything else on stderr.

use std::{
    borrow::Cow,
    env,
    future::poll_fn,
    io::{self, IsTerminal, Write},
    mem,
    task::Poll,
    time::Duration,
};

use jiff::ZonedDateTime;
use lazyrig_core::{
    event::{
        Answer, ApprovalRequest, AskId, CallEnd, CredError, Cut, Event, EventKind, Failure,
        FileChange, ToolDone, ToolRun, UNASKED_MAX,
    },
    prompt::UsageDelta,
    scope::Scope,
    status::Status,
};
use tokio::{
    fs::File,
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader, Lines},
    select,
    signal::unix::{Signal, SignalKind, signal},
    sync::mpsc,
    time::sleep,
};

use crate::{
    allowed::Allowed,
    bells::{BELL, Bells},
    calls::{Calls, place, problem, words},
    clock::Hours,
    live::{Live, TICK, WORKING},
    markdown::Painter,
    protocol::Command,
    slash::{self, Outcome},
};

/// A line on stderr. `eprintln!` panics when the terminal is gone, and then nobody would stop what still runs.
macro_rules! say {
    ($($text:tt)*) => {{
        let _ = writeln!(io::stderr(), $($text)*);
    }};
}

/// Like `say!`, and the cursor stays on the line.
macro_rules! ask {
    ($($text:tt)*) => {{
        let _ = write!(io::stderr(), $($text)*);
    }};
}

/// What a plain session shows on stderr.
#[derive(Debug)]
pub struct Options {
    /// First line, before any prompt.
    pub header: String,
    /// Add each turn's tokens to its footer.
    pub usage: bool,
    /// Allow every call without waiting for an answer.
    pub yes: bool,
}

/// How a plain session looks on a terminal. In a pipe the text of the model stays exact and nothing has a color.
#[derive(Clone, Copy, Debug)]
#[expect(clippy::struct_excessive_bools, reason = "one for each setting")]
pub struct Look {
    /// Show bold, lists and code in the text of the model.
    pub markdown: bool,
    /// Put an empty line between two parts.
    pub spacing: bool,
    /// Show one line that says what runs now.
    pub live: bool,
    /// How much of the tool calls shows. Also in a pipe.
    pub activity: Activity,
    /// Most lines of a change that show.
    pub change_max: usize,
    /// The shape of the cursor.
    pub cursor: Cursor,
    /// Let the cursor blink.
    pub blinks: bool,
    /// How the time in a footer counts.
    pub hours: Hours,
    /// When the terminal rings. Never in a pipe.
    pub bells: Bells,
}

/// How much of the tool calls a plain session shows. A change of a file always shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Activity {
    /// Nothing.
    Off,
    /// One line for all calls of a step.
    Steps,
    /// One line for each call.
    Calls,
}

/// The shape of a cursor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cursor {
    /// The whole cell.
    Block,
    /// A line in front of the next character.
    Bar,
    /// A line below it.
    Underline,
}

/// Gives the terminal a cursor, and its own one back when this drops, so also after a crash.
pub(crate) struct CursorShape<W: Write>(W);

impl<W: Write> CursorShape<W> {
    pub(crate) fn set(mut terminal: W, cursor: Cursor, blinks: bool) -> Self {
        let code = match cursor {
            Cursor::Block => 2,
            Cursor::Underline => 4,
            Cursor::Bar => 6,
        };
        // The one that blinks stands right before the one that does not.
        let code = code - u8::from(blinks);
        let _ = write!(terminal, "\x1b[{code} q");
        Self(terminal)
    }
}

impl<W: Write> Drop for CursorShape<W> {
    fn drop(&mut self) {
        let _ = write!(self.0, "\x1b[0 q");
    }
}

// The colors of the terminal itself, so they fit its theme.
const BOLD: &str = "1";
const GREY: &str = "2";
const RED: &str = "31";
const GREEN: &str = "32";
const YELLOW: &str = "1;33";
const BLUE: &str = "34";

/// Rings the terminal, when `is_on` says so.
fn ring(is_on: bool) {
    if is_on {
        ask!("{BELL}");
    }
}

/// Whether the user wants no color at all: <https://no-color.org>.
fn no_color() -> bool {
    env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
}

/// `text` for stderr, in a color when that is a terminal.
fn paint<'a>(code: &str, text: &'a str) -> Cow<'a, str> {
    if text.is_empty() || no_color() || !io::stderr().is_terminal() {
        return text.into();
    }
    format!("\x1b[{code}m{text}\x1b[0m").into()
}

/// The lines of a change: green came in, red went out.
fn paint_change(lines: &str) -> String {
    let paint = |line| {
        let mark = str::trim_start_matches(line, |c: char| c == ' ' || c.is_ascii_digit());
        let code = match mark.chars().next() {
            Some('+') => GREEN,
            Some('-') => RED,
            _ => GREY,
        };
        paint(code, line)
    };
    lines.split_inclusive('\n').map(paint).collect()
}

/// Most lines of a change that show when nothing else is set.
const CHANGE_MAX: usize = 40;
/// How long the end of an answer may take. A terminal that nobody reads must not hold the session.
const LAST_WRITE_MAX: Duration = Duration::from_millis(300);

/// What stands on the screen. An empty line goes between two different ones.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Prompt,
    Answer,
    /// Something ran after the answer, and nothing shows it.
    Hidden,
    /// Tool calls, questions, and the rows of a command.
    Work,
    Footer,
}

/// Where the text of the model goes, and what stands on the screen last.
struct Screen<W> {
    out: W,
    /// `None` when `out` is no terminal.
    painter: Option<Painter>,
    spacing: bool,
    last: Part,
    activity: Activity,
    /// The calls that no line shows yet.
    step: Calls,
    change_max: usize,
    live: Live,
    hours: Hours,
    bells: Bells,
}

impl<W: AsyncWrite + Unpin> Screen<W> {
    /// Gives out the exact text, with nothing around it.
    fn exact(out: W) -> Self {
        Self {
            out,
            painter: None,
            spacing: false,
            last: Part::Work,
            activity: Activity::Off,
            step: Calls::default(),
            change_max: CHANGE_MAX,
            live: Live::new(false, false),
            hours: Hours::Twelve,
            bells: Bells::OFF,
        }
    }

    /// Goes on with `next`, on a line of its own.
    async fn begin(&mut self, next: Part) {
        self.show_step().await;
        self.live.clear(&mut io::stderr());
        if next != Part::Answer {
            self.end_answer().await;
        }
        self.change_to(next);
    }

    /// Shows the calls of the step that is over, in one line.
    async fn show_step(&mut self) {
        let step = mem::take(&mut self.step);
        if step.is_empty() {
            return;
        }
        self.live.clear(&mut io::stderr());
        self.end_answer().await;
        self.change_to(Part::Work);
        let lines: Vec<String> = step.lines().map(|line| line.text()).collect();
        say!("  {}", paint(GREY, &lines.join(" · ")));
    }

    /// Shows what still waits of the answer.
    async fn end_answer(&mut self) {
        if let Some(painter) = &mut self.painter {
            let rest = painter.finish();
            // An answer so short that all of it still waited.
            if self.last != Part::Answer && !rest.trim().is_empty() {
                self.change_to(Part::Answer);
            }
            if self.last == Part::Answer {
                write_unless(sleep(LAST_WRITE_MAX), &mut self.out, &rest).await;
            }
        }
    }

    /// Makes room for the live line, which says what runs now.
    async fn runs(&mut self, run: &ToolRun) {
        let what = words(&run.name).map(|words| format!("{} {}", words.running, run.label));
        self.live.say(what.unwrap_or_else(|| WORKING.to_owned()));
        self.end_answer().await;
        if self.last == Part::Answer {
            self.last = Part::Hidden;
        }
    }

    /// Shows a tool call that ended, when the user wants to see them. Its change always shows, except when the
    /// question did that: a plain file changes with no question.
    async fn ran(&mut self, tool: &ToolDone, is_change_known: bool) {
        let change = tool.change.as_ref().filter(|_| !is_change_known);
        if self.activity == Activity::Calls || change.is_some() {
            self.begin(Part::Work).await;
            let code = match tool.end {
                CallEnd::Done | CallEnd::Started => GREY,
                CallEnd::Failed => RED,
                CallEnd::NotAllowed | CallEnd::Forbidden => YELLOW,
            };
            say!("{}", paint(code, &tool_line(tool)));
        } else if self.activity == Activity::Steps && tool.change.is_none() {
            self.step.add_ended(tool);
        }
        if let Some(change) = change {
            let (lines, left) = change.first(self.change_max);
            ask!("{}", paint_change(&indented(lines)));
            if left > 0 {
                say!("{}", paint(GREY, &format!("       … {left} more lines")));
            }
        }
        self.live.say(WORKING.to_owned());
    }

    /// The next picture of the live line, when no answer stands half on its line.
    fn tick(&mut self) {
        if !self.painter.as_ref().is_some_and(Painter::is_open) {
            self.live.draw(&mut io::stderr());
        }
    }

    fn change_to(&mut self, next: Part) {
        if self.spacing && self.last != next {
            say!();
        }
        self.last = next;
    }

    async fn prompt(&mut self) {
        self.begin(Part::Prompt).await;
        ask!("{}", paint(BLUE, "› "));
    }

    /// Leaves the cursor on a line of its own, with no style open, however the session ends.
    async fn end(&mut self) {
        self.live.clear(&mut io::stderr());
        let has_answer = self.painter.as_ref().is_some_and(Painter::is_open);
        if self.last == Part::Prompt && !has_answer {
            say!();
        } else {
            self.begin(Part::Work).await;
        }
    }

    /// The line that says what runs, with the name of lazyrig in front, and how to return to the session that was
    /// `left`.
    async fn header(&mut self, line: &str, left: Option<&str>) {
        self.begin(Part::Work).await;
        // The plan is the one of the session before.
        self.live.set_plan(&[]);
        let (name, rest) = line.split_at(line.find(' ').unwrap_or(line.len()));
        say!("{}{}", paint(BOLD, name), paint(GREY, rest));
        if let Some(id) = left {
            say!("  to go back: /resume {id}");
        }
    }

    /// Shows a piece of the answer. False when `stop` came first.
    async fn answer(&mut self, text: &str, stop: impl Future<Output = ()>) -> bool {
        let text = match &mut self.painter {
            None => Cow::Borrowed(text),
            Some(painter) => painter.push(text).into(),
        };
        // All of it waits for the next piece.
        if text.is_empty() {
            return true;
        }
        self.begin(Part::Answer).await;
        write_unless(stop, &mut self.out, &text).await
    }
}

/// Input that answers are read from.
pub type Terminal = Box<dyn AsyncBufRead + Unpin + Send>;

/// Who answers a question.
#[derive(Clone, Copy, Debug)]
pub enum Answers {
    /// The user, who types the input too. Only then a prompt is shown.
    Input,
    /// Somebody else than the input, which is a pipe: it must never answer. Opened at the first question.
    /// An error means that nobody is there.
    Terminal(fn() -> io::Result<Terminal>),
}

/// Tells when lazyrig must end: Ctrl-C, a request from outside, or a terminal that was closed. One for the whole
/// run, so none comes between two waits.
pub(crate) struct Interrupts([Option<Signal>; 3]);

impl Interrupts {
    pub(crate) fn new() -> Self {
        let kinds = [
            SignalKind::interrupt(),
            SignalKind::terminate(),
            SignalKind::hangup(),
        ];
        // Without its handler a signal does what it always does: it ends the process.
        Self(kinds.map(|kind| signal(kind).ok()))
    }

    pub(crate) async fn next(&mut self) {
        poll_fn(|cx| {
            let mut signals = self.0.iter_mut().flatten();
            if signals.any(|signal| signal.poll_recv(cx).is_ready()) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }
}

/// How a plain session ended. The binary picks the exit code from it.
#[derive(Debug, Default)]
pub struct PlainEnd {
    /// The last turn ended in an error.
    pub last_failed: bool,
    /// Ctrl-C, or another signal that asked it to end.
    pub interrupted: bool,
}

/// Read stdin until EOF or Ctrl-C. Each line is one turn, and the next prompt waits for its end.
pub async fn run(
    options: &Options,
    look: Look,
    commands: mpsc::Sender<Command>,
    events: mpsc::Receiver<Event>,
) -> PlainEnd {
    let input = BufReader::new(tokio::io::stdin());
    let answers = if std::io::stdin().is_terminal() {
        Answers::Input
    } else {
        Answers::Terminal(open_terminal)
    };
    let is_shown = io::stdout().is_terminal();
    let is_typed = matches!(answers, Answers::Input) && io::stderr().is_terminal();
    let _cursor = is_typed.then(|| CursorShape::set(io::stderr(), look.cursor, look.blinks));
    let screen = Screen {
        painter: is_shown.then(|| Painter::new(look.markdown && !no_color())),
        spacing: look.spacing && is_typed,
        activity: look.activity,
        change_max: look.change_max,
        live: Live::new(look.live && is_typed, look.spacing),
        hours: look.hours,
        bells: if is_typed { look.bells } else { Bells::OFF },
        ..Screen::exact(tokio::io::stdout())
    };
    session(options, commands, events, input, answers, screen).await
}

/// The terminal lazyrig was started from. A job with none, as in CI, cannot open it.
fn open_terminal() -> io::Result<Terminal> {
    let terminal = std::fs::File::open("/dev/tty")?;
    Ok(Box::new(BufReader::new(File::from_std(terminal))))
}

/// [`run`] on any input and output, so a test needs no process. The output gets the exact text.
pub async fn run_on(
    options: &Options,
    commands: mpsc::Sender<Command>,
    events: mpsc::Receiver<Event>,
    input: impl AsyncBufRead + Unpin,
    answers: Answers,
    out: impl AsyncWrite + Unpin,
) -> PlainEnd {
    let screen = Screen::exact(out);
    session(options, commands, events, input, answers, screen).await
}

async fn session(
    options: &Options,
    commands: mpsc::Sender<Command>,
    mut events: mpsc::Receiver<Event>,
    input: impl AsyncBufRead + Unpin,
    answers: Answers,
    mut screen: Screen<impl AsyncWrite + Unpin>,
) -> PlainEnd {
    let mut interrupts = Interrupts::new();
    screen.header(&options.header, None).await;
    let mut end = PlainEnd::default();
    let tty = matches!(answers, Answers::Input);
    let mut asker = Asker::new(options.yes, screen.bells, input, answers);
    // Subagents that run, and whether the input is over: then the session ends with the last one.
    let mut subagents = 0_usize;
    let mut is_over = false;
    // Turns that started by themselves since the last line. After too many the agent waits for a line.
    let mut unasked = 0_u8;

    loop {
        if is_over && (subagents == 0 || unasked >= UNASKED_MAX) {
            break;
        }
        // A pipe gets no prompt, so a log holds no noise.
        if tty && !is_over {
            screen.prompt().await;
        }

        let next = next_input(&mut asker.input, is_over, &mut events, &mut interrupts).await;
        let mut first = None;
        match next {
            Next::Gone => break,
            Next::Interrupted => {
                end.interrupted = true;
                break;
            }
            Next::Over => {
                is_over = true;
                if subagents > 0 {
                    say!("  waiting for {subagents} in the background, Ctrl-C ends it");
                }
                continue;
            }
            Next::Event(event) if event.scope != Scope::Session => {
                screen.last = Part::Work;
                if from_subagent(event, &commands, &mut interrupts, &mut asker).await {
                    end.interrupted = true;
                    break;
                }
                continue;
            }
            Next::Event(event) => {
                if tty {
                    say!();
                }
                first = Some(event);
                unasked = unasked.saturating_add(1);
            }
            Next::Line(line) => match read_line(&line, &commands, &mut interrupts).await {
                None => {
                    end.interrupted = true;
                    break;
                }
                Some(Outcome::Show(rows)) => {
                    show(&rows, &mut screen).await;
                    continue;
                }
                Some(Outcome::Opened(opened)) => {
                    events = opened.events;
                    (subagents, unasked) = (0, 0);
                    screen.header(&opened.header, opened.left.as_deref()).await;
                    continue;
                }
                Some(Outcome::Send(rows, text)) => {
                    show(&rows, &mut screen).await;
                    unasked = 0;
                    if commands.send(Command::Send { text }).await.is_err() {
                        break;
                    }
                }
                Some(Outcome::Exit | Outcome::Gone) => break,
            },
        }

        let turn = wait_turn(
            options,
            &commands,
            first,
            &mut events,
            &mut interrupts,
            &mut asker,
            &mut screen,
        );
        match turn.await {
            None => break,
            Some(turn) => {
                end.last_failed = turn.failed;
                subagents = (subagents + turn.started).saturating_sub(turn.ended);
                if turn.interrupted {
                    end.interrupted = true;
                    break;
                }
            }
        }
    }

    screen.end().await;
    end
}

/// What comes while no turn runs.
enum Next {
    Line(String),
    /// Something in the background ended, and the model goes on by itself. Or a subagent sends its own events.
    Event(Event),
    /// The input has ended.
    Over,
    Interrupted,
    /// The agent is gone.
    Gone,
}

/// Waits for the next line or event. With `is_over` no line comes any more. The steps of a subagent are skipped here:
/// only its questions are for the user.
async fn next_input(
    lines: &mut Lines<impl AsyncBufRead + Unpin>,
    is_over: bool,
    events: &mut mpsc::Receiver<Event>,
    interrupts: &mut Interrupts,
) -> Next {
    loop {
        let event = select! {
            biased;
            () = interrupts.next() => return Next::Interrupted,
            line = lines.next_line(), if !is_over => return match line {
                Ok(Some(line)) => Next::Line(line),
                Ok(None) | Err(_) => Next::Over,
            },
            event = events.recv() => event,
        };
        match event {
            None => return Next::Gone,
            Some(event)
                if event.scope == Scope::Session
                    || matches!(event.kind, EventKind::Approval(..)) =>
            {
                return Next::Event(event);
            }
            Some(_) => {}
        }
    }
}

/// What a typed line leads to. `None` when the user interrupted it.
async fn read_line(
    line: &str,
    commands: &mpsc::Sender<Command>,
    interrupts: &mut Interrupts,
) -> Option<Outcome> {
    select! {
        biased;
        () = interrupts.next() => None,
        outcome = slash::read(line, commands) => Some(outcome),
    }
}

/// The lines of a command.
async fn show(rows: &[String], screen: &mut Screen<impl AsyncWrite + Unpin>) {
    if rows.is_empty() {
        return;
    }
    screen.begin(Part::Work).await;
    for row in rows {
        say!("  {row}");
    }
}

/// How one turn ended, as plain needs it.
struct TurnDone {
    failed: bool,
    interrupted: bool,
    /// Subagents that started in it, and that ended.
    started: usize,
    ended: usize,
}

/// [`Answers`], opened when needed and then kept.
enum Source {
    Input,
    Unopened(fn() -> io::Result<Terminal>),
    Terminal(Lines<Terminal>),
    Nobody,
}

impl Source {
    fn new(answers: Answers) -> Self {
        match answers {
            Answers::Input => Self::Input,
            Answers::Terminal(open) => Self::Unopened(open),
        }
    }
}

/// Puts questions to the user.
struct Asker<I> {
    yes: bool,
    /// Ring for each question.
    rings: bool,
    allowed: Allowed,
    input: Lines<I>,
    source: Source,
}

impl<I: AsyncBufRead + Unpin> Asker<I> {
    fn new(yes: bool, bells: Bells, input: I, answers: Answers) -> Self {
        Self {
            yes,
            rings: bells.approval,
            allowed: Allowed::default(),
            input: input.lines(),
            source: Source::new(answers),
        }
    }

    /// The next typed line. The outer `None` means that nobody is there.
    async fn line(&mut self) -> Option<io::Result<Option<String>>> {
        match &mut self.source {
            Source::Input => Some(self.input.next_line().await),
            Source::Terminal(lines) => Some(lines.next_line().await),
            Source::Nobody | Source::Unopened(_) => None,
        }
    }

    /// Show what a call wants and read the answer. Only `y`, `yes` and an offered `a` or `always` allow it.
    async fn ask(&mut self, request: &ApprovalRequest) -> Answer {
        let text = question(request);
        // The change stands below, in its own colors.
        let change = asked_lines(request);
        let wants = text.strip_suffix(&*change).unwrap_or(&text);
        ask!("{}{}", paint(YELLOW, wants), paint_change(&change));
        if self.yes {
            say!("  allowed by --yes");
            return Answer::Yes;
        }
        ring(self.rings);
        if let Source::Unopened(open) = &self.source {
            self.source = match open() {
                Ok(input) => Source::Terminal(input.lines()),
                Err(e) => {
                    say!("  no terminal: {e}");
                    Source::Nobody
                }
            };
        }
        if matches!(self.source, Source::Nobody) {
            say!("  not allowed: nobody can answer here, --yes allows every call");
            return Answer::Unattended;
        }
        ask!("  {} yes  {} no  ", paint(BLUE, "y"), paint(BLUE, "n"));
        if request.always.is_some() {
            ask!("{} always  ", paint(BLUE, "a"));
        }
        ask!("{}", paint(BLUE, "› "));
        let line = match self.line().await {
            None => return Answer::Unattended,
            Some(Err(e)) => {
                say!("\n  not allowed: cannot read the answer: {e}");
                return Answer::No;
            }
            Some(Ok(None)) => {
                // Ctrl-D leaves the cursor on the question's line.
                say!();
                return Answer::No;
            }
            Some(Ok(Some(line))) => line,
        };
        match line.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => Answer::Yes,
            "a" | "always" if request.always.is_some() => {
                self.allowed.add(request);
                Answer::Always
            }
            _ => Answer::No,
        }
    }
}

/// Shows an event of a subagent. Only its questions are for the user: its work is told when it ends. True when the
/// user interrupted instead of an answer.
async fn from_subagent(
    event: Event,
    commands: &mpsc::Sender<Command>,
    interrupts: &mut Interrupts,
    asker: &mut Asker<impl AsyncBufRead + Unpin>,
) -> bool {
    let EventKind::Approval(id, request) = event.kind else {
        return false;
    };
    if asker.allowed.covers(&request) {
        let _ = commands.send(Command::Answer(id, Answer::Yes)).await;
        return false;
    }
    let line = format!("  subagent {} asks:", event.scope);
    say!("\n{}", paint(YELLOW, &line));
    ask_and_answer(id, &request, commands, interrupts, asker).await
}

/// Puts a question to the user and sends the answer. An interrupt stops the turn instead, and gives true.
async fn ask_and_answer(
    id: AskId,
    request: &ApprovalRequest,
    commands: &mpsc::Sender<Command>,
    interrupts: &mut Interrupts,
    asker: &mut Asker<impl AsyncBufRead + Unpin>,
) -> bool {
    let (command, interrupted) = select! {
        biased;
        () = interrupts.next() => {
            say!();
            (Command::Stop, true)
        }
        answer = asker.ask(request) => (Command::Answer(id, answer), false),
    };
    let _ = commands.send(command).await;
    interrupted
}

/// Print the turn's events until `TurnEnd`, `first` before the rest. `None` when the agent is gone.
async fn wait_turn(
    options: &Options,
    commands: &mpsc::Sender<Command>,
    mut first: Option<Event>,
    events: &mut mpsc::Receiver<Event>,
    interrupts: &mut Interrupts,
    asker: &mut Asker<impl AsyncBufRead + Unpin>,
    screen: &mut Screen<impl AsyncWrite + Unpin>,
) -> Option<TurnDone> {
    let mut wrote = false;
    let mut failure = None;
    let mut used = UsageDelta::default();
    let mut interrupted = false;
    // The question showed the change already.
    let mut change_shown = false;
    let (mut started, mut ended) = (0, 0);
    screen.live.say(WORKING.to_owned());

    loop {
        let event = select! {
            biased;
            // The guard keeps a second Ctrl-C from sending a second stop.
            () = interrupts.next(), if !interrupted => {
                let _ = commands.send(Command::Stop).await;
                interrupted = true;
                continue;
            }
            event = async {
                match first.take() {
                    None => events.recv().await,
                    first => first,
                }
            } => event?,
            () = sleep(TICK), if screen.live.is_on => {
                screen.tick();
                continue;
            }
        };
        if event.scope != Scope::Session {
            // After a stop the session ends, and that closes its question.
            if !interrupted && matches!(event.kind, EventKind::Approval(..)) {
                screen.begin(Part::Work).await;
                interrupted = from_subagent(event, commands, interrupts, asker).await;
            }
            continue;
        }
        match event.kind {
            EventKind::Text(delta) => {
                // After a stop the reader of stdout can be the one that hangs.
                if !interrupted && !screen.answer(&delta, interrupts.next()).await {
                    let _ = commands.send(Command::Stop).await;
                    interrupted = true;
                }
                wrote = true;
            }
            EventKind::Usage(step) => {
                // The model has spoken again, so the calls before that are a step.
                screen.show_step().await;
                used.add(step.counts);
            }
            EventKind::ToolStart(run) => screen.runs(&run).await,
            EventKind::Tool(tool) => {
                screen.ran(&tool, change_shown).await;
                change_shown = false;
            }
            EventKind::Todo(items) => screen.live.set_plan(&items),
            // After a stop the agent has closed the question already.
            EventKind::Approval(..) if interrupted => {}
            // It was on its way when the user allowed the same call for a subagent.
            EventKind::Approval(id, request) if asker.allowed.covers(&request) => {
                let _ = commands.send(Command::Answer(id, Answer::Yes)).await;
            }
            EventKind::Approval(id, request) => {
                screen.begin(Part::Work).await;
                change_shown = request.change.is_some();
                interrupted = ask_and_answer(id, &request, commands, interrupts, asker).await;
            }
            EventKind::Failed(f) => failure = Some(f),
            EventKind::TurnEnd { status, took, cut } => {
                // With a painter the next part starts a new line by itself.
                if wrote && screen.painter.is_none() {
                    if interrupted {
                        say!();
                    } else {
                        let stop = interrupts.next();
                        interrupted = !write_unless(stop, &mut screen.out, "\n").await;
                    }
                }
                screen.begin(Part::Footer).await;
                let used = options.usage.then_some(used);
                let code = match status {
                    Status::Error => RED,
                    _ => GREY,
                };
                let time = screen.hours.time(&ZonedDateTime::now());
                let line = footer(status, took, cut, failure.as_deref(), used, &time);
                say!("{}", paint(code, &line));
                ring(screen.bells.ends_turn(took));
                return Some(TurnDone {
                    failed: status == Status::Error,
                    interrupted,
                    started,
                    ended,
                });
            }
            other => {
                started += usize::from(matches!(other, EventKind::SubagentStart { .. }));
                ended += usize::from(matches!(other, EventKind::SubagentEnd(_)));
                if let Some(text) = notice(&other) {
                    screen.begin(Part::Work).await;
                    say!("{}", paint(GREY, &text));
                }
            }
        }
    }
}

/// What an event tells the user by itself, for the events that only need to be shown.
pub(crate) fn notice(kind: &EventKind) -> Option<String> {
    Some(match kind {
        EventKind::Retrying {
            attempt,
            after,
            reason,
        } => format!(
            "  retrying · attempt {attempt} failed ({reason:?}), next in {}s",
            after.as_secs()
        ),
        EventKind::ShellEnd { id, how } => format!("  {id} in the background · {how}"),
        EventKind::SubagentStart { id, name } => format!("  subagent {id} started · {name}"),
        EventKind::SubagentEnd(done) => {
            let line = format!(
                "  subagent {} · {}\n{}",
                done.id,
                done.how,
                indented(&done.reply)
            );
            line.trim_end().to_owned()
        }
        EventKind::CondenseStart => "  condensing older turns…".to_owned(),
        EventKind::CondenseEnd => "  condensed older turns".to_owned(),
        EventKind::NotSaved(why) => {
            format!("  not saved, so it counts until you quit · {why}")
        }
        _ => return None,
    })
}

/// Writes `text`, or gives up and returns false when `stop` comes first. A pipe that nobody reads can hold a write
/// for ever. A closed stdout (`| head`) must not end the turn, so write errors are dropped.
async fn write_unless(
    stop: impl Future<Output = ()>,
    out: &mut (impl AsyncWrite + Unpin),
    text: &str,
) -> bool {
    select! {
        biased;
        () = stop => false,
        _ = async {
            out.write_all(text.as_bytes()).await?;
            out.flush().await
        } => true,
    }
}

/// What a call wants, and the lines it would change.
fn question(request: &ApprovalRequest) -> String {
    let ApprovalRequest {
        tool,
        target,
        why,
        change,
        always: _,
    } = request;
    let ask = words(tool).map_or(&**tool, |words| words.ask);
    let counts = change.as_ref().map(counts).unwrap_or_default();
    let lines = asked_lines(request);
    if target.contains('\n') {
        // Each line gets a mark, so a line of the command cannot pose as one of ours.
        let target: String = target
            .split_inclusive('\n')
            .flat_map(|line| ["    | ", line])
            .collect();
        return format!("  {ask}{counts} · {why}\n{target}\n{lines}");
    }
    format!("  {ask} {target}{counts} · {why}\n{lines}")
}

/// The lines a call would change, all that there are. It says when some are missing.
fn asked_lines(request: &ApprovalRequest) -> String {
    let Some(change) = &request.change else {
        return String::new();
    };
    let lines = indented(&change.lines);
    match change.left {
        0 => lines,
        left => format!("{lines}       … {left} more lines that lazyrig does not show\n"),
    }
}

/// The stderr line of a tool call.
fn tool_line(tool: &ToolDone) -> String {
    let done = words(&tool.name).map_or(&*tool.name, |words| words.after(tool.end));
    let (place, problem) = (place(tool.end), problem(tool.end));
    format!(
        "  {}{place}{}{problem} · {}",
        format!("{done} {}", tool.label).trim_end(),
        tool.change.as_ref().map(counts).unwrap_or_default(),
        span(tool.took)
    )
}

/// How many lines a change adds and removes.
fn counts(change: &FileChange) -> String {
    format!(" · +{} -{}", change.added, change.removed)
}

/// Each line four columns in, under its tool line.
fn indented(lines: &str) -> String {
    let lines = lines.split_inclusive('\n');
    lines.flat_map(|line| ["    ", line]).collect()
}

/// The stderr line that closes a turn.
fn footer(
    status: Status,
    took: Duration,
    cut: Option<Cut>,
    failure: Option<&Failure>,
    used: Option<UsageDelta>,
    time: &str,
) -> String {
    let took = span(took);
    let tokens = used.map(tokens).unwrap_or_default();
    match status {
        Status::Closed => match cut {
            Some(cut) => format!("* Done in {took} · {}{tokens} · {time}", cut.mark()),
            None => format!("* Done in {took}{tokens} · {time}"),
        },
        Status::Cancelled => format!("* Stopped after {took}{tokens} · {time}"),
        Status::Error => format!(
            "* Failed after {took} · {}{tokens} · {time}",
            reason(failure)
        ),
        Status::Active | Status::Idle => format!("* Ended after {took}{tokens} · {time}"),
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
pub(crate) fn reason(failure: Option<&Failure>) -> Cow<'_, str> {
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
    use lazyrig_core::event::SubagentDone;

    use super::*;

    #[test]
    fn the_cursor_of_the_terminal_comes_back() {
        for (cursor, blinks, code) in [
            (Cursor::Block, false, 2),
            (Cursor::Underline, false, 4),
            (Cursor::Bar, false, 6),
            (Cursor::Bar, true, 5),
        ] {
            let mut terminal = Vec::new();
            drop(CursorShape::set(&mut terminal, cursor, blinks));
            let want = format!("\x1b[{code} q\x1b[0 q");
            assert_eq!(String::from_utf8(terminal).unwrap(), want);
        }
    }

    #[tokio::test]
    async fn a_session_ends_when_nobody_reads_its_answer() {
        let (stuck, _reader) = tokio::io::duplex(1);
        let mut screen = Screen {
            painter: Some(Painter::new(true)),
            ..Screen::exact(stuck)
        };
        assert!(!screen.answer("**long", tokio::task::yield_now()).await);
        let end = tokio::time::timeout(Duration::from_secs(5), screen.end());
        end.await.expect("no write waits for the reader");
    }

    /// The same answer, with a tool call in it, on `screen`.
    async fn answered(mut screen: Screen<Vec<u8>>) -> String {
        for piece in ["\n\n**a", "**\x07"] {
            assert!(screen.answer(piece, std::future::pending()).await);
        }
        screen.begin(Part::Work).await;
        assert!(screen.answer("\n\nb\n", std::future::pending()).await);
        screen.begin(Part::Footer).await;
        String::from_utf8(screen.out).unwrap()
    }

    #[tokio::test]
    async fn a_pipe_gets_the_exact_text_and_a_terminal_a_clean_one() {
        let exact = answered(Screen::exact(Vec::new())).await;
        assert_eq!(exact, "\n\n**a**\x07\n\nb\n");
        let shown = Screen {
            painter: Some(Painter::new(true)),
            ..Screen::exact(Vec::new())
        };
        assert_eq!(answered(shown).await, "\x1b[1ma\x1b[22m\nb\n");

        // Nothing of an answer gets lost, whatever its pieces are and however the session ends.
        for (pieces, want) in [
            (&["-", "3"][..], "-3\n"),
            (&["-"], "-\n"),
            (&["``", "`rs\nx", "\n```"], "\x1b[36mx\x1b[39m\n"),
            (&["**a"], "\x1b[1ma\x1b[22m\n"),
            (&["\n", "\n"], ""),
        ] {
            let mut screen = Screen {
                painter: Some(Painter::new(true)),
                last: Part::Prompt,
                ..Screen::exact(Vec::new())
            };
            for piece in pieces {
                assert!(screen.answer(piece, std::future::pending()).await);
            }
            screen.end().await;
            assert_eq!(String::from_utf8(screen.out).unwrap(), want, "{pieces:?}");
        }
    }

    /// The commands of one turn that asks one question, with `input` after the user line.
    async fn commands_after(
        input: &str,
        answers: Answers,
        yes: bool,
        always: bool,
    ) -> Vec<Command> {
        let (commands, mut sent) = mpsc::channel(8);
        let (events_tx, events) = mpsc::channel(8);
        let request = ApprovalRequest {
            tool: "read_file".into(),
            target: ".env".into(),
            why: "secret".into(),
            change: None,
            always: always.then(|| "./.env".into()),
        };
        let took = Duration::ZERO;
        for kind in [
            EventKind::Approval(AskId(1), Box::new(request)),
            EventKind::TurnEnd {
                status: Status::Closed,
                took,
                cut: None,
            },
        ] {
            let scope = Scope::Session;
            events_tx.send(Event { scope, kind }).await.unwrap();
        }
        // No more events, so the session ends when a second turn waits for one.
        drop(events_tx);
        let options = Options {
            header: String::new(),
            usage: false,
            yes,
        };
        let input = format!("hi\n{input}");
        run_on(
            &options,
            commands,
            events,
            input.as_bytes(),
            answers,
            Vec::new(),
        )
        .await;

        let mut got = Vec::new();
        while let Some(command) = sent.recv().await {
            got.push(command);
        }
        got
    }

    #[tokio::test]
    async fn a_stop_ends_a_write_that_nobody_reads() {
        let (mut stuck, _reader) = tokio::io::duplex(1);
        assert!(write_unless(std::future::pending(), &mut stuck, "a").await);
        let stop = tokio::task::yield_now();
        assert!(!write_unless(stop, &mut stuck, "bc").await);
    }

    #[tokio::test]
    async fn only_a_typed_yes_allows_a_call() {
        use Answer::{Always, No, Yes};

        for (input, offered, want) in [
            ("y\n", true, Yes),
            (" YES \n", true, Yes),
            ("\n", true, No),
            ("n\n", true, No),
            ("yep\n", true, No),
            ("", true, No),
            ("a\n", true, Always),
            ("Always\n", true, Always),
            ("always\n", false, No),
        ] {
            let got = commands_after(input, Answers::Input, false, offered).await;
            let [Command::Send { .. }, Command::Answer(AskId(1), answer)] = &got[..] else {
                panic!("{input:?}: {got:?}");
            };
            assert_eq!(*answer, want, "{input:?}");
        }
    }

    #[tokio::test]
    async fn the_end_of_input_waits_for_a_subagent_and_shows_only_its_questions() {
        let (commands, mut sent) = mpsc::channel(8);
        let (events_tx, events) = mpsc::channel(16);
        let id = "sa000001".parse().unwrap();
        let (session, subagent) = (Scope::Session, Scope::Subagent(id));
        let end = |status| EventKind::TurnEnd {
            status,
            took: Duration::ZERO,
            cut: None,
        };
        let request = ApprovalRequest {
            tool: "shell".into(),
            target: "make".into(),
            why: "risky".into(),
            change: None,
            always: None,
        };
        let done = SubagentDone {
            id,
            how: "done".into(),
            reply: "found it".into(),
        };
        let name = "look".into();
        for (scope, kind) in [
            (session, EventKind::SubagentStart { id, name }),
            // Neither its text nor the end of its turn is one of the session.
            (subagent, EventKind::Text("its own words".into())),
            (session, end(Status::Closed)),
            (subagent, EventKind::Approval(AskId(1), Box::new(request))),
            (subagent, end(Status::Error)),
            (session, EventKind::SubagentEnd(Box::new(done))),
            (session, EventKind::Text("it found it".into())),
            (session, end(Status::Closed)),
        ] {
            events_tx.send(Event { scope, kind }).await.unwrap();
        }
        let options = Options {
            header: String::new(),
            usage: false,
            yes: true,
        };
        let mut out = Vec::new();
        let nobody = Answers::Terminal(|| Err(io::ErrorKind::NotFound.into()));
        let run = run_on(&options, commands, events, &b"hi\n"[..], nobody, &mut out);
        let end = tokio::time::timeout(Duration::from_secs(5), run).await;

        assert!(!end.expect("the session ends").last_failed);
        assert_eq!(out, b"it found it\n");
        assert!(matches!(sent.recv().await, Some(Command::Send { .. })));
        let answer = sent.recv().await;
        assert!(matches!(
            answer,
            Some(Command::Answer(AskId(1), Answer::Yes))
        ));
        assert!(sent.recv().await.is_none());
    }

    #[tokio::test]
    async fn a_pipe_never_answers_but_a_terminal_or_the_flag_does() {
        let nobody = || Err(io::ErrorKind::NotFound.into());
        let user = || -> io::Result<Terminal> { Ok(Box::new(&b"always\n"[..])) };
        for (open, yes, want) in [
            (
                nobody as fn() -> io::Result<Terminal>,
                false,
                Answer::Unattended,
            ),
            (user, false, Answer::Always),
            // Nothing is remembered that nobody chose.
            (user, true, Answer::Yes),
        ] {
            let got = commands_after("n\n", Answers::Terminal(open), yes, true).await;
            let [
                Command::Send { .. },
                Command::Answer(AskId(1), answer),
                Command::Send { text },
            ] = &got[..]
            else {
                panic!("{got:?}");
            };
            assert_eq!((*answer, text.as_str()), (want, "n"));
        }
    }

    /// Runs `input` and gives every command it leads to, each question answered with a no.
    async fn commands_of(input: &str) -> Vec<String> {
        let (commands, mut sent) = mpsc::channel(8);
        let (_events, events) = mpsc::channel(8);
        let options = Options {
            header: String::new(),
            usage: false,
            yes: false,
        };
        let mut out = Vec::new();
        let input = input.as_bytes();
        let session = run_on(&options, commands, events, input, Answers::Input, &mut out);
        let control = async {
            let mut got = Vec::new();
            while let Some(command) = sent.recv().await {
                got.push(format!("{command:?}"));
            }
            got
        };
        let (end, got) = tokio::join!(session, control);
        assert!(!end.interrupted && !end.last_failed);
        assert!(out.is_empty());
        got
    }

    #[tokio::test]
    async fn commands_ask_the_binary_and_never_reach_the_model() {
        // Nobody answers the question, so the session ends there.
        for (line, want) in [
            ("/sessions", "Ask(Sessions("),
            ("/resume", "Ask(Sessions("),
            ("/resume abc", "Open(Some(\"abc\"), "),
            ("/clear", "Open(None, "),
            ("/rename a  b", "Ask(Rename(\"a  b\", "),
            ("/usage", "Ask(Usage(Session, "),
            ("/usage project", "Ask(Usage(Project, "),
            ("/tasks", "Ask(Tasks("),
            ("/stop", "Ask(Tasks("),
            ("/stop t0000001", "Ask(StopTask(\"t0000001\", "),
            ("/model", "Ask(Model("),
            ("/model p/m", "Ask(SetModel(\"p/m\", None, "),
            ("/model p/m high", "Ask(SetModel(\"p/m\", Some(High), "),
            ("/skills", "Ask(Skills("),
            ("/mcp", "Ask(Mcp("),
            ("/tdd fix it", "Ask(LoadSkill(\"tdd\", "),
            ("/config", "Ask(Config("),
            ("/config limits", "Ask(Config("),
        ] {
            let got = commands_of(&format!("{line}\nnever sent\n")).await;
            assert_eq!(got.len(), 1, "{line}: {got:?}");
            assert!(got[0].starts_with(want), "{line}: {got:?}");
        }
        // These need no answer, and a wrong argument sends nothing.
        let local =
            "/help\n\n/rename\n/usage all\n/model p/m hi\n/model p/m high x\n/exit\nnever sent\n";
        assert!(commands_of(local).await.is_empty());
    }

    #[test]
    fn a_question_shows_the_change_or_the_command_whole() {
        let change = Some(FileChange {
            added: 1,
            removed: 2,
            lines: "   1 + a\n".into(),
            left: 0,
        });
        let request = ApprovalRequest {
            tool: "write_file".into(),
            target: "\".env\"".into(),
            why: "secret".into(),
            change: change.clone(),
            always: None,
        };
        assert_eq!(
            question(&request),
            "  Write \".env\" · +1 -2 · secret\n       1 + a\n"
        );
        let command = ApprovalRequest {
            tool: "shell".into(),
            target: "make\n  allow? [y/N] y".into(),
            why: "risky".into(),
            change: None,
            always: None,
        };
        assert_eq!(
            question(&command),
            "  Run · risky\n    | make\n    |   allow? [y/N] y\n"
        );
        let done = ToolDone {
            name: "write_file".into(),
            label: ".env".into(),
            end: CallEnd::Done,
            took: Duration::ZERO,
            change,
        };
        assert_eq!(tool_line(&done), "  Wrote .env · +1 -2 · 0.0s");
    }

    #[test]
    fn a_footer_tells_time_reason_and_tokens() {
        let took = Duration::from_millis(3240);
        let mut used = UsageDelta {
            input: 24,
            output: 7,
            ..UsageDelta::default()
        };
        assert_eq!(
            footer(Status::Closed, took, None, None, None, "10:42 AM"),
            "* Done in 3.2s · 10:42 AM"
        );
        assert_eq!(
            footer(
                Status::Closed,
                took,
                Some(Cut::StepLimit),
                None,
                Some(used),
                "10:42 AM"
            ),
            "* Done in 3.2s · [step limit reached] · 24 in, 7 out · 10:42 AM"
        );
        used.cache_read = 5;
        let failure = Failure::Truncated { bytes: 1 };
        assert_eq!(
            footer(
                Status::Error,
                Duration::from_secs(125),
                None,
                Some(&failure),
                Some(used),
                "10:42 AM"
            ),
            "* Failed after 2m 05s · stream cut · 24 in, 7 out, 5 cached · 10:42 AM"
        );
    }
}
