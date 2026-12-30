//! `-r` without an id: the project's sessions, to pick one.

use std::{
    io::{self, Write},
    time::{Duration, SystemTime},
};

use lazyrig_disk::paths::Project;
use lazyrig_store::Store;

/// Most sessions shown.
const SHOWN_MAX: u32 = 20;
/// Most chars shown of what a session began with.
const TITLE_MAX: usize = 60;

/// Prints the last used sessions, one per line: id, age and first words. The ids go to stdout, so a script can
/// read them.
///
/// # Errors
/// Fails when the project's data cannot be read, or stdout is closed.
pub(crate) fn list(project: &Project) -> anyhow::Result<()> {
    let sessions = Store::open(project)?.sessions(SHOWN_MAX)?;
    if sessions.is_empty() {
        eprintln!("this project has no sessions yet");
        return Ok(());
    }
    let now = SystemTime::now();
    let mut out = io::stdout().lock();
    for session in sessions {
        let age = age(now.duration_since(session.used_at).unwrap_or_default());
        let title = title(&session.first_line);
        writeln!(out, "{}  {age:>8}  {title}", session.id)?;
    }
    Ok(())
}

/// `just now`, then whole minutes, hours or days.
fn age(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    match minutes {
        0 => "just now".to_owned(),
        1..60 => format!("{minutes}m ago"),
        60..1440 => format!("{}h ago", minutes / 60),
        _ => format!("{}d ago", minutes / 1440),
    }
}

/// The text on one line, short and without control characters.
fn title(text: &str) -> String {
    let clean = text.trim().replace(char::is_control, " ");
    match clean.char_indices().nth(TITLE_MAX) {
        None => clean,
        Some((end, _)) => format!("{}…", &clean[..end]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_short_and_safe_to_print() {
        let minutes = |n: u64| age(Duration::from_secs(n * 60 + 59));
        let ages = [0, 1, 59, 60, 1439, 1440].map(minutes);
        assert_eq!(
            ages,
            [
                "just now", "1m ago", "59m ago", "1h ago", "23h ago", "1d ago"
            ]
        );
        assert_eq!(title(" a\n\u{1b}[2Jb "), "a  [2Jb");
        assert_eq!(title(&"é".repeat(61)), format!("{}…", "é".repeat(60)));
    }
}
