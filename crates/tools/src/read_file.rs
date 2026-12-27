//! `read_file`: a numbered window of a text file.

use std::{fmt::Write, fs, ops::ControlFlow, path::Path};

use lazyrig_core::prompt::ToolDef;
use lazyrig_disk::read::{self, Sniff};
use serde::Deserialize;

use crate::{error::ToolError, project::open_path};

/// Most lines of one call.
const LINES_MAX: u64 = 2000;
/// Most chars kept of one line.
const LINE_MAX: usize = 2000;
/// Most bytes of one call. It stops after a whole line.
const TEXT_MAX: usize = 32 << 10;
/// Largest file. A file can be one long line, and a line is held in memory.
const FILE_MAX: u64 = 64 << 20;

/// What the model sees.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "read_file",
    description: "Read a text file of the user's project. Gives numbered lines, at most 2000 per call, \
                  and says how to continue when there are more. Hidden files, secret files and files \
                  outside the project are refused.",
    params: r#"{"type":"object","properties":{"path":{"type":"string","description":"Path of the file, from the project folder"},"offset":{"type":"integer","description":"First line to read, from 1"},"limit":{"type":"integer","description":"Most lines to read"}},"required":["path"]}"#,
};

/// Arguments from the model.
#[derive(Deserialize)]
struct Args {
    path: String,
    offset: Option<u64>,
    limit: Option<u64>,
}

/// Runs one call. Gives the path as asked, and the text or why there is none.
pub(crate) async fn run(root: &Path, args: &str) -> (String, Result<String, ToolError>) {
    let args: Args = match serde_json::from_str(args) {
        Ok(args) => args,
        Err(e) => return (String::new(), Err(e.into())),
    };
    let label = args.path.clone();
    let root = root.to_owned();
    let read = tokio::task::spawn_blocking(move || window(&root, &args)).await;
    (label, read.unwrap_or(Err(ToolError::Crashed)))
}

/// The lines asked for, each as `number<tab>text`.
fn window(root: &Path, args: &Args) -> Result<String, ToolError> {
    let path = open_path(root, &args.path)?;
    let meta = fs::metadata(&path)?;
    // Also keeps out a pipe, which would block the read forever.
    if !meta.is_file() {
        return Err(ToolError::NotAFile);
    }
    if meta.len() > FILE_MAX {
        return Err(ToolError::TooLarge(FILE_MAX >> 20));
    }
    match read::sniff(&path)? {
        Sniff::Text => {}
        Sniff::Image(_) | Sniff::Pdf => return Err(ToolError::Unsupported),
        Sniff::Binary => return Err(ToolError::Binary),
    }

    let first = args.offset.unwrap_or(1).max(1);
    let end = first.saturating_add(args.limit.unwrap_or(LINES_MAX).clamp(1, LINES_MAX));
    let mut out = String::new();
    let mut next = None;
    read::lines(&path, first, |n, line| {
        if n >= end || out.len() >= TEXT_MAX {
            next = Some(n);
            return ControlFlow::Break(());
        }
        push_line(&mut out, n, line);
        ControlFlow::Continue(())
    })?;

    if let Some(next) = next {
        let _ = write!(out, "(more lines follow, continue with offset={next})");
    } else if out.is_empty() {
        out = match first {
            1 => "(the file is empty)".to_owned(),
            _ => format!("(the file ends before line {first})"),
        };
    }
    Ok(out)
}

/// Adds one line, cut when it is very long.
fn push_line(out: &mut String, n: u64, line: &[u8]) {
    let text = String::from_utf8_lossy(line);
    let _ = match text.char_indices().nth(LINE_MAX) {
        None => writeln!(out, "{n}\t{text}"),
        Some((cut, _)) => writeln!(out, "{n}\t{}… (line cut)", &text[..cut]),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(file: &[u8], offset: Option<u64>, limit: Option<u64>) -> Result<String, ToolError> {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        fs::write(root.join("f"), file).unwrap();
        let path = "f".to_owned();
        window(
            &root,
            &Args {
                path,
                offset,
                limit,
            },
        )
    }

    #[test]
    fn a_window_is_numbered_and_says_how_to_continue() {
        let file = b"a\nb\nc\nd";
        assert_eq!(read(file, None, None).unwrap(), "1\ta\n2\tb\n3\tc\n4\td\n");
        assert_eq!(
            read(file, Some(2), Some(2)).unwrap(),
            "2\tb\n3\tc\n(more lines follow, continue with offset=4)"
        );
        assert_eq!(read(file, Some(4), Some(u64::MAX)).unwrap(), "4\td\n");
        assert_eq!(
            read(file, Some(u64::MAX), None).unwrap(),
            format!("(the file ends before line {})", u64::MAX)
        );
        assert_eq!(read(b"", None, None).unwrap(), "(the file is empty)");
    }

    #[test]
    fn a_big_file_stays_bounded() {
        let long = read("é".repeat(5000).as_bytes(), None, None).unwrap();
        assert!(long.ends_with("é… (line cut)\n"), "{}", long.len());

        let many = read(
            format!("{}\n", "x".repeat(99)).repeat(3000).as_bytes(),
            None,
            None,
        )
        .unwrap();
        assert!(many.len() < TEXT_MAX + 200, "{}", many.len());
        assert!(many.contains("continue with offset="), "no way on");
    }

    #[test]
    fn only_text_files_are_read() {
        assert!(
            read(b"\x89PNG\r\n\x1a\n", None, None)
                .unwrap_err()
                .to_string()
                .contains("not supported")
        );
        assert!(
            read(b"a\0b", None, None)
                .unwrap_err()
                .to_string()
                .contains("binary")
        );
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        fs::create_dir(root.join("d")).unwrap();
        assert!(
            window(
                &root,
                &Args {
                    path: "d".to_owned(),
                    offset: None,
                    limit: None
                }
            )
            .unwrap_err()
            .to_string()
            .contains("not a file")
        );
    }
}
