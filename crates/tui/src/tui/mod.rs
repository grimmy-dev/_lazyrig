//! The full-screen chat. [`Model`] holds all it shows, [`view`] paints it, and [`run`] feeds it keys and events.

mod background;
mod change;
mod input;
mod model;
mod talk;
mod text;
mod theme;
mod view;

use std::{
    future::{pending, poll_fn},
    io::{self, Stdout, stdout},
    mem,
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use crossterm::{
    cursor::Show,
    event::{
        DisableBracketedPaste, EnableBracketedPaste, Event as Typed, EventStream, KeyCode,
        KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags,
        PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    style::Print,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use futures_core::Stream;
use jiff::ZonedDateTime;
use lazyrig_core::{event::Event, id::ToolId, prompt::Running};
use ratatui::{Terminal, backend::CrosstermBackend};
use tokio::{
    select,
    sync::{mpsc, oneshot},
    time::sleep_until,
};

use crate::{
    bells::{BELL, Bells},
    clock::Hours,
    plain::{Cursor, CursorShape, Interrupts},
    protocol::{Ask, Background, Branch, Command, ModelInfo, Reply},
    slash::{self, Outcome},
};
use model::{Edit, Effect, Model, Now, Press};
use theme::{Depth, PRIMARY, Theme};

/// Shortest time between two drawings.
const FRAME: Duration = Duration::from_millis(16);
/// Most events between two looks at the keys.
const EVENTS_MAX: usize = 256;
/// The clock has no seconds.
const MINUTE: u64 = 60;

/// What a full-screen session starts with.
#[derive(Debug)]
pub struct Options {
    /// The line that says what runs.
    pub header: String,
    /// What the user has to know before the first message.
    pub warnings: Vec<String>,
    /// The name of the project folder.
    pub folder: String,
    /// How the clock counts.
    pub hours: Hours,
    /// The shape of the cursor.
    pub cursor: Cursor,
    /// Let the cursor blink.
    pub blinks: bool,
    /// When the terminal rings.
    pub bells: Bells,
    /// Give work that is done a green dot.
    pub is_done_green: bool,
    /// Most lines of a change that show.
    pub change_max: usize,
}

/// How a full-screen session ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End {
    /// The user wanted it.
    Quit,
    /// A signal asked for it, or the terminal is gone.
    Interrupted,
}

/// The screen is the one of lazyrig now.
static IS_ON: AtomicBool = AtomicBool::new(false);

/// Whether a session has the whole screen. Then nobody else may write on it.
pub fn is_on() -> bool {
    IS_ON.load(Ordering::Relaxed)
}

/// Shows a session until the user quits. The terminal is as before when this returns, also after a panic.
///
/// # Errors
/// Fails when the terminal cannot be used.
pub async fn run(
    options: Options,
    commands: mpsc::Sender<Command>,
    mut events: mpsc::Receiver<Event>,
) -> io::Result<End> {
    // Before the screen changes: from then on a signal must give it back.
    let mut interrupts = Interrupts::new();
    let depth = Depth::of_terminal();
    let theme = Theme::new(depth, options.is_done_green);
    let mut screen = Screen::enter(&options, depth)?;
    let mut keys = EventStream::new();

    let Options {
        folder,
        hours,
        bells,
        change_max,
        header,
        ..
    } = options;
    let mut model = Model::new(folder, hours, bells, change_max, header);
    for warning in &options.warnings {
        model.warn(warning);
    }
    let mut asked = Asked {
        model: ask(&commands, Ask::Model),
        ..Asked::default()
    };
    let mut job: Option<Job> = None;
    let mut next_frame = Instant::now();
    let mut is_old = true;

    loop {
        let now = now();
        asked.ask_for(&mut model, now.at, &commands);
        if is_old && now.at >= next_frame {
            model.pass(now.at);
            screen.draw(&mut model, &theme, &now)?;
            (is_old, next_frame) = (false, now.at + FRAME);
        }
        let wake = if is_old {
            next_frame
        } else {
            next_change(&model, &now)
        };

        let effect = select! {
            biased;
            () = interrupts.next() => return Ok(End::Interrupted),
            typed = poll_fn(|cx| Pin::new(&mut keys).poll_next(cx)) => match typed {
                Some(Ok(typed)) => press(typed).map_or(Effect::None, |key| model.press(key, &self::now())),
                // The terminal is gone.
                Some(Err(_)) | None => return Ok(End::Interrupted),
            },
            event = events.recv() => {
                // The agent is gone.
                let Some(event) = event else { return Ok(End::Quit) };
                Effect::Send(take(event, &mut events, &mut model))
            }
            (typed, mut outcome) = run_job(&mut job) => {
                job = None;
                let is_other = matches!(outcome, Outcome::Opened(_));
                if let Outcome::Opened(opened) = &mut outcome {
                    // Nothing of the session before may show up in this one.
                    let (_, closed) = mpsc::channel(1);
                    events = mem::replace(&mut opened.events, closed);
                }
                // It can have another model now.
                if is_other {
                    // What was asked about the session before says nothing about this one.
                    asked = Asked {
                        tasks: asked.tasks.take(),
                        ..Asked::default()
                    };
                }
                asked.model = ask(&commands, Ask::Model);
                model.ran(&typed, outcome, &self::now())
            }
            told = asked.next() => take_told(told, &mut model),
            () = sleep_until(wake.into()) => Effect::None,
        };
        is_old = true;
        if mem::take(&mut model.rings) {
            execute!(stdout(), Print(BELL))?;
        }
        match effect {
            Effect::None => {}
            Effect::Send(all) => {
                for command in all {
                    // A full queue means that nobody reads it any more.
                    if commands.try_send(command).is_err() {
                        return Ok(End::Quit);
                    }
                }
            }
            Effect::AskToQuit => {
                asked.tasks = ask(&commands, Ask::Tasks);
                if asked.tasks.is_none() {
                    return Ok(End::Quit);
                }
            }
            Effect::Run(typed) => {
                let commands = commands.clone();
                job = Some(Box::pin(async move {
                    let outcome = slash::read(&typed, &commands).await;
                    (typed, outcome)
                }));
            }
            Effect::Quit => return Ok(End::Quit),
        }
    }
}

/// Gives the model `first` and all events that wait behind it, so a flood of them is drawn once.
fn take(first: Event, events: &mut mpsc::Receiver<Event>, model: &mut Model) -> Vec<Command> {
    let now = now();
    let mut answers: Vec<_> = model.event(first, &now).into_iter().collect();
    for _ in 1..EVENTS_MAX {
        let Ok(event) = events.try_recv() else { break };
        answers.extend(model.event(event, &now));
    }
    answers
}

/// When the screen changes by itself the next time: at the latest with the next minute of the clock.
fn next_change(model: &Model, now: &Now) -> Instant {
    let minute = MINUTE - u64::from(now.local.second().unsigned_abs().min(59));
    let minute = now.at + Duration::from_secs(minute);
    model
        .next_change(now.at)
        .map_or(minute, |at| at.min(minute))
}

fn now() -> Now {
    Now {
        at: Instant::now(),
        local: ZonedDateTime::now(),
    }
}

/// A command of the user that runs, with what was typed.
type Job = Pin<Box<dyn Future<Output = (String, Outcome)> + Send>>;

/// Goes on with the job. Never ends with none.
async fn run_job(job: &mut Option<Job>) -> (String, Outcome) {
    match job {
        Some(job) => job.await,
        None => pending().await,
    }
}

/// An answer of the binary that is to come.
type Coming<T> = oneshot::Receiver<Result<T, Box<str>>>;

/// Asks the binary. `None` when it is gone.
fn ask<T>(
    commands: &mpsc::Sender<Command>,
    question: impl FnOnce(Reply<T>) -> Ask,
) -> Option<Coming<T>> {
    let (reply, answer) = oneshot::channel();
    let asked = commands.try_send(Command::Ask(question(reply)));
    asked.is_ok().then_some(answer)
}

/// What the binary was asked and has not answered yet. Each thing is asked once at a time.
#[derive(Default)]
struct Asked {
    model: Option<Coming<ModelInfo>>,
    tasks: Option<Coming<Vec<Running>>>,
    background: Option<Coming<Background>>,
    output: Option<(ToolId, Coming<Option<String>>)>,
    branch: Option<Coming<Option<Branch>>>,
}

/// An answer that came. `None` in it means that there is none.
enum Told {
    Model(Option<ModelInfo>),
    Tasks(Option<Vec<Running>>),
    Background(Option<Background>),
    Output(ToolId, Result<Option<String>, Box<str>>),
    Branch(Option<Branch>),
}

impl Asked {
    /// Asks for what the screen needs now.
    fn ask_for(&mut self, model: &mut Model, now: Instant, commands: &mpsc::Sender<Command>) {
        if self.background.is_none() && model.jobs.wants_a_look(now) {
            self.background = ask(commands, Ask::Background);
            // One that is slow to read is waited for, not asked again.
            let is_asked = |id| self.output.as_ref().is_some_and(|(asked, _)| *asked == id);
            if let Some(id) = model.jobs.wants_output().filter(|id| !is_asked(*id)) {
                let end = ask(commands, |reply| Ask::OutputEnd(id, reply));
                self.output = end.map(|end| (id, end));
            }
        }
        if self.branch.is_none() && mem::take(&mut model.wants_branch) {
            self.branch = ask(commands, Ask::Branch);
        }
    }

    /// The next answer. Dropping it loses nothing.
    async fn next(&mut self) -> Told {
        select! {
            told = wait_for(&mut self.model) => {
                self.model = None;
                Told::Model(told)
            }
            told = wait_for(&mut self.tasks) => {
                self.tasks = None;
                Told::Tasks(told)
            }
            told = wait_for(&mut self.background) => {
                self.background = None;
                Told::Background(told)
            }
            (id, told) = wait_for_output(&mut self.output) => {
                self.output = None;
                Told::Output(id, told)
            }
            told = wait_for(&mut self.branch) => {
                self.branch = None;
                Told::Branch(told.flatten())
            }
        }
    }
}

/// Puts an answer on the screen.
fn take_told(told: Told, model: &mut Model) -> Effect {
    match told {
        Told::Model(info) => model.info = info.or(model.info.take()),
        Told::Tasks(running) => return model.close(running.unwrap_or_default(), &now()),
        Told::Background(Some(background)) => model.set_background(background, &now()),
        // The binary is gone, and the end of its events says so.
        Told::Background(None) => {}
        Told::Output(id, text) => model.jobs.set_output(id, text),
        Told::Branch(branch) => model.branch = branch,
    }
    Effect::None
}

async fn wait_for_output(
    output: &mut Option<(ToolId, Coming<Option<String>>)>,
) -> (ToolId, Result<Option<String>, Box<str>>) {
    match output {
        Some((id, end)) => (*id, end.await.unwrap_or(Ok(None))),
        None => pending().await,
    }
}

/// Waits for the answer. Never ends when nothing was asked.
async fn wait_for<T>(answer: &mut Option<Coming<T>>) -> Option<T> {
    match answer {
        Some(answer) => answer.await.ok()?.ok(),
        None => pending().await,
    }
}

/// What a key means. The one place that names keys.
fn press(typed: Typed) -> Option<Press> {
    let KeyEvent {
        code,
        modifiers,
        kind,
        ..
    } = match typed {
        Typed::Paste(text) => return Some(Press::Paste(text)),
        Typed::Key(key) => key,
        _ => return None,
    };
    if kind == KeyEventKind::Release {
        return None;
    }
    let ctrl = modifiers.contains(KeyModifiers::CONTROL);
    let alt = modifiers.contains(KeyModifiers::ALT);
    let shift = modifiers.contains(KeyModifiers::SHIFT);
    Some(match code {
        KeyCode::Char('c') if ctrl => Press::Interrupt,
        KeyCode::Char('j') if ctrl => Press::NewLine,
        KeyCode::Char('u') if ctrl => Press::PageUp,
        KeyCode::Char('d') if ctrl => Press::PageDown,
        KeyCode::Char('w') if ctrl => Press::Edit(Edit::DeleteWord),
        KeyCode::Char('a') if ctrl => Press::Edit(Edit::Home),
        KeyCode::Char('e') if ctrl => Press::Edit(Edit::End),
        KeyCode::Char(c) if !ctrl && !alt => Press::Char(c),
        KeyCode::Tab => Press::Char('\t'),
        KeyCode::Enter if shift => Press::NewLine,
        KeyCode::Enter if !ctrl && !alt => Press::Enter,
        KeyCode::Esc => Press::Escape,
        KeyCode::PageUp => Press::PageUp,
        KeyCode::PageDown => Press::PageDown,
        KeyCode::End if ctrl => Press::ToEnd,
        KeyCode::Home => Press::Edit(Edit::Home),
        KeyCode::End => Press::Edit(Edit::End),
        KeyCode::Left if ctrl || alt => Press::Edit(Edit::WordLeft),
        KeyCode::Right if ctrl || alt => Press::Edit(Edit::WordRight),
        KeyCode::Left => Press::Edit(Edit::Left),
        KeyCode::Right => Press::Edit(Edit::Right),
        KeyCode::Up => Press::Edit(Edit::Up),
        KeyCode::Down => Press::Edit(Edit::Down),
        KeyCode::Backspace if ctrl || alt => Press::Edit(Edit::DeleteWord),
        KeyCode::Backspace => Press::Edit(Edit::Backspace),
        KeyCode::Delete => Press::Edit(Edit::Delete),
        _ => return None,
    })
}

/// The terminal while lazyrig has it. It is given back when this drops, so also after a panic.
struct Screen {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    _shape: CursorShape<Stdout>,
    _own: Own,
}

impl Screen {
    fn enter(options: &Options, depth: Depth) -> io::Result<Self> {
        enable_raw_mode()?;
        IS_ON.store(true, Ordering::Relaxed);
        // From here on each way out gives the terminal back.
        let own = Own;
        execute!(
            stdout(),
            EnterAlternateScreen,
            EnableBracketedPaste,
            // Tells shift-enter from enter. A terminal that does not know it does nothing.
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES),
        )?;
        if depth != Depth::None {
            execute!(stdout(), Print(format_args!("\x1b]12;#{PRIMARY:06x}\x07")))?;
        }
        Ok(Self {
            terminal: Terminal::new(CrosstermBackend::new(stdout()))?,
            _shape: CursorShape::set(stdout(), options.cursor, options.blinks),
            _own: own,
        })
    }

    fn draw(&mut self, model: &mut Model, theme: &Theme, now: &Now) -> io::Result<()> {
        self.terminal.draw(|frame| {
            if let Some(cursor) = view::draw(frame.buffer_mut(), model, theme, now) {
                frame.set_cursor_position(cursor);
            }
        })?;
        Ok(())
    }
}

/// Gives the terminal back when it drops.
struct Own;

impl Drop for Own {
    fn drop(&mut self) {
        let _ = execute!(
            stdout(),
            // The color of the cursor.
            Print("\x1b]112\x07"),
            PopKeyboardEnhancementFlags,
            DisableBracketedPaste,
            LeaveAlternateScreen,
            Show,
        );
        let _ = disable_raw_mode();
        IS_ON.store(false, Ordering::Relaxed);
    }
}
