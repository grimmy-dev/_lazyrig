//! What a write changes, as numbered lines for the user and the model.

use std::{fmt::Write, time::Duration};

use lazyrig_core::event::FileChange;
use similar::{ChangeTag, TextDiff};

use crate::text::shown;

/// Unchanged lines around a change.
const AROUND: usize = 3;
/// Most lines kept for the screen. A question shows all of them.
const LINES_MAX: usize = 200;
/// Most lines for the model, which knows what it wrote.
const MODEL_MAX: usize = 40;
/// Most chars shown of one line.
const LINE_MAX: usize = 200;
/// A compare that takes longer gives a rougher answer instead.
const TIME_MAX: Duration = Duration::from_millis(200);

/// Compares two versions of a file. A removed line has its old number, the others their new one.
pub(crate) fn between(before: &[u8], after: &[u8]) -> FileChange {
    let (before, after) = (
        String::from_utf8_lossy(before),
        String::from_utf8_lossy(after),
    );
    let diff = TextDiff::configure()
        .timeout(TIME_MAX)
        .diff_lines(&*before, &*after);

    let (mut added, mut removed, mut shown, mut left) = (0, 0, 0, 0);
    let mut lines = String::new();
    for (i, group) in diff.grouped_ops(AROUND).iter().enumerate() {
        if i > 0 && shown < LINES_MAX {
            lines.push_str("   …\n");
        }
        for line in group.iter().flat_map(|op| diff.iter_changes(op)) {
            let (sign, at) = match line.tag() {
                ChangeTag::Equal => (' ', line.new_index()),
                ChangeTag::Insert => {
                    added += 1;
                    ('+', line.new_index())
                }
                ChangeTag::Delete => {
                    removed += 1;
                    ('-', line.old_index())
                }
            };
            if shown == LINES_MAX {
                left += 1;
                continue;
            }
            shown += 1;
            let _ = write!(lines, "{:>4} {sign} ", at.unwrap_or_default() + 1);
            push_shown(&mut lines, line.value());
        }
    }
    FileChange {
        added,
        removed,
        lines: lines.into(),
        left,
    }
}

/// The changed lines for the model.
pub(crate) fn for_model(change: &FileChange) -> String {
    let (lines, left) = change.first(MODEL_MAX);
    let mut lines = lines.to_owned();
    if left > 0 {
        let _ = writeln!(lines, "   … {left} more lines");
    }
    lines
}

/// Adds one line, cut when long and safe to print.
fn push_shown(out: &mut String, line: &str) {
    let line = line.trim_end_matches(['\r', '\n']);
    let end = line.char_indices().nth(LINE_MAX).map(|(end, _)| end);
    out.push_str(&shown(&line[..end.unwrap_or(line.len())]));
    out.push_str(if end.is_some() { "…\n" } else { "\n" });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_are_numbered_with_the_lines_around() {
        let before = (1..=20)
            .map(|n| format!("l{n}\n"))
            .collect::<Vec<_>>()
            .concat();
        let after = before
            .replace("l5\n", "five\n")
            .replace("l18\n", "l18\nnew\n");
        let got = between(before.as_bytes(), after.as_bytes());
        assert_eq!((got.added, got.removed), (2, 1));
        assert_eq!(
            &*got.lines,
            "   2   l2\n   3   l3\n   4   l4\n   5 - l5\n   5 + five\n   6   l6\n   7   l7\n   8   l8\n   …\n  \
             16   l16\n  17   l17\n  18   l18\n  19 + new\n  20   l19\n  21   l20\n"
        );
    }

    #[test]
    fn a_change_is_bounded_and_safe_to_print() {
        let got = between(b"", "x\n".repeat(300).as_bytes());
        assert_eq!((got.added, got.removed, got.left), (300, 0, 100));
        assert_eq!(got.lines.lines().count(), LINES_MAX);
        let told = for_model(&got);
        assert_eq!(told.lines().count(), MODEL_MAX + 1);
        assert!(told.ends_with("… 260 more lines\n"), "{told}");

        let got = between(b"", "\u{1b}[2J\u{202e}a\tb\r\n".as_bytes());
        assert_eq!(&*got.lines, "   1 + \\u{1b}[2J\\u{202e}a\tb\n");
        let got = between(b"", "é".repeat(500).as_bytes());
        assert_eq!(&*got.lines, format!("   1 + {}…\n", "é".repeat(LINE_MAX)));
    }
}
