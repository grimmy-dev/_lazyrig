//! The bounds every tool keeps on the text it reads and gives.

use std::{fmt::Write, fs, path::Path};

use lazyrig_disk::read::{self, Sniff};

use crate::error::ToolError;

/// Most bytes of one call. A tool stops after a whole line.
pub(crate) const TEXT_MAX: usize = 32 << 10;
/// Most chars kept of one line.
pub(crate) const LINE_MAX: usize = 2000;

/// Largest file a tool opens. A file can be one long line, and a line is held in memory.
const FILE_MAX: u64 = 64 << 20;

/// Says why `path` is not a text file a tool can work on.
pub(crate) fn check_text_file(path: &Path) -> Result<(), ToolError> {
    let meta = fs::metadata(path)?;
    // Also keeps out a pipe, which would block the read forever.
    if !meta.is_file() {
        return Err(ToolError::NotAFile);
    }
    if meta.len() > FILE_MAX {
        return Err(ToolError::TooLarge(FILE_MAX >> 20));
    }
    match read::sniff(path)? {
        Sniff::Text => Ok(()),
        Sniff::Image(_) | Sniff::Pdf => Err(ToolError::Unsupported),
        Sniff::Binary => Err(ToolError::Binary),
    }
}

/// Adds one line, cut when it is very long.
pub(crate) fn push_line(out: &mut String, line: &[u8]) {
    let text = String::from_utf8_lossy(line);
    let _ = match text.char_indices().nth(LINE_MAX) {
        None => writeln!(out, "{text}"),
        Some((cut, _)) => writeln!(out, "{}… (line cut)", &text[..cut]),
    };
}

/// `text` whole, with every character escaped that is not visible as itself. Line breaks and tabs stay.
pub(crate) fn shown(text: &str) -> String {
    const PLAIN: [char; 5] = ['\n', '\t', '"', '\'', '\\'];
    let mut out = String::with_capacity(text.len());
    // `escape_debug` also escapes the plain ones, so they go around it.
    for piece in text.split_inclusive(PLAIN) {
        let body = piece.strip_suffix(PLAIN).unwrap_or(piece);
        out.extend(body.escape_debug());
        out.push_str(&piece[body.len()..]);
    }
    out
}

/// The lines of `text` from number `first` on, up to the bound of a call, and the number of the next one when
/// there are more. A very long line counts as several, so nothing of it is cut.
pub(crate) fn window(text: &str, first: usize) -> (String, Option<usize>) {
    let mut out = String::new();
    for (i, line) in text.lines().flat_map(pieces).enumerate().skip(first - 1) {
        if out.len() >= TEXT_MAX {
            return (out, Some(i + 1));
        }
        push_line(&mut out, line.as_bytes());
    }
    (out, None)
}

/// How many lines `text` has for [`window`].
pub(crate) fn count_lines(text: &str) -> usize {
    text.lines().flat_map(pieces).count()
}

/// `line` in pieces of at most [`LINE_MAX`] chars. An empty line is one piece.
fn pieces(line: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(line);
    std::iter::from_fn(move || {
        let line = rest.take()?;
        let Some((end, _)) = line.char_indices().nth(LINE_MAX) else {
            return Some(line);
        };
        rest = Some(&line[end..]);
        Some(&line[..end])
    })
}

/// `text` on one line and without control characters: the user sees it too.
pub(crate) fn one_line(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let line = words.join(" ");
    line.chars().filter(|c| !c.is_control()).collect()
}
