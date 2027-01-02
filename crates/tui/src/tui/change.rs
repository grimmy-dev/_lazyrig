//! The changed lines of a file as rows for the screen.

use lazyrig_core::event::{FileChange, ToolDone};

use crate::calls::words;

use super::text::{rows, width};

/// What a row of a change is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Sign {
    Added,
    Removed,
    /// A line that did not change.
    Same,
    /// Says how many lines stand between two places.
    Between,
    /// Says how many lines are not shown.
    Left,
}

/// One row of a change.
#[derive(PartialEq, Eq, Debug)]
pub(super) struct ChangeRow {
    pub(super) sign: Sign,
    /// The number of the line, and what stands in front of it.
    pub(super) lead: String,
    pub(super) text: String,
    /// Which line of the change it is from.
    line: usize,
}

/// Adds the rows of `lines`, as [`FileChange::lines`] has them, on a screen of `columns` columns.
pub(super) fn add_rows(lines: &str, columns: usize, rows_of: &mut Vec<ChangeRow>) {
    // The number of the last line that is still in the file.
    let mut last = None;
    let first = rows_of.last().map_or(0, |row| row.line + 1);
    for (i, line) in lines.lines().enumerate() {
        let (number, text) = numbered(line);
        let sign = match text.chars().next() {
            _ if number.is_empty() => Sign::Between,
            Some('+') => Sign::Added,
            Some('-') => Sign::Removed,
            _ => Sign::Same,
        };
        let at = number.trim().parse::<usize>().ok();
        if let (Sign::Same | Sign::Added, Some(at)) = (sign, at) {
            // Only now it is known how far apart the two places are.
            if let (Some(before), Some(row)) = (last, rows_of.last_mut())
                && row.sign == Sign::Between
                && at > before + 1
            {
                row.text = format!("⋯  {}", lines_in_words(at - before - 1));
            }
            last = Some(at);
        }
        let line = first + i;
        if sign == Sign::Between {
            rows_of.push(between(line));
            continue;
        }
        let lead = format!("  {number}");
        let indent = width(&lead);
        for (i, row) in rows(text, columns.saturating_sub(indent))
            .into_iter()
            .enumerate()
        {
            let text = text[row].to_owned();
            let lead = if i == 0 {
                lead.clone()
            } else {
                " ".repeat(indent)
            };
            rows_of.push(ChangeRow {
                sign,
                lead,
                text,
                line,
            });
        }
    }
}

fn between(line: usize) -> ChangeRow {
    ChangeRow {
        sign: Sign::Between,
        lead: " ".repeat(7),
        text: "⋯".to_owned(),
        line,
    }
}

/// Splits a line of a change behind its number and the space after it. One with no number stands between two places.
fn numbered(line: &str) -> (&str, &str) {
    let start = line.len() - line.trim_start().len();
    let digits = line[start..].bytes().take_while(u8::is_ascii_digit).count();
    let end = if digits == 0 { 0 } else { start + digits + 1 };
    line.split_at_checked(end).unwrap_or((line, ""))
}

/// `1 line`, `3 lines`.
fn lines_in_words(count: usize) -> String {
    format!("{count} line{}", if count == 1 { "" } else { "s" })
}

/// Changes of one file with nothing between them.
pub(super) struct Change {
    path: Box<str>,
    /// What the tool of the first one did.
    verb: &'static str,
    parts: Vec<FileChange>,
    /// Most lines to show.
    max: usize,
    rows: Vec<ChangeRow>,
    /// The width and the number of parts that `rows` are for.
    made_for: (usize, usize),
}

/// The first row of a [`Change`].
#[derive(PartialEq, Eq, Debug)]
pub(super) struct Head<'a> {
    pub(super) verb: &'static str,
    pub(super) path: &'a str,
    /// How many changes there are, when there is more than one.
    pub(super) changes: String,
    pub(super) added: usize,
    pub(super) removed: usize,
}

impl Change {
    pub(super) fn new(tool: &ToolDone, change: FileChange, max: usize) -> Self {
        Self {
            path: tool.label.clone(),
            verb: words(&tool.name).map_or("Changed", |words| words.done),
            parts: vec![change],
            max,
            rows: Vec::new(),
            made_for: (0, 0),
        }
    }

    pub(super) fn is_of(&self, path: &str) -> bool {
        &*self.path == path
    }

    pub(super) fn add(&mut self, change: FileChange) {
        self.parts.push(change);
    }

    pub(super) fn head(&self) -> Head<'_> {
        let (verb, changes) = match self.parts.len() {
            1 => (self.verb, String::new()),
            count => ("Updated", format!(" · {count} changes")),
        };
        Head {
            verb,
            path: &self.path,
            changes,
            added: self.parts.iter().map(|part| part.added).sum(),
            removed: self.parts.iter().map(|part| part.removed).sum(),
        }
    }

    /// The rows below the head.
    pub(super) fn rows(&self) -> &[ChangeRow] {
        &self.rows
    }

    /// Makes the rows for a screen of `columns` columns.
    pub(super) fn fit(&mut self, columns: usize) {
        let made_for = (columns, self.parts.len());
        if self.made_for == made_for {
            return;
        }
        self.made_for = made_for;
        self.rows.clear();
        let (mut room, mut left) = (self.max, 0);
        for part in &self.parts {
            let (lines, missing) = part.first(room);
            left += missing;
            if lines.is_empty() {
                continue;
            }
            if let Some(last) = self.rows.last() {
                self.rows.push(between(last.line + 1));
            }
            add_rows(lines, columns, &mut self.rows);
            room -= lines.lines().filter(|line| line.trim() != "…").count();
        }
        if left > 0 {
            let line = self.rows.last().map_or(0, |row| row.line + 1);
            self.rows.push(ChangeRow {
                sign: Sign::Left,
                lead: "  ⎿ ".to_owned(),
                text: format!("{left} more {}", if left == 1 { "line" } else { "lines" }),
                line,
            });
        }
    }

    /// The line in `row`, counted from the head.
    pub(super) fn line_at(&self, row: usize) -> usize {
        row.checked_sub(1).map_or(0, |row| self.rows[row].line + 1)
    }

    /// The first row of that line.
    pub(super) fn row_of(&self, line: usize) -> usize {
        let rows = &self.rows;
        line.checked_sub(1)
            .map_or(0, |line| rows.partition_point(|row| row.line < line) + 1)
    }
}

#[cfg(test)]
mod tests {
    use lazyrig_core::event::CallEnd;

    use super::*;
    use crate::calls::tests::ended;

    fn shown(change: &Change) -> Vec<String> {
        let rows = change.rows().iter();
        rows.map(|row| format!("{}{}", row.lead, row.text))
            .collect()
    }

    #[test]
    fn changes_of_one_file_are_one_block_with_one_total() {
        let first = FileChange {
            added: 1,
            removed: 1,
            lines: "  11   fn a\n  12 - old\n  12 + new\n   …\n  55   fn b\n  56 + more\n".into(),
            left: 0,
        };
        let second = FileChange {
            added: 4,
            removed: 0,
            lines: "   1 + one two three four five\n   2 + b\n   3 + c\n".into(),
            left: 1,
        };
        let tool = ended("edit_file", "a.rs", CallEnd::Done);
        let mut change = Change::new(&tool, first, 7);
        change.fit(40);
        assert_eq!(
            shown(&change),
            [
                "    11   fn a",
                "    12 - old",
                "    12 + new",
                "       ⋯  42 lines",
                "    55   fn b",
                "    56 + more",
            ]
        );
        assert_eq!(
            (change.head().verb, &*change.head().changes),
            ("Edited", "")
        );

        change.add(second);
        change.fit(26);
        assert_eq!(
            shown(&change)[6..],
            [
                "       ⋯",
                "     1 + one two three ",
                "       four five",
                "     2 + b",
                "  ⎿ 2 more lines",
            ]
        );
        let head = change.head();
        assert_eq!((head.verb, &*head.changes), ("Updated", " · 2 changes"));
        assert_eq!((head.added, head.removed), (5, 1));
        // The same line for another width.
        for row in 0..=change.rows().len() {
            let line = change.line_at(row);
            assert!(row - change.row_of(line) <= 1, "{row}");
        }
    }
}
