//! Text in cells: what may reach the screen, how wide it is, and where a row ends.

use std::{borrow::Cow, ops::Range};

use ratatui::{buffer::CellWidth, text::Span};

/// What a tab looks like.
const TAB: &str = "    ";

/// `text` with no character that could steer the terminal. Line breaks and tabs stay.
pub(super) fn clean(text: &str) -> Cow<'_, str> {
    let steers = |c: char| c.is_control() && !matches!(c, '\n' | '\t');
    if text.contains(steers) {
        text.replace(steers, "").into()
    } else {
        text.into()
    }
}

/// `text` as it is drawn: a cell cannot hold a tab.
pub(super) fn drawn(text: &str) -> Cow<'_, str> {
    if text.contains('\t') {
        text.replace('\t', TAB).into()
    } else {
        text.into()
    }
}

/// How many columns `line` takes.
pub(super) fn width(line: &str) -> usize {
    let mut columns = 0;
    each(line, |_, _, width| columns += width);
    columns
}

/// `text` in at most `columns` columns, with a `…` when its end is missing.
pub(super) fn cut(text: &str, columns: usize) -> Cow<'_, str> {
    if width(text) <= columns {
        return text.into();
    }
    let (mut end, mut used) = (0, 0);
    each(text, |at, letter, letter_width| {
        used += letter_width;
        if used < columns {
            end = at + letter.len();
        }
    });
    let mark = if columns == 0 { "" } else { "…" };
    format!("{}{mark}", &text[..end]).into()
}

/// Gives each letter of `line`, as the user sees letters: where it starts, its text and its columns. A control
/// character has no columns, because it is never drawn.
pub(super) fn each(line: &str, mut take: impl FnMut(usize, &str, usize)) {
    let mut at = 0;
    for part in line.split_inclusive(char::is_control) {
        let words = part.strip_suffix(char::is_control).unwrap_or(part);
        if words.is_ascii() {
            for i in 0..words.len() {
                take(at + i, &words[i..=i], 1);
            }
        } else {
            let mut start = at;
            for letter in Span::raw(words).styled_graphemes(ratatui::style::Style::new()) {
                take(start, letter.symbol, letter.symbol.cell_width().into());
                start += letter.symbol.len();
            }
        }
        let control = &part[words.len()..];
        if !control.is_empty() {
            let columns = if control == "\t" { TAB.len() } else { 0 };
            take(at + words.len(), control, columns);
        }
        at += part.len();
    }
}

/// Where each row of `text` starts and ends when it is `width` columns wide. A word goes whole to the next row, and
/// one that is wider than a row is cut. Spaces at the end of a row can stand over the edge.
pub(super) fn rows(text: &str, width: usize) -> Vec<Range<usize>> {
    let mut rows = Vec::new();
    let mut at = 0;
    for line in text.split('\n') {
        wrap(line, at, width, &mut rows);
        at += line.len() + 1;
    }
    rows
}

/// Adds the rows of one line that starts at `at`. Always one or more.
pub(super) fn wrap(line: &str, at: usize, width: usize, rows: &mut Vec<Range<usize>>) {
    // Where the row and its last word start.
    let (mut row, mut word) = (0, 0);
    // Columns from the start of the row to here, and to that word.
    let (mut columns, mut before_word) = (0, 0);
    each(line, |i, letter, letter_width| {
        if matches!(letter, " " | "\t") {
            columns += letter_width;
            (word, before_word) = (i + letter.len(), columns);
            return;
        }
        if columns + letter_width > width && word > row {
            rows.push(at + row..at + word);
            row = word;
            columns -= before_word;
            before_word = 0;
        }
        if columns + letter_width > width && i > row {
            rows.push(at + row..at + i);
            (row, word) = (i, i);
            (columns, before_word) = (0, 0);
        }
        columns += letter_width;
    });
    rows.push(at + row..at + line.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_that_is_cut_says_so() {
        for (text, columns, want) in [
            ("abc", 3, "abc"),
            ("abcd", 3, "ab…"),
            ("日本語", 4, "日…"),
            ("日本語", 5, "日本…"),
            ("abc", 1, "…"),
            ("abc", 0, ""),
        ] {
            assert_eq!(cut(text, columns), want, "{text} in {columns}");
        }
    }

    #[test]
    fn a_row_ends_between_words_when_it_can() {
        for (text, width, want) in [
            ("", 5, &[""][..]),
            ("one two", 7, &["one two"]),
            ("one two", 6, &["one ", "two"]),
            ("one   two", 4, &["one   ", "two"]),
            ("a\n\nb\n", 5, &["a", "", "b", ""]),
            ("abcdefg", 3, &["abc", "def", "g"]),
            ("a bcdefg", 3, &["a ", "bcd", "efg"]),
            ("\ta b", 5, &["\ta ", "b"]),
            // Two columns each, so the second one does not fit in three.
            ("日本", 3, &["日", "本"]),
            ("a 日本", 4, &["a ", "日本"]),
            // One letter that is made of many.
            ("👩‍👩‍👧x", 2, &["👩‍👩‍👧", "x"]),
            // No column for what is never drawn, and the letters after it stay whole.
            ("\x1béé é", 2, &["\x1béé ", "é"]),
            // Nothing fits, and it still ends.
            ("日本", 1, &["日", "本"]),
        ] {
            let got: Vec<_> = rows(text, width)
                .into_iter()
                .map(|row| &text[row])
                .collect();
            assert_eq!(got, want, "{text:?} in {width}");
        }
    }
}
