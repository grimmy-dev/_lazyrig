//! Paints the [`Model`]. From the top: the conversation, what runs, the input or a question, the status line, and the
//! line with the keys and the clock. The places are those of the mock.

use std::time::Instant;

use lazyrig_core::event::{ApprovalRequest, CallEnd};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
};

use crate::{
    calls::words,
    live::{PICTURES, whole},
    panels::short,
};

use super::{
    background::{Focus, Group},
    change::{ChangeRow, Sign, add_rows},
    model::{Model, Now, Question, Stops, Subject, Turn},
    talk::{Content, Kind, Row, State},
    text::{clean, cut, drawn, rows, width},
    theme::Theme,
};

/// The smallest screen that has room for all parts of a question.
const MIN: (u16, u16) = (40, 17);
/// From this height on empty rows stand between the parts.
const ROOMY: u16 = 30;
/// Where the text starts, and how much stays free at the right.
const SIDE: u16 = 2;
/// Most rows and columns of a list.
const LIST_MAX: usize = 5;
const TABLE_MAX: usize = 112;
/// Columns of a name in a list with more to tell, of a time and of tokens.
const NAME: usize = 18;
const TIME: u16 = 11;
const TOKENS: u16 = 9;
/// Rows of an open output, when there is room.
const OUTPUT_MIN: u16 = 8;
/// Most columns of a branch.
const BRANCH_MAX: usize = 30;
/// Time a dot is on, and then off.
const BLINK: u128 = 500;

/// Draws all of it. Gives the place of the cursor when the input has it.
pub(super) fn draw(
    buf: &mut Buffer,
    model: &mut Model,
    theme: &Theme,
    now: &Now,
) -> Option<Position> {
    let area = buf.area;
    buf.set_style(area, Style::new().bg(theme.ground).fg(theme.text));
    model.is_too_small = area.width < MIN.0 || area.height < MIN.1;
    let mut pen = Pen { buf, theme };
    if model.is_too_small {
        let text = format!("lazyrig needs {} × {} cells", MIN.0, MIN.1);
        pen.put(0, 0, &text, theme.yellow);
        return None;
    }

    let air = u16::from(area.height >= ROOMY);
    // What is over the rows that the input can have: the conversation, the waiting line, the plan and the activity.
    let above = 6 + 4 * air;
    let status = area.height - 2 - air;
    pen.status_line(model, status);
    let waiting = model.questions.len().saturating_sub(1);
    if let Some(question) = model.questions.front_mut() {
        let notice = model.notice.as_ref().map(|notice| notice.text);
        let top = pen.question(question, waiting, notice, now, status);
        // One row stays free above the question.
        pen.talk(model, now, top - 1);
        pen.last_line(model, now, area.height - 1);
        return None;
    }

    let bottom = match model.jobs.focus() {
        Focus::List(group) => pen.list(model, group, now, status, status - above - 3),
        Focus::Output => pen.output(model, now, status, status - above - 3),
        Focus::Input | Focus::Count(_) => status,
    };
    let (top, cursor) = pen.input(model, bottom, bottom - above - 2);
    let waits = !model.jobs.waits_for().is_empty();
    let has_more = model.turn.is_some() || model.plan().is_some() || waits;
    let activity = top - 1 - if has_more { air } else { 0 };
    if let Some(turn) = &model.turn {
        pen.activity(turn, now, activity);
    }
    let mut end = activity;
    if waits || model.plan().is_some() {
        end -= air;
        if let Some((done, next)) = model.plan() {
            end -= 1;
            pen.plan(&done, next, end);
        }
        if waits {
            end -= 1;
            pen.waiting(model, now, end);
        }
        end -= air;
    }
    pen.talk(model, now, end);
    pen.notice(model, activity);
    pen.last_line(model, now, area.height - 1);
    (model.jobs.focus() == Focus::Input).then_some(cursor)
}

/// Writes on the screen in the colors of the theme.
struct Pen<'a> {
    buf: &'a mut Buffer,
    theme: &'a Theme,
}

impl Pen<'_> {
    /// Writes `text` and gives the column after it. What does not fit is cut.
    fn put(&mut self, x: u16, y: u16, text: &str, style: impl Into<Style>) -> u16 {
        let room = usize::from(self.right().saturating_sub(x));
        self.buf.set_stringn(x, y, drawn(text), room, style).0
    }

    /// Writes one piece after the other.
    fn put_all(&mut self, mut x: u16, y: u16, pieces: &[(&str, Color)]) -> u16 {
        for (text, color) in pieces {
            x = self.put(x, y, text, *color);
        }
        x
    }

    /// Writes `text` up to the right side. One that is too long is cut at its end.
    fn put_right(&mut self, y: u16, text: &str, color: Color) {
        let x = self.right().saturating_sub(SIDE + columns_of(text));
        self.put(x, y, text, color);
    }

    /// The column after the last one that text can use.
    fn right(&self) -> u16 {
        self.buf.area.width
    }

    /// Columns between the two sides.
    fn columns(&self) -> usize {
        usize::from(self.right() - 2 * SIDE)
    }

    fn fill(&mut self, x: u16, y: u16, columns: u16, rows: u16, ground: Color) {
        let area = Rect::new(x, y, columns, rows).intersection(self.buf.area);
        self.buf.set_style(area, Style::new().bg(ground));
    }

    /// A line from edge to edge, with how many rows are hidden behind it.
    fn rule(&mut self, y: u16, hidden: usize, arrow: char) {
        let line = "─".repeat(self.right().into());
        self.put(0, y, &line, self.theme.line);
        if hidden > 0 {
            let text = format!(" {arrow} {} ", more(hidden));
            let x = self.right() - 3 - columns_of(&text);
            self.put(x, y, &text, self.theme.muted);
        }
    }

    /// The tabs, the keys that work now, and the clock.
    fn last_line(&mut self, model: &Model, now: &Now, y: u16) {
        self.fill(0, y, self.right(), 1, self.theme.raised);
        let tabs = self.put(1, y, " main ", self.theme.tab());

        let keys = keys(model);
        // Three columns stand in front of each key, and in front of the clock.
        let size = |keys: &[(&str, &str)]| {
            let one = |(key, what): &(&str, &str)| 3 + columns_of(key) + 1 + columns_of(what);
            keys.iter().map(one).sum::<u16>()
        };
        let clock = model.hours.time_and_day(&now.local);
        let mut end = self.right() - 1;
        // The clock goes first, then the keys from the end.
        if tabs + size(keys) + 3 + columns_of(&clock) <= end {
            end -= columns_of(&clock);
            self.put(end, y, &clock, self.theme.faint);
            end -= 3;
        }
        let fits = |count: &usize| tabs + size(&keys[..*count]) <= end;
        let keys = &keys[..(0..=keys.len()).rev().find(fits).unwrap_or(0)];
        let mut x = end - size(keys);
        for (key, what) in keys {
            let (soft, faint) = (self.theme.soft, self.theme.faint);
            x = self.put_all(x + 3, y, &[(key, soft), (" ", faint), (what, faint)]);
        }
    }

    /// The model and its effort, the folder, the git branch, how much of the context is used, and what runs in the
    /// background.
    fn status_line(&mut self, model: &Model, y: u16) {
        let name = model.info.as_ref().map(|info| {
            // The provider is in `/model`.
            let model = info
                .model
                .split_once('/')
                .map_or(&*info.model, |(_, id)| id);
            format!("{model} {}", info.effort.name())
        });
        let branch = model.branch.as_ref().map(|branch| {
            let star = if branch.has_changes { "*" } else { "" };
            format!("{}{star}", cut(&clean(&branch.name), BRANCH_MAX))
        });
        let context = format!("ctx {}", tokens(model.context));
        let counts = Group::ALL.map(|group| match (model.jobs.count(group), group) {
            (0, _) => None,
            (count, Group::Agents) => Some(format!("{count} agent{}", plural(count))),
            (count, Group::Shells) => Some(format!("{count} shell{}", plural(count))),
            (count, Group::Servers) => Some(format!("{count} mcp")),
        });
        let mut parts = [name, Some(model.folder.clone()), branch, Some(context)];
        let size = |parts: &[Option<String>]| {
            let parts = parts.iter().flatten();
            parts.map(|part| width(part) + 3).sum::<usize>()
        };
        // On a narrow screen the folder goes first, then the branch. A count never goes.
        for part in [1, 2, 3, 0] {
            if size(&parts) + size(&counts) > usize::from(self.right() - 2) {
                parts[part] = None;
            }
        }
        let parts = parts.into_iter().flatten().map(|part| (part, None));
        let counts = counts.into_iter().zip(Group::ALL);
        let counts = counts.filter_map(|(part, group)| part.map(|part| (part, Some(group))));
        let focus = model.jobs.focus();
        let mut x = 1;
        for (i, (part, group)) in parts.chain(counts).enumerate() {
            if i > 0 {
                x = self.put(x, y, "┊", self.theme.line);
            }
            let is_marked = match (focus, group) {
                (Focus::Count(marked) | Focus::List(marked), Some(group)) => marked == group,
                (Focus::Output, Some(group)) => group == Group::Shells,
                _ => false,
            };
            x = if is_marked {
                let style = Style::new().fg(self.theme.bright).bg(self.theme.marked);
                self.put(x, y, &format!("›{part} "), style)
            } else {
                let color = group.map_or(self.theme.faint, |_| self.theme.dim_cyan);
                self.put(x, y, &format!(" {part} "), color)
            };
        }
    }

    /// The subagents and commands that run, and for how long the oldest one does.
    fn waiting(&mut self, model: &Model, now: &Now, y: u16) {
        let theme = self.theme;
        let (muted, text) = (theme.muted, theme.text);
        let agents = model.jobs.rows(Group::Agents);
        let shells = model.jobs.count(Group::Shells);
        let names = match &agents[..] {
            [] => String::new(),
            [one] => one.name.to_owned(),
            [one, two] => format!("{}, {}", one.name, two.name),
            many => format!("{} subagents", many.len()),
        };
        let commands = match (agents.is_empty(), shells) {
            (_, 0) => String::new(),
            (true, count) => format!("{count} shell{}", plural(count)),
            (false, count) => format!(" · {count} shell{}", plural(count)),
        };
        let oldest = model.jobs.waits_for().iter().map(|job| job.since).min();
        let time = oldest.map(|oldest| format!(" · {}", ran(now, oldest)));
        let rest = commands + &time.unwrap_or_default();
        // It moves only when something else on the screen does.
        let since = model.turn.as_ref().map(|turn| turn.since);
        let dot = if is_lit(since, now) { "●" } else { " " };
        let pieces = [(dot, theme.yellow), (" waiting for ", muted)];
        let x = self.put_all(SIDE, y, &pieces);
        let room = usize::from(self.right() - SIDE - x).saturating_sub(width(&rest));
        self.put_all(x, y, &[(&cut(&names, room), text), (&rest, muted)]);
    }

    /// The list of a group, right above `bottom` and at most `max` rows high. Gives its first row.
    fn list(&mut self, model: &Model, group: Group, now: &Now, bottom: u16, max: u16) -> u16 {
        let theme = self.theme;
        let (rows, marked) = (model.jobs.rows(group), model.jobs.marked());
        // The names of the lists, and an empty row on both sides of the rows.
        let shown = rows.len().min(LIST_MAX).min(usize::from(max - 3));
        let top = bottom - 3 - count(shown);
        let mut x = SIDE;
        for other in Group::ALL {
            let style = if other == group {
                theme.tab()
            } else {
                Style::new().fg(theme.muted).bg(theme.surface)
            };
            x = self.put(x, top, &format!(" {} ", other.name()), style) + 1;
        }
        // The marked row is always in view.
        let first = (marked + 1).saturating_sub(shown);
        if rows.len() > shown {
            self.put_right(
                top,
                &format!("{} of {}", marked + 1, rows.len()),
                theme.muted,
            );
        }

        let columns = (self.columns() + 2).min(TABLE_MAX);
        for (y, (i, row)) in (top + 2..).zip(rows.iter().enumerate().skip(first).take(shown)) {
            let color = if i == marked {
                self.fill(1, y, count(columns), 1, theme.marked);
                self.put(SIDE, y, "›", theme.primary);
                theme.bright
            } else {
                theme.text
            };
            // From the right: the tokens, the time, and then what has room.
            let mut end = count(columns);
            if let Some(used) = row.tokens {
                let used = format!("↓{}", tokens(used));
                self.put(end - columns_of(&used), y, &used, theme.muted);
                end -= TOKENS;
            }
            if let Some(since) = row.since {
                let time = ran(now, since);
                self.put(end - columns_of(&time), y, &time, theme.muted);
                end -= TIME;
            }
            let x = self.put(SIDE + 2, y, "● ", theme.cyan);
            let room = usize::from(end.saturating_sub(x));
            let has_detail = !row.detail.is_empty() && room > 2 * NAME;
            let name = cut(row.name, if has_detail { NAME } else { room });
            self.put(x, y, &name, color);
            if has_detail {
                let detail = cut(&row.detail, room - NAME - 2);
                self.put(x + count(NAME) + 2, y, &detail, theme.muted);
            }
        }
        top
    }

    /// The end of what a command printed, right above `bottom` and at most `max` rows high. Gives its first row.
    fn output(&mut self, model: &Model, now: &Now, bottom: u16, max: u16) -> u16 {
        let theme = self.theme;
        let Some(output) = model.jobs.output() else {
            return bottom;
        };
        let text = match output.text.as_deref() {
            None => "",
            Some("") => "nothing printed yet",
            Some(text) => text.trim_end(),
        };
        // The command, and an empty row on both sides of the text.
        let high = (self.buf.area.height * 4 / 10)
            .min(max)
            .max(OUTPUT_MIN.min(max));
        let all = count(text.lines().count());
        let height = (all + 3).clamp(OUTPUT_MIN.min(max), high);
        let top = bottom - height;
        let (state, color) = match &output.end {
            None => (format!("running {}", ran(now, output.since)), theme.cyan),
            Some(how) => (how.to_string(), theme.muted),
        };
        let room = self.columns().saturating_sub(width(&state) + 2);
        let strong = Style::new().fg(theme.bright).add_modifier(Modifier::BOLD);
        let x = self.put(SIDE, top, &cut(&output.command, room), strong);
        let x = self.put(x, top, &format!("  {state}"), color);
        let started = now.at.saturating_duration_since(output.since);
        if let Ok(started) = now.local.checked_sub(started) {
            let text = format!("  since {}", model.hours.time(&started));
            if x + columns_of(&text) <= self.right() - SIDE {
                self.put(x, top, &text, theme.muted);
            }
        }
        let skipped = all.saturating_sub(height - 3);
        for (y, line) in (top + 2..).zip(text.lines().skip(skipped.into())) {
            let line = cut(line, self.columns() - 2);
            self.put(SIDE + 2, y, &line, theme.muted);
        }
        top
    }

    /// The input with its two rules, the lower one right above `bottom`, and at most `max` rows of text. Gives the row of the upper one, and the
    /// place of the cursor.
    fn input(&mut self, model: &mut Model, bottom: u16, max: u16) -> (u16, Position) {
        // `› ` stands in front of the text.
        let x = SIDE + 2;
        model.columns = self.columns() - 2;
        let most = if self.buf.area.height < ROOMY { 6 } else { 10 };
        let view = model.input.view(model.columns, most.min(max.into()));
        let height = count(view.rows.len());
        let top = bottom - height - 2;
        self.rule(top, view.above, '↑');
        self.rule(bottom - 1, view.below, '↓');
        self.put(SIDE, top + 1, "›", self.theme.primary);
        if model.input.text().is_empty() {
            let hint = if model.turn.is_some() {
                "Write the next message · esc stops the turn"
            } else {
                "Ask anything · / commands · @ files"
            };
            // The cursor stands in front of it.
            self.put(x + 2, top + 1, hint, self.theme.faint);
        }
        for (y, row) in (top + 1..).zip(view.rows) {
            self.put(x, y, &model.input.text()[row], self.theme.text);
        }
        let (column, row) = view.cursor;
        // Spaces at the end of a row can stand over the edge.
        let column = count(column.min(model.columns));
        (top, Position::new(x + column, top + 1 + count(row)))
    }

    /// How far the plan is, and what comes next.
    fn plan(&mut self, done: &str, next: &str, y: u16) {
        let (muted, text) = (self.theme.muted, self.theme.text);
        let x = self.put_all(SIDE + 2, y, &[(done, muted), (" · ", muted)]);
        let next = cut(next, usize::from(self.right() - SIDE - x));
        self.put(x, y, &next, text);
    }

    /// What the turn does, for how long, and how to stop it.
    fn activity(&mut self, turn: &Turn, now: &Now, y: u16) {
        let Theme {
            primary,
            bright,
            muted,
            yellow,
            ..
        } = *self.theme;
        let ran = now.at.saturating_duration_since(turn.since);
        let picture = ran.as_millis() / 80 % PICTURES.len() as u128;
        let picture = PICTURES[usize::try_from(picture).unwrap_or(0)].to_string();
        let x = self.put_all(
            SIDE,
            y,
            &[
                (&picture, primary),
                (" ", muted),
                (turn.doing(), bright),
                (&format!(" {}", whole(ran)), muted),
            ],
        );
        if turn.is_stopping {
            return;
        }
        let x = match &turn.retry {
            Some(retry) => {
                let wait = whole(retry.at.saturating_duration_since(now.at));
                let text = format!("retry {} in {wait}, {}", retry.attempt, retry.why);
                self.put_all(x, y, &[(" · ", muted), (&text, yellow)])
            }
            None => self.put(x, y, &format!(" · ↓{}", tokens(turn.tokens)), muted),
        };
        self.put_all(x, y, &[(" · ", muted), ("esc", primary), (" stops", muted)]);
    }

    /// At the right: what lazyrig says for a moment, or how far the end of the conversation is.
    fn notice(&mut self, model: &Model, y: u16) {
        let below = model.talk.below();
        let (text, color) = match &model.notice {
            Some(notice) => (notice.text.to_owned(), self.theme.yellow),
            None if below > 0 => (format!("↓ {}", more(below)), self.theme.muted),
            None => return,
        };
        // It covers what stands there, with two empty columns in front.
        self.put_right(y, &format!("  {text}"), color);
    }

    /// The conversation, from the second row to the one before the row above `end`.
    fn talk(&mut self, model: &mut Model, now: &Now, end: u16) {
        let columns = count(self.columns());
        let since = model.turn.as_ref().map(|turn| turn.since);
        // A turn that waits for the user does not move.
        let waits = !model.questions.is_empty();
        let is_lit = waits || is_lit(since, now);
        model.talk.fit(columns.into(), usize::from(end - 2));
        for (y, row) in model.talk.view() {
            let y = 1 + count(y);
            let x = SIDE + count(row.kind.indent());
            let is_running = row.state == State::Running
                || row.kind == Kind::Answer && row.is_last && since.is_some();
            let (lead, lead_color) = match row.kind {
                Kind::Answer | Kind::Work if is_running => {
                    (if is_lit { "●" } else { " " }, self.theme.primary)
                }
                Kind::Answer | Kind::Work | Kind::Failed => match row.state {
                    State::Failed => ("●", self.theme.red),
                    _ => ("●", self.theme.done),
                },
                Kind::Stopped => ("  ⎿", self.theme.faint),
                _ => ("", self.theme.text),
            };
            if row.kind == Kind::User {
                self.fill(SIDE, y, columns, 1, self.theme.surface);
            }
            if row.is_first {
                self.put(SIDE, y, lead, lead_color);
            }
            self.row(x, y, &row);
        }
    }

    fn row(&mut self, x: u16, y: u16, row: &Row<'_>) {
        let theme = self.theme;
        let room = usize::from(self.right() - SIDE - x);
        match &row.content {
            Content::Text { text, is_line } => self.text(x, y, row, text, *is_line),
            Content::Calls(line) => {
                let problems = line.problems.iter().map(|(_, text)| width(text));
                let room = room.saturating_sub(problems.sum::<usize>() + width(line.verb) + 1);
                let what = cut(&line.what, room);
                let what = [(" ", theme.muted), (&*what, theme.muted)];
                let x = self.put(x, y, line.verb, theme.text);
                let mut x = self.put_all(x, y, &what);
                for (end, text) in &line.problems {
                    let color = match end {
                        CallEnd::Failed => theme.red,
                        _ => theme.yellow,
                    };
                    x = self.put(x, y, text, color);
                }
            }
            Content::Head(head) => {
                let added = format!(" +{}", head.added);
                let removed = format!(" −{}", head.removed);
                let rest = [head.verb, " ", &head.changes, &added, &removed];
                let rest = rest.map(width).iter().sum();
                let path = cut(head.path, room.saturating_sub(rest));
                let pieces = [
                    (head.verb, theme.text),
                    (" ", theme.text),
                    (&*path, theme.text),
                    (&*head.changes, theme.text),
                    (&*added, theme.green),
                    (&*removed, theme.red),
                ];
                self.put_all(x, y, &pieces);
            }
            Content::Change(change) => {
                // It has its own space in front.
                let (color, ground) = self.colors_of(change.sign, theme.ground);
                self.change_row(change, y, color, ground);
            }
        }
    }

    /// The color of a row of a change, and the one under it.
    fn colors_of(&self, sign: Sign, ground: Color) -> (Color, Color) {
        let theme = self.theme;
        match sign {
            Sign::Added => (theme.green, theme.added_ground),
            Sign::Removed => (theme.red, theme.removed_ground),
            Sign::Same => (theme.muted, ground),
            Sign::Between | Sign::Left => (theme.faint, ground),
        }
    }

    fn change_row(&mut self, row: &ChangeRow, y: u16, color: Color, ground: Color) {
        self.fill(SIDE + 2, y, count(self.columns()) - 2, 1, ground);
        let x = self.put(SIDE, y, &row.lead, self.theme.faint);
        self.put(x, y, &row.text, color);
    }

    fn text(&mut self, x: u16, y: u16, row: &Row<'_>, text: &str, is_line: bool) {
        let theme = self.theme;
        let color = match row.kind {
            Kind::Done => theme.muted,
            Kind::Warning | Kind::Stopped => theme.yellow,
            Kind::Failed => theme.red,
            Kind::Told if row.is_first => theme.soft,
            Kind::Told | Kind::User | Kind::Answer | Kind::Work => theme.text,
            Kind::Header => {
                // The name, then the detail.
                let name = if is_line { text.find(' ') } else { Some(0) };
                let (name, rest) = text.split_at(name.unwrap_or(text.len()));
                let style = Style::new().fg(theme.bright).add_modifier(Modifier::BOLD);
                let x = self.put(x, y, name, style);
                self.put(x, y, rest, theme.muted);
                return;
            }
        };
        self.put(x, y, text, color);
    }

    /// A question, right above `bottom`, with how many more wait. Gives its first row. All of it can be read: what
    /// does not fit scrolls.
    fn question(
        &mut self,
        question: &mut Question,
        waiting: usize,
        notice: Option<&str>,
        now: &Now,
        bottom: u16,
    ) -> u16 {
        let theme = self.theme;
        let (title, body, texts) = match &question.subject {
            Subject::Call { who, request, .. } => {
                let (title, in_title) = self.title(request, who.as_deref());
                let texts = [&*always(request), "Yes", "No"].map(str::to_owned);
                (title, self.body(request, in_title), texts)
            }
            Subject::Close(stops) => {
                let them = if stops.len() == 1 { "it" } else { "them" };
                let yes = format!("Yes, stop {them} and close");
                let texts = [String::new(), yes, "No, stay".to_owned()];
                (self.closing_title(), self.closing_body(stops, now), texts)
            }
        };
        let choices = question.choices();
        let texts = &texts[texts.len() - choices.len()..];

        // Around the body: title, answers, keys, and the empty rows between them.
        // The body has two rows or more: the last one can say that there is more.
        let fixed = 7 + count(choices.len());
        let max = (self.buf.area.height * 6 / 10).clamp(fixed + 2, bottom - 3);
        let shown = body.len().min(usize::from(max - fixed));
        question.page = shown.saturating_sub(1).max(1);
        question.is_long = shown < body.len();
        question.top = question.top.min(body.len() - shown);
        let below = body.len() - shown - question.top;

        // On a small screen the line about the others takes the empty first row.
        let extra = u16::from(waiting > 0 && self.buf.area.height >= ROOMY);
        let height = fixed + count(shown) + extra;
        let top = bottom - height;
        self.fill(0, top, self.right(), height, theme.surface);
        if waiting > 0 {
            self.put(
                SIDE,
                top + extra,
                &format!("+{waiting} more wait"),
                theme.muted,
            );
        }
        let mut y = top + extra + 1;
        let mut x = SIDE;
        for (text, style) in &title {
            x = self.put(x, y, text, *style);
        }
        y += 2;
        for (i, row) in body.iter().skip(question.top).take(shown).enumerate() {
            if below > 0 && i + 1 == shown {
                let text = format!("… {} · pgdn", more(below + 1));
                self.put(SIDE + 7, y, &text, theme.yellow);
            } else {
                self.fill(SIDE + 2, y, count(self.columns()) - 2, 1, row.ground);
                let mut x = SIDE;
                for (text, color) in &row.pieces {
                    x = self.put(x, y, text, *color);
                }
            }
            y += 1;
        }
        y += 1;
        for (i, ((key, _), text)) in choices.iter().zip(texts).enumerate() {
            let (mark, color) = if i == question.marked {
                self.fill(SIDE, y, count(self.columns()), 1, theme.marked);
                ("› ", theme.bright)
            } else {
                ("  ", theme.text)
            };
            let key = format!("{key}  ");
            let x = self.put_all(SIDE, y, &[(mark, theme.primary), (&key, theme.primary)]);
            let text = cut(text, usize::from(self.right() - SIDE - x));
            self.put(x, y, &text, color);
            y += 1;
        }
        let no = match question.subject {
            Subject::Call { .. } if waiting > 0 => " no to all",
            Subject::Call { .. } => " no",
            Subject::Close(_) => " stay",
        };
        let (key, muted) = (theme.primary, theme.muted);
        let keys = [
            ("⏎", key),
            (" confirm   ", muted),
            ("esc", key),
            (no, muted),
        ];
        self.put_all(SIDE, y + 1, &keys);
        if let Some(text) = notice {
            self.put_right(y + 1, &format!("  {text}"), theme.yellow);
        }
        top
    }

    /// The title of what asks for care.
    fn strong(&self) -> Style {
        Style::new()
            .fg(self.theme.yellow)
            .add_modifier(Modifier::BOLD)
    }

    fn closing_title(&self) -> Vec<(String, Style)> {
        vec![
            ("Close lazyrig?".to_owned(), self.strong()),
            ("  this stops".to_owned(), self.theme.muted.into()),
        ]
    }

    /// What stops, each with its kind.
    fn closing_body(&self, stops: &[Stops], now: &Now) -> Vec<BodyRow> {
        let theme = self.theme;
        let room = self.columns().saturating_sub(4);
        let row = |stops: &Stops| {
            let gap = if stops.kind.is_empty() { "" } else { " " };
            let rest = format!("{gap}{} · {}", stops.kind, ran(now, stops.since));
            let what = cut(&stops.what, room.saturating_sub(width(&rest)));
            BodyRow {
                pieces: vec![
                    ("  ● ".to_owned(), theme.cyan),
                    (what.into_owned(), theme.text),
                    (rest, theme.muted),
                ],
                ground: theme.surface,
            }
        };
        stops.iter().map(row).collect()
    }

    /// The first line of a question, and whether it has room for what the call works on.
    fn title(&self, request: &ApprovalRequest, who: Option<&str>) -> (Vec<(String, Style)>, bool) {
        let theme = self.theme;
        let what = words(&request.tool).map_or(&*request.tool, |words| words.ask);
        let mut after = Vec::new();
        if let Some(change) = &request.change {
            after.push((format!("  +{}", change.added), theme.green.into()));
            after.push((format!(" −{}", change.removed), theme.red.into()));
        }
        after.push((format!("  {}", request.why), theme.muted.into()));
        if let Some(who) = who {
            after.push((format!("  for {who}"), theme.text.into()));
        }

        let size: usize = after.iter().map(|(text, _)| width(text)).sum();
        let whole = format!("{what} {}", request.target);
        let fits = !request.target.contains('\n') && width(&whole) + size <= self.columns();
        let in_title = fits && &*request.tool != "shell";
        let first = match (in_title, &*request.tool) {
            (true, _) => whole,
            (false, "shell") => "Run a command".to_owned(),
            (false, _) => what.to_owned(),
        };
        let mut title = vec![(first, self.strong())];
        title.extend(after);
        (title, in_title)
    }

    /// What the call works on, when the title has no room for it, then what it changes.
    fn body(&self, request: &ApprovalRequest, in_title: bool) -> Vec<BodyRow> {
        let theme = self.theme;
        let mut body = Vec::new();
        if !in_title {
            self.wrap(
                &mut body,
                "  $ ",
                &request.target,
                theme.bright,
                theme.surface,
            );
        }
        if let Some(change) = &request.change {
            if !in_title {
                self.wrap(&mut body, "", "", theme.text, theme.surface);
            }
            let mut rows = Vec::new();
            add_rows(&change.lines, self.columns(), &mut rows);
            body.extend(rows.into_iter().map(
                |ChangeRow {
                     sign, lead, text, ..
                 }| {
                    let (color, ground) = self.colors_of(sign, theme.surface);
                    BodyRow {
                        pieces: vec![(lead, theme.faint), (text, color)],
                        ground,
                    }
                },
            ));
            if change.left > 0 {
                let text = format!("{} that lazyrig does not show", more(change.left));
                self.wrap(&mut body, "  ⎿ ", &text, theme.yellow, theme.surface);
            }
        }
        body
    }

    /// Adds `text` in as many rows as it needs, with `lead` in front of the first one.
    fn wrap(&self, body: &mut Vec<BodyRow>, lead: &str, text: &str, color: Color, ground: Color) {
        let indent = width(lead);
        for (i, row) in rows(text, self.columns() - indent).into_iter().enumerate() {
            let lead = if i == 0 {
                lead.to_owned()
            } else {
                " ".repeat(indent)
            };
            let text = text[row].to_owned();
            body.push(BodyRow {
                pieces: vec![(lead, self.theme.faint), (text, color)],
                ground,
            });
        }
    }
}

/// The keys that work now.
fn keys(model: &Model) -> &'static [(&'static str, &'static str)] {
    if let Some(question) = model.questions.front() {
        return if question.is_long {
            &[("pgup pgdn", "scroll"), ("ctrl-c", "quit")]
        } else {
            &[("ctrl-c", "quit")]
        };
    }
    let is_over = model
        .jobs
        .output()
        .is_some_and(|output| output.end.is_some());
    match (model.jobs.focus(), &model.turn) {
        (Focus::Count(_), _) => &[("⏎", "open list"), ("←→", "next"), ("esc", "input")],
        (Focus::List(Group::Agents), _) => &[("↑↓", "select"), ("x", "stop"), ("esc", "back")],
        (Focus::List(Group::Shells), _) => &[
            ("↑↓", "select"),
            ("⏎", "output"),
            ("x", "stop"),
            ("esc", "back"),
        ],
        (Focus::List(Group::Servers), _) => &[("←→", "other lists"), ("esc", "back")],
        (Focus::Output, _) if is_over => &[("esc", "back")],
        (Focus::Output, _) => &[("x", "stop"), ("esc", "back")],
        (Focus::Input, Some(_)) => &[("esc", "stop"), ("pgup", "scroll"), ("ctrl-c", "quit")],
        (Focus::Input, None) => &[
            // shift-⏎ does it too, but not in every terminal.
            ("ctrl-j", "new line"),
            ("pgup", "scroll"),
            ("ctrl-c", "quit"),
        ],
    }
}

/// One row between the title of a question and its answers.
struct BodyRow {
    /// What stands there, each piece in its color.
    pieces: Vec<(String, Color)>,
    ground: Color,
}

/// What an "always" to this call covers, in words.
fn always(request: &ApprovalRequest) -> String {
    let target = &request.target;
    match &*request.tool {
        "edit_file" => format!("Always allow edits of {target}"),
        "write_file" => format!("Always allow writes to {target}"),
        "read_file" => format!("Always allow reads of {target}"),
        "shell" => "Always allow this exact command".to_owned(),
        "fetch_url" => "Always allow this exact URL".to_owned(),
        // Wider than what stands in the question.
        "call_mcp_tool" => "Always allow, with any input".to_owned(),
        _ => "Always allow this".to_owned(),
    }
}

/// For how long something runs.
fn ran(now: &Now, since: Instant) -> String {
    whole(now.at.saturating_duration_since(since))
}

/// Whether a dot that blinks shows now. With nothing that runs it stays.
fn is_lit(since: Option<Instant>, now: &Now) -> bool {
    since.is_none_or(|since| {
        let ran = now.at.saturating_duration_since(since);
        (ran.as_millis() / BLINK).is_multiple_of(2)
    })
}

/// The end of a word for that many.
fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// `1.2K`, and `48K` with no zero behind it.
fn tokens(count: u64) -> String {
    short(count).replace(".0", "")
}

/// `1 more line`, `3 more lines`.
fn more(count: usize) -> String {
    format!("{count} more line{}", plural(count))
}

fn columns_of(text: &str) -> u16 {
    count(width(text))
}

/// A number of cells. None is over the size of the screen, which is a `u16` itself.
fn count(cells: usize) -> u16 {
    u16::try_from(cells).unwrap_or(u16::MAX)
}

#[cfg(test)]
mod tests {
    use lazyrig_core::{
        event::{CallEnd, EventKind, FileChange, ToolDone, ToolRun},
        id::{JobId, SubagentId, ToolId},
        ledger::TodoItem,
        prompt::Running,
        provider::Effort,
        status::Status,
    };

    use super::*;
    use crate::{
        calls::tests::ended,
        protocol::{Background, Branch, ModelInfo},
        tui::{
            model::{
                Edit, Effect, Press,
                tests::{asks, ends, later, model, of_session, type_in},
            },
            theme::Depth,
        },
    };

    /// The screen as text, with no spaces at the end of a row.
    fn screen(model: &mut Model, now: &Now, (width, height): (u16, u16)) -> Vec<String> {
        let mut buf = Buffer::empty(Rect::new(0, 0, width, height));
        draw(&mut buf, model, &Theme::new(Depth::Full, false), now);
        let row = |y| (0..width).map(|x| buf[(x, y)].symbol()).collect::<String>();
        let rows = (0..height).map(|y| row(y).trim_end().to_owned());
        rows.collect()
    }

    fn ready() -> Model {
        let mut model = model();
        model.info = Some(ModelInfo {
            model: "p/m1".into(),
            effort: Effort::High,
            providers: Vec::new(),
        });
        model
    }

    #[test]
    fn a_turn_stands_where_the_mock_has_it() {
        let start = Instant::now();
        let now = later(start, 0);
        let mut model = ready();
        type_in(
            &mut model,
            "Is the parser right when the input is empty?",
            &now,
        );
        model.press(Press::Enter, &now);
        let text = "It gives an empty tree. I look at the lexer.";
        model.event(of_session(EventKind::Text(text.into())), &now);
        let rule = "─".repeat(44);
        let bottom = " m1 high ┊ parser ┊ ctx 0";
        let want = [
            "",
            "  lazyrig 0.1.0 · p/m1 high · /help",
            "",
            "   Is the parser right when the input is",
            "   empty?",
            "",
            "  ● It gives an empty tree. I look at the",
            "    lexer.",
            "",
            "",
            "",
            "  ⠋ Pondering 2s · ↓0 · esc stops",
            &rule,
            "  ›   Write the next message · esc stops the",
            &rule,
            &format!(" {bottom}"),
        ];
        let mut got = screen(&mut model, &later(start, 2400), (44, 17));
        // The last row shows as many keys as fit.
        let last = got.pop().unwrap();
        assert!(
            last.starts_with("  main ") && last.ends_with("esc stop   pgup scroll"),
            "{last:?}"
        );
        assert_eq!(got, want);

        model.event(ends(Status::Closed), &now);
        let got = screen(&mut model, &now, (80, 30));
        let end = got[7..].iter().map(|row| &**row).collect::<Vec<_>>();
        assert_eq!(end[0], "    * Done in 42s · 10:42 AM");
        let rule = "─".repeat(80);
        let want = [
            &rule,
            "  ›   Ask anything · / commands · @ files",
            &rule,
            "  m1 high ┊ parser ┊ ctx 0",
            "",
        ];
        assert_eq!(end[17..22], want);
        assert!(
            end[22].ends_with("ctrl-c quit   10:42 AM Fri 1"),
            "{}",
            end[22]
        );
    }

    #[test]
    fn a_change_and_the_plan_stand_where_the_mock_has_them() {
        let start = Instant::now();
        let now = later(start, 0);
        let mut model = ready();
        type_in(&mut model, "Fix it", &now);
        model.press(Press::Enter, &now);
        let run = ToolRun {
            name: "shell".into(),
            label: "cargo test -p parser --all-features --no-fail-fast".into(),
        };
        let edit = ToolDone {
            change: Some(FileChange {
                added: 1,
                removed: 1,
                lines: "  12 - old\n  12 + new\n".into(),
                left: 0,
            }),
            ..ended("edit_file", "src/parser.rs", CallEnd::Done)
        };
        let step = |text: &str, done| TodoItem {
            text: text.into(),
            done,
        };
        let steps = [step("Find it", true), step("Run the parser tests", false)];
        for kind in [
            EventKind::Tool(Box::new(edit)),
            EventKind::ToolStart(Box::new(run)),
            EventKind::Todo(steps.into()),
        ] {
            model.event(of_session(kind), &now);
        }
        let got = screen(&mut model, &now, (44, 32));
        let want = [
            "  ● Edited src/parser.rs +1 −1",
            "      12 - old",
            "      12 + new",
            "",
            "  ● Running cargo test -p parser --all-fe…",
        ];
        assert_eq!(got[5..10], want);
        let want = [
            "",
            "",
            "    plan 1/2 · Run the parser tests",
            "",
            "  ⠋ Pondering 0s · ↓0 · esc stops",
            "",
        ];
        assert_eq!(got[20..26], want);
        // All parts fit on the smallest screen too.
        screen(&mut model, &now, MIN);
    }

    #[test]
    fn all_of_a_question_can_be_read_on_any_screen() {
        let start = Instant::now();
        let now = later(start, 0);
        let lines: String = (1..=40)
            .flat_map(|n| ["step ".to_owned(), n.to_string(), "\n".to_owned()])
            .collect();
        let change = FileChange {
            added: 1,
            removed: 1,
            lines: "   1 - old\n   1 + new\n".into(),
            left: 7,
        };
        for size in [(40, 17), (80, 24), (120, 32), (160, 44)] {
            let mut model = ready();
            let mut question = asks(1, &lines);
            if let EventKind::Approval(_, request) = &mut question.kind {
                request.change = Some(change.clone());
            }
            model.event(question, &now);
            model.event(asks(2, "ls"), &now);
            let mut seen = String::new();
            for _ in 0..60 {
                seen += &screen(&mut model, &now, size).join("\n");
                model.press(Press::PageDown, &now);
            }
            for n in 1..=40 {
                assert!(
                    seen.contains(&format!("step {n}\n")),
                    "step {n} at {size:?}"
                );
            }
            for part in [
                "Run a command",
                "deletes files",
                "1 - old",
                "1 + new",
                "7 more lines that",
                "+1 more wait",
                "Always allow this exact command",
                "› y  Yes",
                "esc no to all",
                "pgdn",
            ] {
                assert!(seen.contains(part), "{part} at {size:?}");
            }
        }

        // A notice fits beside it, and beside the input.
        let mut model = ready();
        model.press(Press::Paste("x".repeat(300 << 10)), &now);
        for question in [None, Some(asks(1, "rm x"))] {
            if let Some(question) = question {
                model.event(question, &now);
            }
            let got = screen(&mut model, &now, (40, 17)).join("\n");
            assert!(got.contains("  too long, name a file with @"), "{got}");
        }

        // With no room to read it, a yes does not count.
        let mut model = ready();
        model.event(asks(1, "rm x"), &now);
        let got = screen(&mut model, &now, (40, 16));
        assert_eq!(got[0], "lazyrig needs 40 × 17 cells");
        let blind = model.press(Press::Char('y'), &later(start, 9000));
        assert!(matches!(blind, Effect::None));
    }

    #[test]
    fn a_long_path_is_never_cut_out_of_a_question() {
        let now = later(Instant::now(), 0);
        let path = format!("src/{}/end.rs", "deep/".repeat(30));
        let mut question = asks(1, &path);
        if let EventKind::Approval(_, request) = &mut question.kind {
            request.tool = "write_file".into();
        }
        let mut model = ready();
        model.event(question, &now);
        let shown = screen(&mut model, &now, (80, 24)).join("");
        let shown: String = shown.split_whitespace().collect();
        assert!(shown.contains(&path), "{shown}");
    }

    #[test]
    fn closing_names_what_stops() {
        let now = later(Instant::now(), 0);
        let job = |id: &str, label: &str| Running {
            id: id.parse().unwrap(),
            label: label.into(),
            since: now.at,
        };
        let mut model = ready();
        let jobs = vec![
            job("sa000001", "cli-callers"),
            job("t0000001", "cargo watch -x check"),
        ];
        model.close(jobs, &now);
        let got = screen(&mut model, &now, (60, 30));
        let want = [
            "",
            "  Close lazyrig?  this stops",
            "",
            "    ● cli-callers subagent · 0s",
            "    ● cargo watch -x check shell · 0s",
            "",
            "    y  Yes, stop them and close",
            "  › n  No, stay",
            "",
            "  ⏎ confirm   esc stay",
            "",
            "  m1 high ┊ parser ┊ ctx 0",
        ];
        assert_eq!(got[16..28], want);
    }

    #[test]
    fn background_work_stands_where_the_mock_has_it() {
        let start = Instant::now();
        let now = later(start, 124_000);
        let id: SubagentId = "sa000001".parse().unwrap();
        let job = |id: JobId, label: &str| Running {
            id,
            label: label.into(),
            since: start,
        };
        let watch: ToolId = "t0000001".parse().unwrap();
        let background = Background {
            jobs: vec![
                job(JobId::Subagent(id), "cli-callers"),
                job(JobId::Shell(watch), "cargo watch -x check"),
                job(JobId::Shell("t0000002".parse().unwrap()), "npm run dev"),
            ],
            servers: vec![("github".into(), Some(12))],
        };
        let mut model = ready();
        model.branch = Some(Branch {
            name: "fix/input".into(),
            has_changes: true,
        });
        let name = "cli-callers".into();
        model.event(of_session(EventKind::SubagentStart { id, name }), &now);
        model.set_background(background, &now);
        let got = screen(&mut model, &now, (80, 30));
        assert_eq!(got[20], "  ● waiting for cli-callers · 2 shells · 2m 04s");
        let counts = "ctx 0 ┊ 1 agent ┊ 2 shells ┊ 1 mcp";
        assert_eq!(
            got[27],
            format!("  m1 high ┊ parser ┊ fix/input* ┊ {counts}")
        );

        let down = Press::Edit(Edit::Down);
        for key in [&down, &Press::Edit(Edit::Right), &Press::Enter, &down] {
            model.press(key.clone(), &now);
        }
        let got = screen(&mut model, &now, (60, 30));
        let want = [
            "   agents   shells   mcp",
            "",
            // The time ends where the text does, two columns from the edge.
            &format!("    {:<48}2m 04s", "● cargo watch -x check"),
            &format!("  › {:<48}2m 04s", "● npm run dev"),
            "",
            "  m1 high ┊ ctx 0 ┊ 1 agent ┊›2 shells ┊ 1 mcp",
        ];
        assert_eq!(got[22..28], want);
        assert!(
            got[29].contains("⏎ output   x stop   esc back"),
            "{}",
            got[29]
        );

        model.press(Press::Edit(Edit::Up), &now);
        model.press(Press::Enter, &now);
        let lines: String = (1..=40)
            .flat_map(|n| [n.to_string(), "\n".to_owned()])
            .collect();
        model.jobs.set_output(watch, Ok(Some(lines)));
        let got = screen(&mut model, &now, (80, 30));
        assert_eq!(
            got[15],
            "  cargo watch -x check  running 2m 04s  since 10:39 AM"
        );
        assert_eq!((&*got[17], &*got[25]), ("    32", "    40"));
        // Each place fits on the smallest screen too, below a long text with a turn and a plan.
        for _ in 0..3 {
            model.press(Press::Escape, &now);
        }
        assert_eq!(model.jobs.focus(), Focus::Input);
        let step = TodoItem {
            text: "a".into(),
            done: false,
        };
        model.event(of_session(EventKind::Todo([step].into())), &now);
        type_in(&mut model, "go", &now);
        model.press(Press::Enter, &now);
        model.press(Press::Paste("a\n".repeat(20)), &now);
        for key in [
            &down,
            &Press::Edit(Edit::Right),
            &Press::Enter,
            &Press::Enter,
        ] {
            for size in [MIN, (80, 30)] {
                let got = screen(&mut model, &now, size);
                let has = |what: &str| got.iter().any(|row| row.contains(what));
                assert!(
                    has("waiting for") && has("plan 0/1") && has("esc"),
                    "{got:#?}"
                );
            }
            model.press(key.clone(), &now);
        }
    }
}
