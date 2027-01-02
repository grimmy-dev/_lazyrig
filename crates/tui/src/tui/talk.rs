//! The conversation: its blocks, their rows, and the part that is on the screen.

use std::ops::Range;

use super::text::wrap;

/// Rows that stay in view when the user goes a page up or down.
const OVERLAP: usize = 2;

/// What a block is. It decides how the block looks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    /// What runs, at the top of a session.
    Header,
    /// A message of the user.
    User,
    /// Text of the model.
    Answer,
    /// Tool calls that ended, one on each line.
    Work,
    /// What lazyrig says: first what it is about, then the rows.
    Told,
    /// Something is wrong, and the session goes on.
    Warning,
    /// The turn ended.
    Done,
    /// The user stopped the turn.
    Stopped,
    /// The turn failed.
    Failed,
}

impl Kind {
    /// Columns in front of the text.
    pub(super) fn indent(self) -> usize {
        match self {
            Self::Header => 0,
            Self::User => 1,
            Self::Stopped => 4,
            _ => 2,
        }
    }

    /// Columns that stay free behind it.
    fn margin(self) -> usize {
        usize::from(self == Self::User)
    }

    /// Empty rows above it.
    fn gap(self) -> usize {
        // It belongs to what it stopped.
        usize::from(self != Self::Stopped)
    }
}

/// One block. It keeps its rows, and after new text only its last line is read again.
struct Block {
    kind: Kind,
    text: String,
    rows: Vec<Range<usize>>,
    /// The width and the text length that `rows` are for.
    made_for: (usize, usize),
    /// Where the last line starts, and how many rows stand before it.
    last_line: (usize, usize),
    /// Rows without the empty ones at the end.
    height: usize,
}

impl Block {
    fn new(kind: Kind, text: String) -> Self {
        Self {
            kind,
            text,
            rows: Vec::new(),
            made_for: (0, 0),
            last_line: (0, 0),
            height: 0,
        }
    }

    /// Makes the rows for a screen of `width` columns.
    fn fit(&mut self, width: usize) {
        let made_for = (width, self.text.len());
        if self.made_for == made_for {
            return;
        }
        if self.made_for.0 != width {
            self.last_line = (0, 0);
        }
        self.made_for = made_for;
        let columns = width.saturating_sub(self.kind.indent() + self.kind.margin());
        let (mut at, before) = self.last_line;
        self.rows.truncate(before);
        for line in self.text[at..].split('\n') {
            self.last_line = (at, self.rows.len());
            wrap(line, at, columns, &mut self.rows);
            at += line.len() + 1;
        }
        let has_text = |row: &Range<usize>| !self.text[row.clone()].trim().is_empty();
        self.height = self.rows.iter().rposition(has_text).map_or(0, |at| at + 1);
    }

    /// The row that holds the character at `byte`.
    fn row_of(&self, byte: usize) -> usize {
        let after = self.rows[..self.height].partition_point(|row| row.start <= byte);
        after.saturating_sub(1)
    }
}

/// One row on the screen.
#[derive(PartialEq, Eq, Debug)]
pub(super) struct Row<'a> {
    pub(super) kind: Kind,
    /// It is the first one of its block.
    pub(super) is_first: bool,
    /// It starts a line of the text, and does not go on with one.
    pub(super) is_line: bool,
    /// It is in the last block of the conversation.
    pub(super) is_last: bool,
    pub(super) text: &'a str,
}

/// The conversation of one session.
#[derive(Default)]
pub(super) struct Talk {
    blocks: Vec<Block>,
    /// The next text of the model starts a block of its own.
    is_step_over: bool,
    /// The first row in view. `None` follows the end.
    top: Option<usize>,
    /// Columns and rows of the view, and all rows, as last made.
    width: usize,
    page: usize,
    all: usize,
}

impl Talk {
    /// Adds a block. `text` is clean.
    pub(super) fn push(&mut self, kind: Kind, text: String) {
        self.blocks.push(Block::new(kind, text));
    }

    /// Adds the next piece of the answer.
    pub(super) fn answer(&mut self, text: &str) {
        match self.blocks.last_mut() {
            Some(block) if block.kind == Kind::Answer && !self.is_step_over => {
                block.text.push_str(text);
            }
            // Nothing stands above the first word.
            _ => match text.trim_start_matches('\n') {
                "" => {}
                text => {
                    self.push(Kind::Answer, text.to_owned());
                    self.is_step_over = false;
                }
            },
        }
    }

    /// The model did something after its last text, also when nothing shows it.
    pub(super) fn end_step(&mut self) {
        self.is_step_over = true;
    }

    /// Adds a tool call that ended. Those with no text between them are one block.
    pub(super) fn work(&mut self, line: &str) {
        match self.blocks.last_mut() {
            Some(block) if block.kind == Kind::Work => block.text.extend(["\n", line]),
            _ => self.push(Kind::Work, line.to_owned()),
        }
    }

    pub(super) fn page_up(&mut self) {
        let top = self.top();
        self.top = Some(top.saturating_sub(self.step()));
    }

    pub(super) fn page_down(&mut self) {
        let top = self.top() + self.step();
        self.top = (top < self.end()).then_some(top);
    }

    /// Goes to the end and stays there.
    pub(super) fn follow_end(&mut self) {
        self.top = None;
    }

    /// Rows below the view.
    pub(super) fn below(&self) -> usize {
        self.end() - self.top()
    }

    /// Makes the rows for a view of this size.
    pub(super) fn fit(&mut self, width: usize, page: usize) {
        // What the user reads stays in view when the width changes.
        let reads = (self.width != width).then(|| self.top.and_then(|top| self.place_of(top)));
        self.blocks.iter_mut().for_each(|block| block.fit(width));
        (self.width, self.page) = (width, page);
        self.all = self
            .placed()
            .last()
            .map_or(0, |(at, block)| at + block.height);
        if let Some(Some((index, byte))) = reads {
            let block = self.placed().nth(index);
            let top = block.map(|(at, block)| at + block.row_of(byte));
            self.top = top;
        }
        if self.top.is_some_and(|top| top >= self.end()) {
            self.top = None;
        }
    }

    /// The rows in view, each with its distance from the top.
    pub(super) fn view(&self) -> impl Iterator<Item = (usize, Row<'_>)> {
        let view = self.top()..self.top() + self.page;
        let last = self.blocks.len().saturating_sub(1);
        let blocks = self.placed();
        let blocks = blocks.skip_while({
            let start = view.start;
            move |(at, block)| at + block.height <= start
        });
        let blocks = blocks.take_while({
            let end = view.end;
            move |(at, _)| *at < end
        });
        blocks.flat_map(move |(at, block)| {
            let from = view.start.saturating_sub(at);
            let to = block.height.min(view.end - at);
            let is_last = self
                .blocks
                .get(last)
                .is_some_and(|b| std::ptr::eq(b, block));
            let view = view.clone();
            (from..to).map(move |i| {
                let row = block.rows[i].clone();
                let is_line = row.start == 0 || block.text.as_bytes()[row.start - 1] == b'\n';
                let row = Row {
                    kind: block.kind,
                    is_first: i == 0,
                    is_line,
                    is_last,
                    text: &block.text[row],
                };
                (at + i - view.start, row)
            })
        })
    }

    /// The blocks that have rows, each with the place of its first one.
    fn placed(&self) -> impl Iterator<Item = (usize, &Block)> {
        let mut end = None;
        let blocks = self.blocks.iter().filter(|block| block.height > 0);
        blocks.map(move |block| {
            let at = end.map_or(0, |end| end + block.kind.gap());
            end = Some(at + block.height);
            (at, block)
        })
    }

    /// The block at `row`, counted in those with rows, and where the row starts in its text.
    fn place_of(&self, row: usize) -> Option<(usize, usize)> {
        let mut placed = self.placed().enumerate();
        let found = placed.find(|(_, (at, block))| row < at + block.height);
        found.map(|(index, (at, block))| (index, block.rows[row.saturating_sub(at)].start))
    }

    /// The first row in view when the end is.
    fn end(&self) -> usize {
        self.all.saturating_sub(self.page)
    }

    fn top(&self) -> usize {
        self.top.unwrap_or(self.end())
    }

    fn step(&self) -> usize {
        self.page.saturating_sub(OVERLAP).max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows in view. An empty one is a gap.
    fn seen(talk: &Talk) -> Vec<&str> {
        let mut rows = vec![""; talk.page];
        for (at, row) in talk.view() {
            rows[at] = row.text.trim_end();
        }
        rows
    }

    #[test]
    fn an_answer_in_pieces_has_the_rows_of_the_whole_one() {
        let text = "\n\none two three four\n\n- five six seven\n\n";
        let want = ["one two", "three four", "", "- five six", "seven"];
        for size in [1, 3, 100] {
            let mut talk = Talk::default();
            for piece in text.as_bytes().chunks(size) {
                talk.answer(str::from_utf8(piece).unwrap());
                talk.fit(12, 5);
            }
            assert_eq!(seen(&talk), want, "in pieces of {size}");
            // Each width makes its own rows.
            talk.fit(100, 5);
            assert_eq!(
                seen(&talk)[..3],
                ["one two three four", "", "- five six seven"]
            );
        }
    }

    #[test]
    fn the_view_follows_the_end_until_the_user_goes_up() {
        let mut talk = Talk::default();
        for n in 0..10 {
            talk.push(Kind::User, n.to_string());
        }
        talk.fit(20, 5);
        assert_eq!(seen(&talk), ["7", "", "8", "", "9"]);

        talk.page_up();
        assert_eq!(seen(&talk), ["", "6", "", "7", ""]);
        // What comes in below does not move it.
        talk.answer("new");
        talk.fit(20, 5);
        assert_eq!(seen(&talk), ["", "6", "", "7", ""]);
        assert_eq!(talk.below(), 5);

        (0..9).for_each(|_| talk.page_up());
        assert_eq!(seen(&talk), ["0", "", "1", "", "2"]);
        (0..9).for_each(|_| talk.page_down());
        assert_eq!((seen(&talk)[4], talk.below()), ("new", 0));
        assert_eq!(talk.top, None, "it follows again");
    }

    #[test]
    fn a_new_width_keeps_what_the_user_reads() {
        let mut talk = Talk::default();
        talk.push(Kind::Answer, "a word or more ".repeat(20));
        talk.push(Kind::User, "here".to_owned());
        talk.push(Kind::Answer, "b word or more ".repeat(20));
        talk.fit(20, 4);
        while seen(&talk)[0] != "here" {
            talk.top = talk.top().checked_sub(1);
        }
        talk.fit(60, 4);
        assert_eq!(seen(&talk)[0], "here");
        // Also inside one long block.
        let mut talk = Talk::default();
        let text: String = ["a", "b", "c", "d"].map(|c| c.repeat(100)).concat();
        talk.push(Kind::Answer, text);
        talk.fit(12, 2);
        talk.top = Some(10);
        talk.fit(22, 2);
        assert_eq!(seen(&talk)[0], "b".repeat(20));
        // All of it fits now.
        talk.fit(60, 90);
        assert_eq!(talk.below(), 0);
    }
}
