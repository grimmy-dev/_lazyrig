//! The conversation: its blocks, their rows, and the part that is on the screen.

use std::ops::Range;

use lazyrig_core::event::{FileChange, ToolDone, ToolRun};

use crate::calls::{Calls, Line};

use super::{
    change::{Change, ChangeRow, Head},
    text::wrap,
};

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
    /// Tool calls, or the change of a file.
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

/// One block.
struct Block {
    kind: Kind,
    body: Body,
    /// Rows without the empty ones at the end.
    height: usize,
}

enum Body {
    Text(Text),
    Calls(Calls, Vec<Line>),
    Change(Change),
}

impl Block {
    fn new(kind: Kind, body: Body) -> Self {
        let height = 0;
        Self { kind, body, height }
    }

    /// Makes the rows for a screen of `width` columns.
    fn fit(&mut self, width: usize) {
        self.height = match &mut self.body {
            Body::Text(text) => {
                text.fit(width.saturating_sub(self.kind.indent() + self.kind.margin()))
            }
            Body::Calls(_, lines) => lines.len(),
            Body::Change(change) => {
                change.fit(width);
                1 + change.rows().len()
            }
        };
    }

    fn content(&self, row: usize) -> Content<'_> {
        match &self.body {
            Body::Text(text) => text.content(row),
            Body::Calls(_, lines) => Content::Calls(&lines[row]),
            Body::Change(change) => match row.checked_sub(1) {
                None => Content::Head(change.head()),
                Some(row) => Content::Change(&change.rows()[row]),
            },
        }
    }

    /// What stands in `row`, in a number that is the same for every width.
    fn mark(&self, row: usize) -> usize {
        match &self.body {
            Body::Text(text) => text.rows[row].start,
            Body::Calls(..) => row,
            Body::Change(change) => change.line_at(row),
        }
    }

    /// The row that holds `mark`.
    fn row_of(&self, mark: usize) -> usize {
        let row = match &self.body {
            Body::Text(text) => {
                let after = text.rows.partition_point(|row| row.start <= mark);
                after.saturating_sub(1)
            }
            Body::Calls(..) => mark,
            Body::Change(change) => change.row_of(mark),
        };
        row.min(self.height - 1)
    }

    fn state(&self) -> State {
        match &self.body {
            Body::Calls(calls, _) if calls.is_running() => State::Running,
            Body::Calls(calls, _) if calls.has_only_failed() => State::Failed,
            _ if self.kind == Kind::Failed => State::Failed,
            _ => State::Done,
        }
    }
}

/// A text. It keeps its rows, and after new text only its last line is read again.
struct Text {
    whole: String,
    rows: Vec<Range<usize>>,
    /// The width and the text length that `rows` are for.
    made_for: (usize, usize),
    /// Where the last line starts, and how many rows stand before it.
    last_line: (usize, usize),
}

impl Text {
    fn new(whole: String) -> Self {
        Self {
            whole,
            rows: Vec::new(),
            made_for: (0, 0),
            last_line: (0, 0),
        }
    }

    /// Makes the rows and gives their number, without the empty ones at the end.
    fn fit(&mut self, columns: usize) -> usize {
        let made_for = (columns, self.whole.len());
        if self.made_for != made_for {
            if self.made_for.0 != columns {
                self.last_line = (0, 0);
            }
            self.made_for = made_for;
            let (mut at, before) = self.last_line;
            self.rows.truncate(before);
            for line in self.whole[at..].split('\n') {
                self.last_line = (at, self.rows.len());
                wrap(line, at, columns, &mut self.rows);
                at += line.len() + 1;
            }
        }
        let has_text = |row: &Range<usize>| !self.whole[row.clone()].trim().is_empty();
        self.rows.iter().rposition(has_text).map_or(0, |at| at + 1)
    }

    fn content(&self, row: usize) -> Content<'_> {
        let row = self.rows[row].clone();
        let is_line = row.start == 0 || self.whole.as_bytes()[row.start - 1] == b'\n';
        let text = &self.whole[row];
        Content::Text { text, is_line }
    }
}

/// How the work of a block goes. Its dot shows that.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum State {
    Running,
    Done,
    Failed,
}

/// What stands in one row.
#[derive(PartialEq, Eq, Debug)]
pub(super) enum Content<'a> {
    Text {
        text: &'a str,
        /// It starts a line of the text, and does not go on with one.
        is_line: bool,
    },
    Calls(&'a Line),
    /// The first row of a change.
    Head(Head<'a>),
    Change(&'a ChangeRow),
}

/// One row on the screen.
#[derive(PartialEq, Eq, Debug)]
pub(super) struct Row<'a> {
    pub(super) kind: Kind,
    pub(super) state: State,
    /// It is the first one of its block.
    pub(super) is_first: bool,
    /// It is in the last block of the conversation.
    pub(super) is_last: bool,
    pub(super) content: Content<'a>,
}

/// The conversation of one session.
pub(super) struct Talk {
    blocks: Vec<Block>,
    /// The next text of the model starts a block of its own.
    is_step_over: bool,
    /// Most lines of a change that show.
    change_max: usize,
    /// The first row in view. `None` follows the end.
    top: Option<usize>,
    /// Columns and rows of the view, and all rows, as last made.
    width: usize,
    page: usize,
    all: usize,
}

impl Talk {
    /// An empty one. Of a change it shows at most `change_max` lines.
    pub(super) fn new(change_max: usize) -> Self {
        Self {
            blocks: Vec::new(),
            is_step_over: false,
            change_max,
            top: None,
            width: 0,
            page: 0,
            all: 0,
        }
    }

    /// Takes all blocks away.
    pub(super) fn clear(&mut self) {
        *self = Self::new(self.change_max);
    }

    /// Adds a block. `text` is clean.
    pub(super) fn push(&mut self, kind: Kind, text: String) {
        let body = Body::Text(Text::new(text));
        self.blocks.push(Block::new(kind, body));
    }

    /// Adds the next piece of the answer.
    pub(super) fn answer(&mut self, piece: &str) {
        if let Some(Block {
            kind: Kind::Answer,
            body: Body::Text(text),
            ..
        }) = self.blocks.last_mut()
            && !self.is_step_over
        {
            text.whole.push_str(piece);
            return;
        }
        // Nothing stands above the first word.
        let piece = piece.trim_start_matches('\n');
        if !piece.is_empty() {
            self.push(Kind::Answer, piece.to_owned());
            self.is_step_over = false;
        }
    }

    /// A tool call starts to run.
    pub(super) fn start_call(&mut self, call: &ToolRun) {
        self.is_step_over = true;
        self.in_calls(|calls| calls.start(&call.name, &call.label));
    }

    /// A tool call ended. One that changed a file shows its lines.
    pub(super) fn end_call(&mut self, call: &mut ToolDone) {
        self.is_step_over = true;
        let has_started = self.end_started(call);
        if let Some(change) = call.change.take() {
            self.change(call, change);
        } else if !has_started {
            self.in_calls(|calls| calls.add_ended(call));
        }
    }

    /// Nothing runs any more.
    pub(super) fn stop_calls(&mut self) {
        for block in &mut self.blocks {
            if let Body::Calls(calls, lines) = &mut block.body
                && calls.is_running()
            {
                calls.stop();
                *lines = calls.lines().collect();
            }
        }
    }

    /// Ends the call where it started. False when no start told of it.
    fn end_started(&mut self, call: &ToolDone) -> bool {
        let mut blocks = self.blocks.iter_mut().enumerate().rev();
        let found = blocks.find_map(|(at, block)| match &mut block.body {
            Body::Calls(calls, lines) => Some((at, calls, lines)),
            _ => None,
        });
        let Some((at, calls, lines)) = found else {
            return false;
        };
        let has_started = calls.end_started(call);
        *lines = calls.lines().collect();
        if calls.is_empty() {
            self.blocks.remove(at);
        }
        has_started
    }

    /// Changes the block of calls at the end, or a new one.
    fn in_calls(&mut self, act: impl FnOnce(&mut Calls)) {
        if let Some(Block {
            body: Body::Calls(calls, lines),
            ..
        }) = self.blocks.last_mut()
        {
            act(calls);
            *lines = calls.lines().collect();
            return;
        }
        let mut calls = Calls::default();
        act(&mut calls);
        if !calls.is_empty() {
            let lines = calls.lines().collect();
            let body = Body::Calls(calls, lines);
            self.blocks.push(Block::new(Kind::Work, body));
        }
    }

    /// Adds a change to the block of its file, when that is the last one.
    fn change(&mut self, call: &ToolDone, change: FileChange) {
        match self.blocks.last_mut().map(|block| &mut block.body) {
            Some(Body::Change(last)) if last.is_of(&call.label) => last.add(change),
            _ => {
                let body = Body::Change(Change::new(call, change, self.change_max));
                self.blocks.push(Block::new(Kind::Work, body));
            }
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
        if let Some(Some((index, mark))) = reads {
            let block = self.placed().nth(index);
            let top = block.map(|(at, block)| at + block.row_of(mark));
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
                let row = Row {
                    kind: block.kind,
                    state: block.state(),
                    is_first: i == 0,
                    is_last,
                    content: block.content(i),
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

    /// The block at `row`, counted in those with rows, and what stands there.
    fn place_of(&self, row: usize) -> Option<(usize, usize)> {
        let mut placed = self.placed().enumerate();
        let found = placed.find(|(_, (at, block))| row < at + block.height);
        found.map(|(index, (at, block))| (index, block.mark(row.saturating_sub(at))))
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
pub(super) mod tests {
    use lazyrig_core::event::CallEnd;

    use super::*;
    use crate::calls::tests::ended;

    /// What stands in a row, as text.
    pub(in crate::tui) fn text_of(content: &Content<'_>) -> String {
        match content {
            Content::Text { text, .. } => (*text).to_owned(),
            Content::Calls(line) => line.text(),
            Content::Head(head) => format!(
                "{} {}{} +{} -{}",
                head.verb, head.path, head.changes, head.added, head.removed
            ),
            Content::Change(row) => format!("{}{}", row.lead, row.text),
        }
    }

    /// The rows in view. An empty one is a gap.
    fn seen(talk: &Talk) -> Vec<String> {
        let mut rows = vec![String::new(); talk.page];
        for (at, row) in talk.view() {
            text_of(&row.content).trim_end().clone_into(&mut rows[at]);
        }
        rows
    }

    #[test]
    fn an_answer_in_pieces_has_the_rows_of_the_whole_one() {
        let text = "\n\none two three four\n\n- five six seven\n\n";
        let want = ["one two", "three four", "", "- five six", "seven"];
        for size in [1, 3, 100] {
            let mut talk = Talk::new(40);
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
        let mut talk = Talk::new(40);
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
        assert_eq!((&*seen(&talk)[4], talk.below()), ("new", 0));
        assert_eq!(talk.top, None, "it follows again");
    }

    #[test]
    fn a_new_width_keeps_what_the_user_reads() {
        let mut talk = Talk::new(40);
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
        let mut talk = Talk::new(40);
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

    #[test]
    fn calls_and_changes_stand_in_the_order_they_came() {
        let run = |tool: &str, label: &str| ToolRun {
            name: tool.into(),
            label: label.into(),
        };
        let edit = || ToolDone {
            change: Some(FileChange {
                added: 1,
                removed: 0,
                lines: "   1 + x\n".into(),
                left: 0,
            }),
            ..ended("edit_file", "a.rs", CallEnd::Done)
        };
        let mut talk = Talk::new(40);
        talk.start_call(&run("read_file", "a.rs"));
        talk.end_call(&mut ended("read_file", "a.rs", CallEnd::Done));
        talk.start_call(&run("edit_file", "a.rs"));
        talk.fit(40, 8);
        assert_eq!(seen(&talk)[..2], ["Read a.rs", "Editing a.rs"]);
        for n in 0..2 {
            if n > 0 {
                talk.start_call(&run("edit_file", "a.rs"));
            }
            talk.end_call(&mut edit());
        }
        talk.start_call(&run("shell", "make"));
        talk.fit(40, 8);
        let last = talk.view().last().unwrap().1;
        assert_eq!(last.state, State::Running);
        talk.stop_calls();
        talk.fit(40, 8);
        let want = [
            "Read a.rs",
            "",
            "Updated a.rs · 2 changes +2 -0",
            "     1 + x",
            "       ⋯",
            "     1 + x",
            "",
            "Ran make · failed",
        ];
        assert_eq!(seen(&talk), want);
        assert_eq!(talk.view().last().unwrap().1.state, State::Failed);
    }
}
