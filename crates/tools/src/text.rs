//! The bounds every tool keeps on what it gives the model.

use std::fmt::Write;

/// Most bytes of one call. A tool stops after a whole line.
pub(crate) const TEXT_MAX: usize = 32 << 10;
/// Most chars kept of one line.
pub(crate) const LINE_MAX: usize = 2000;

/// Adds one line, cut when it is very long.
pub(crate) fn push_line(out: &mut String, line: &[u8]) {
    let text = String::from_utf8_lossy(line);
    let _ = match text.char_indices().nth(LINE_MAX) {
        None => writeln!(out, "{text}"),
        Some((cut, _)) => writeln!(out, "{}… (line cut)", &text[..cut]),
    };
}
