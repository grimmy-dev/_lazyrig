//! The full-screen chat. [`Model`] holds all it shows, [`view`] paints it, and [`run`] feeds it keys and events.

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
use lazyrig_core::event::Event;
use ratatui::{Terminal, backend::CrosstermBackend};
use tokio::{
    select,
    sync::{mpsc, oneshot},
    time::sleep_until,
};

use crate::{
    clock::Hours,
    plain::{Cursor, CursorShape, Interrupts},
    protocol::{Ask, Command, ModelInfo},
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
        change_max,
        header,
        ..
    } = options;
    let mut model = Model::new(folder, hours, change_max, header);
    for warning in &options.warnings {
        model.warn(warning);
    }
    let mut info = ask_model(&commands);
    let mut job: Option<Job> = None;
    let mut next_frame = Instant::now();
    let mut is_old = true;

    loop {
        let now = now();
        if is_old && now.at >= next_frame {
            model.pass(now.at);
            screen.draw(&mut model, &theme, &now)?;
            (is_old, next_frame) = (false, now.at + FRAME);
        }
        let wake = if is_old {
            next_frame
        } else {
            let minute = MINUTE - u64::from(now.local.second().unsigned_abs().min(59));
            let minute = now.at + Duration::from_secs(minute);
            model
                .next_change(now.at)
                .map_or(minute, |at| at.min(minute))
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
                let now = self::now();
                model.event(event, &now);
                for _ in 1..EVENTS_MAX {
                    let Ok(event) = events.try_recv() else { break };
                    model.event(event, &now);
                }
                Effect::None
            }
            (typed, mut outcome) = run_job(&mut job) => {
                job = None;
                if let Outcome::Opened(opened) = &mut outcome {
                    // Nothing of the session before may show up in this one.
                    let (_, closed) = mpsc::channel(1);
                    events = std::mem::replace(&mut opened.events, closed);
                }
                // It can have another model now.
                info = ask_model(&commands);
                model.ran(&typed, outcome, &self::now())
            }
            answer = wait_for(&mut info) => {
                info = None;
                model.info = answer.or(model.info.take());
                Effect::None
            }
            () = sleep_until(wake.into()) => Effect::None,
        };
        is_old = true;
        match effect {
            Effect::None => {}
            Effect::Send(command) => {
                // A full queue means that nobody reads it any more.
                if commands.try_send(command).is_err() {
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

/// The answer to come about the model.
type Info = oneshot::Receiver<Result<ModelInfo, Box<str>>>;

fn ask_model(commands: &mpsc::Sender<Command>) -> Option<Info> {
    let (reply, info) = oneshot::channel();
    let asked = commands.try_send(Command::Ask(Ask::Model(reply)));
    asked.is_ok().then_some(info)
}

/// Waits for the answer. Never ends when nothing was asked.
async fn wait_for(info: &mut Option<Info>) -> Option<ModelInfo> {
    match info {
        Some(info) => info.await.ok()?.ok(),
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
