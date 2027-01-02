//! What a tool does, in words, and the one line that says what runs now. That line changes in place and leaves
//! nothing behind.

use std::{
    io::Write,
    time::{Duration, Instant},
};

use lazyrig_core::ledger::TodoItem;

/// Shown while the model thinks.
pub(crate) const WORKING: &str = "Working";
/// Time between two pictures.
pub(crate) const TICK: Duration = Duration::from_millis(120);
pub(crate) const PICTURES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

/// What a tool does: as a question, while it runs and when it is done. `None` for one with no word of its own, such
/// as a tool that only keeps the plan.
pub(crate) fn words(tool: &str) -> Option<[&'static str; 3]> {
    Some(match tool {
        "shell" => ["Run", "Running", "Ran"],
        "read_file" => ["Read", "Reading", "Read"],
        "list_dir" => ["List", "Listing", "Listed"],
        "search_files" => ["Search", "Searching", "Searched"],
        "edit_file" => ["Edit", "Editing", "Edited"],
        "write_file" => ["Write", "Writing", "Wrote"],
        "delete" => ["Delete", "Deleting", "Deleted"],
        "fetch_url" => ["Fetch", "Fetching", "Fetched"],
        "call_mcp_tool" => ["Call", "Calling", "Called"],
        "load_skill" => ["Load", "Loading", "Loaded"],
        "save_memory" => ["Remember", "Remembering", "Remembered"],
        _ => return None,
    })
}

/// The line, and what it says.
pub(crate) struct Live {
    pub(crate) is_on: bool,
    /// An empty line stands above it.
    has_space: bool,
    what: String,
    since: Instant,
    /// Steps of the plan that are done, and all of them.
    plan: Option<(usize, usize)>,
    picture: usize,
    is_drawn: bool,
}

impl Live {
    pub(crate) fn new(is_on: bool, has_space: bool) -> Self {
        Self {
            is_on,
            has_space,
            what: WORKING.to_owned(),
            since: Instant::now(),
            plan: None,
            picture: 0,
            is_drawn: false,
        }
    }

    /// Says `what` from now on.
    pub(crate) fn say(&mut self, what: String) {
        self.what = what;
        self.since = Instant::now();
    }

    /// Takes the whole plan. One with all steps done is over.
    pub(crate) fn set_plan(&mut self, items: &[TodoItem]) {
        let done = items.iter().filter(|item| item.done).count();
        self.plan = (done < items.len()).then_some((done, items.len()));
    }

    /// Draws the next picture over the one before.
    pub(crate) fn draw(&mut self, terminal: &mut impl Write) {
        let space = if self.has_space && !self.is_drawn {
            "\n"
        } else {
            ""
        };
        let picture = PICTURES[self.picture % PICTURES.len()];
        let (what, time) = (&self.what, whole(self.since.elapsed()));
        let plan = self.plan.map(|(done, all)| format!(" · plan {done}/{all}"));
        let plan = plan.unwrap_or_default();
        // With the wrap off a long line is cut at the edge. On two lines it could not change in place.
        let _ = write!(
            terminal,
            "{space}\x1b[?7l\r\x1b[2K  {picture} {what} · {time}{plan}\x1b[?7h"
        );
        let _ = terminal.flush();
        self.picture += 1;
        self.is_drawn = true;
    }

    /// Puts the cursor back where it was before the first picture.
    pub(crate) fn clear(&mut self, terminal: &mut impl Write) {
        if std::mem::take(&mut self.is_drawn) {
            let up = if self.has_space { "\x1b[A" } else { "" };
            let _ = write!(terminal, "\r\x1b[2K{up}");
        }
    }
}

/// `8s`, or `2m 05s` from a minute on.
pub(crate) fn whole(time: Duration) -> String {
    match time.as_secs() {
        secs @ 0..60 => format!("{secs}s"),
        secs => format!("{}m {:02}s", secs / 60, secs % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_changes_in_place_and_goes() {
        let item = |done| TodoItem {
            text: "step".into(),
            done,
        };
        for (has_space, above, up) in [(true, "\n", "\x1b[A"), (false, "", "")] {
            let (mut live, mut terminal) = (Live::new(true, has_space), Vec::new());
            live.clear(&mut terminal);
            live.say("Running make".to_owned());
            live.set_plan(&[item(true), item(false)]);
            live.draw(&mut terminal);
            live.set_plan(&[item(true), item(true)]);
            live.draw(&mut terminal);
            live.clear(&mut terminal);
            live.clear(&mut terminal);
            let want = format!(
                "{above}\x1b[?7l\r\x1b[2K  ⠋ Running make · 0s · plan 1/2\x1b[?7h\
                 \x1b[?7l\r\x1b[2K  ⠙ Running make · 0s\x1b[?7h\r\x1b[2K{up}"
            );
            assert_eq!(String::from_utf8(terminal).unwrap(), want);
        }
    }
}
