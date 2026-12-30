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
