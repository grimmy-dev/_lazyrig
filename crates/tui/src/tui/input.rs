//! The text the user writes, and the cursor in it.

use std::{mem, ops::Range};

use super::text::{clean, each, rows, width};

/// Most bytes it holds. Larger text belongs in a file.
const MAX: usize = 256 << 10;

/// A text field of many lines. The cursor always stands between two letters.
#[derive(Default)]
pub(super) struct Input {
    text: String,
    cursor: usize,
    /// The first row on the screen.
    top: usize,
}

impl Input {
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// Empties it and gives what it held.
    pub(super) fn take(&mut self) -> String {
        mem::take(self).text
    }

    /// Writes `text` at the cursor. False, and no change, when that is too much.
    pub(super) fn insert(&mut self, text: &str) -> bool {
        // A terminal pastes a line break as `\r`.
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = clean(&text);
        if self.text.len() + text.len() > MAX {
            return false;
        }
        self.text.insert_str(self.cursor, &text);
        self.cursor += text.len();
        true
    }

    pub(super) fn backspace(&mut self) {
        self.remove_to(self.before());
    }

    pub(super) fn delete(&mut self) {
        let end = self.after();
        self.text.drain(self.cursor..end);
    }

    pub(super) fn delete_word(&mut self) {
        self.remove_to(self.word_before());
    }

    pub(super) fn left(&mut self) {
        self.cursor = self.before();
    }

    pub(super) fn right(&mut self) {
        self.cursor = self.after();
    }

    pub(super) fn word_left(&mut self) {
        self.cursor = self.word_before();
    }

    pub(super) fn word_right(&mut self) {
        let rest = &self.text[self.cursor..];
        let word = rest.trim_start();
        let word = word.trim_start_matches(|c: char| !c.is_whitespace());
        self.cursor = self.text.len() - word.len();
    }

    /// To the start of the line.
    pub(super) fn home(&mut self) {
        self.cursor = self.line().start;
    }

    /// To the end of the line.
    pub(super) fn end(&mut self) {
        self.cursor = self.line().end;
    }

    /// One row up, when the text is `columns` wide.
    pub(super) fn up(&mut self, columns: usize) {
        let rows = rows(&self.text, columns);
        let row = self.row(&rows);
        if row > 0 {
            self.move_row(&rows, row, row - 1);
        }
    }

    /// One row down, when the text is `columns` wide. False when the cursor is in the last one.
    pub(super) fn down(&mut self, columns: usize) -> bool {
        let rows = rows(&self.text, columns);
        let row = self.row(&rows);
        let has_next = row + 1 < rows.len();
        if has_next {
            self.move_row(&rows, row, row + 1);
        }
        has_next
    }

    /// What to draw in `columns` and at most `max` rows. The cursor is always in it.
    pub(super) fn view(&mut self, columns: usize, max: usize) -> View {
        let mut rows = rows(&self.text, columns);
        let (row, all) = (self.row(&rows), rows.len());
        let shown = all.min(max.max(1));
        self.top = self.top.clamp((row + 1).saturating_sub(shown), row);
        self.top = self.top.min(all - shown);
        let column = width(&self.text[rows[row].start..self.cursor]);
        rows.drain(..self.top);
        rows.truncate(shown);
        View {
            above: self.top,
            below: all - shown - self.top,
            cursor: (column, row - self.top),
            rows,
        }
    }

    fn remove_to(&mut self, start: usize) {
        self.text.drain(start..self.cursor);
        self.cursor = start;
    }

    /// The line with the cursor, without its line break.
    fn line(&self) -> Range<usize> {
        let (before, after) = self.text.split_at(self.cursor);
        let start = before.rfind('\n').map_or(0, |at| at + 1);
        let end = after
            .find('\n')
            .map_or(self.text.len(), |at| self.cursor + at);
        start..end
    }

    /// Where the letter before the cursor starts.
    fn before(&self) -> usize {
        let start = self.line().start;
        if self.cursor == start {
            return start.saturating_sub(1);
        }
        let mut last = start;
        each(&self.text[start..self.cursor], |at, _, _| last = start + at);
        last
    }

    /// Where the letter after the cursor ends.
    fn after(&self) -> usize {
        let end = self.line().end;
        if self.cursor == end {
            return (end + 1).min(self.text.len());
        }
        let mut next = None;
        each(&self.text[self.cursor..end], |_, letter, _| {
            next.get_or_insert(self.cursor + letter.len());
        });
        next.unwrap_or(end)
    }

    fn word_before(&self) -> usize {
        let before = self.text[..self.cursor].trim_end();
        before.trim_end_matches(|c: char| !c.is_whitespace()).len()
    }

    /// The row with the cursor.
    fn row(&self, rows: &[Range<usize>]) -> usize {
        let row = rows.iter().rposition(|row| row.start <= self.cursor);
        row.unwrap_or(0)
    }

    /// Moves from one row to another and stays in the same column when it can.
    fn move_row(&mut self, rows: &[Range<usize>], from: usize, to: usize) {
        let column = width(&self.text[rows[from].start..self.cursor]);
        let Range { start, end } = rows[to];
        // The end of a row that goes on below is the start of the next one.
        let is_line_end = rows.get(to + 1).is_none_or(|next| next.start > end);
        let mut target = start;
        let mut columns = 0;
        each(&self.text[start..end], |at, letter, letter_width| {
            if columns <= column {
                target = start + at;
            }
            columns += letter_width;
            if columns <= column && is_line_end {
                target = start + at + letter.len();
            }
        });
        self.cursor = target;
    }
}

/// The part of an [`Input`] that is on the screen.
pub(super) struct View {
    pub(super) rows: Vec<Range<usize>>,
    /// Rows that do not fit, on each side.
    pub(super) above: usize,
    pub(super) below: usize,
    /// Column and row of the cursor in it.
    pub(super) cursor: (usize, usize),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A field with the cursor at `|`.
    fn input(text: &str) -> Input {
        let (before, after) = text.split_once('|').unwrap();
        Input {
            text: [before, after].concat(),
            cursor: before.len(),
            top: 0,
        }
    }

    fn shown(input: &Input) -> String {
        let (before, after) = input.text.split_at(input.cursor);
        [before, "|", after].concat()
    }

    #[test]
    fn keys_move_and_remove_whole_letters() {
        type Key = fn(&mut Input);
        for (before, key, after) in [
            ("aé|b", Input::backspace as Key, "a|b"),
            ("|a", Input::backspace, "|a"),
            ("a\n|b", Input::backspace, "a|b"),
            ("x👩‍👩‍👧|", Input::backspace, "x|"),
            ("x|👩‍👩‍👧y", Input::delete, "x|y"),
            ("a|\nb", Input::delete, "a|b"),
            ("a|", Input::delete, "a|"),
            ("one  two |", Input::delete_word, "one  |"),
            ("|x", Input::delete_word, "|x"),
            ("日|本", Input::left, "|日本"),
            ("日|本", Input::right, "日本|"),
            ("a|\nb", Input::right, "a\n|b"),
            ("one two|", Input::word_left, "one |two"),
            ("one| two x", Input::word_right, "one two| x"),
            ("a\nb c|d\ne", Input::home, "a\n|b cd\ne"),
            ("a\nb| cd\ne", Input::end, "a\nb cd|\ne"),
            // Six columns wide.
            ("one two| three", |i| i.up(6), "one| two three"),
            ("on|e two", |i| assert!(i.down(6)), "one tw|o"),
            ("one two|", |i| assert!(!i.down(6)), "one two|"),
            // The end of the row above is the start of this one.
            ("abcdef\nxyzabcdef|", |i| i.up(6), "abcdef\nxyz|abcdef"),
            ("ab\n日本|", |i| i.up(6), "ab|\n日本"),
            ("abc|\n日本", |i| assert!(i.down(6)), "abc\n日|本"),
        ] {
            let mut input = input(before);
            key(&mut input);
            assert_eq!(shown(&input), after, "{before:?}");
        }
    }

    #[test]
    fn a_paste_is_clean_and_has_a_limit() {
        let mut input = input("<|>");
        assert!(input.insert("a\r\nb\rc\td\x1b[31m\x07"));
        assert_eq!(shown(&input), "<a\nb\nc\td[31m|>");
        assert!(!input.insert(&"x".repeat(MAX)));
        assert_eq!(shown(&input), "<a\nb\nc\td[31m|>");
    }

    #[test]
    fn the_cursor_stays_in_view() {
        let mut input = input("1\n2\n3\n4\n5|");
        let view = input.view(9, 3);
        assert_eq!((view.above, view.below, view.cursor), (2, 0, (1, 2)));
        // It moves inside the view first.
        input.up(9);
        input.up(9);
        let view = input.view(9, 3);
        assert_eq!((view.above, view.below, view.cursor), (2, 0, (1, 0)));
        input.up(9);
        let view = input.view(9, 3);
        assert_eq!((view.above, view.below, view.cursor), (1, 1, (1, 0)));
        input.take();
        let view = input.view(9, 3);
        assert_eq!((view.rows.len(), view.above, view.below), (1, 0, 0));
    }
}
