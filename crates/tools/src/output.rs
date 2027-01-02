//! The output of a command, bounded and cleaned for the model.

use std::mem;

use lazyrig_core::id::ToolId;
use lazyrig_store::Spool;

use crate::text::{TEXT_MAX, count_lines};

/// Most bytes kept from the start. It tells what ran.
const HEAD_MAX: usize = 8 << 10;
/// Most bytes kept from the end. It tells how it went.
const TAIL_MAX: usize = TEXT_MAX - HEAD_MAX;

/// Most lines that a command gives back when it worked. After `cargo test`, only the end matters.
const PASSED_MAX: usize = 40;

/// Collects output and keeps its start and its end. The whole goes to the session.
#[derive(Default)]
pub(crate) struct Output {
    spool: Option<Spool>,
    /// What the spool has masked, between two pushes empty.
    ready: Vec<u8>,
    head: Vec<u8>,
    /// Holds up to twice [`TAIL_MAX`], so old bytes move out in blocks and not on each push.
    tail: Vec<u8>,
    /// Bytes dropped between the two.
    dropped: usize,
    /// Line breaks so far.
    breaks: usize,
}

impl Output {
    pub(crate) fn kept_in(spool: Spool) -> Self {
        Self {
            spool: Some(spool),
            ..Self::default()
        }
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) {
        let Some(spool) = &mut self.spool else {
            return self.keep(bytes);
        };
        let mut ready = mem::take(&mut self.ready);
        spool.write(bytes, &mut ready);
        self.keep(&ready);
        ready.clear();
        self.ready = ready;
    }

    fn keep(&mut self, mut bytes: &[u8]) {
        self.breaks += memchr::memchr_iter(b'\n', bytes).count();
        let room = HEAD_MAX - self.head.len();
        if room > 0 {
            let (first, rest) = bytes.split_at(room.min(bytes.len()));
            self.head.extend_from_slice(first);
            bytes = rest;
        }
        self.tail.extend_from_slice(bytes);
        if self.tail.len() > 2 * TAIL_MAX {
            self.drop_old();
        }
    }

    fn drop_old(&mut self) {
        let old = self.tail.len().saturating_sub(TAIL_MAX);
        self.tail.drain(..old);
        self.dropped += old;
    }

    /// The text for the model, and where the whole is. The text ends with a newline, unless it is empty.
    pub(crate) fn finish(mut self, passed: bool) -> (String, Option<ToolId>) {
        let id = self.spool.take().and_then(|spool| {
            let mut ready = mem::take(&mut self.ready);
            let id = spool.finish(&mut ready);
            self.keep(&ready);
            id
        });
        self.drop_old();
        let mut text = match id {
            Some(id) if passed && self.lines() > PASSED_MAX => self.end(id),
            _ if self.dropped == 0 => {
                self.head.append(&mut self.tail);
                clean(&String::from_utf8_lossy(&self.head))
            }
            _ => self.both_ends(id),
        };
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        (text, id)
    }

    /// Ends a line that is not whole.
    pub(crate) fn end_line(&mut self) {
        let masked = self.spool.as_ref().is_some_and(Spool::is_mid_line);
        if masked || self.lines() > self.breaks {
            self.push(b"\n");
        }
    }

    /// How many lines came, a last one with no line break too.
    fn lines(&self) -> usize {
        let last = self.tail.last().or(self.head.last());
        self.breaks + usize::from(last.is_some_and(|&b| b != b'\n'))
    }

    /// The last lines.
    fn end(mut self, id: ToolId) -> String {
        let lines = self.lines();
        let cut = self.dropped > 0;
        if !cut {
            self.head.append(&mut self.tail);
            self.tail = self.head;
        }
        let text = clean(&String::from_utf8_lossy(&self.tail));
        // The first line of a cut tail is not whole. It stays when there is no other.
        let whole = text
            .lines()
            .skip(usize::from(cut && text.lines().nth(1).is_some()));
        let count = whole.clone().count();
        let last: Vec<&str> = whole.skip(count.saturating_sub(PASSED_MAX)).collect();
        let above = lines.saturating_sub(last.len());
        format!("{}\n(… {above} lines above · recall {id})", last.join("\n"))
    }

    /// The start and the end, with whole lines on both sides of the gap when there are any.
    fn both_ends(&self, id: Option<ToolId>) -> String {
        let head_end = self.head.iter().rposition(|&b| b == b'\n');
        let head = &self.head[..head_end.map_or(self.head.len(), |end| end + 1)];
        let tail_start = self.tail.iter().position(|&b| b == b'\n');
        let tail = &self.tail[tail_start.map_or(0, |start| start + 1)..];
        let left_out = self.dropped + self.head.len() - head.len() + self.tail.len() - tail.len();
        let head = clean(&String::from_utf8_lossy(head));
        let how = match id {
            // A line that is not whole is read again.
            Some(id) => {
                let next = count_lines(&head) + usize::from(head.ends_with('\n'));
                format!("recall {id} offset={}", next.max(1))
            }
            None => "run it with a filter such as grep to see them".to_owned(),
        };
        format!(
            "{}\n(… {left_out} bytes left out here, {how})\n{}",
            head.trim_end_matches('\n'),
            clean(&String::from_utf8_lossy(tail))
        )
    }
}

/// `text` as a terminal would leave it: no color codes, and only the last state of a progress line.
#[must_use]
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut line_start = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => skip_escape(&mut chars),
            '\r' if chars.peek() != Some(&'\n') => out.truncate(line_start),
            '\n' => {
                out.push(c);
                line_start = out.len();
            }
            '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Skips the rest of a terminal escape, after its first byte.
fn skip_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.next() {
        // `ESC [ 3 1 m`: ends at the first letter or symbol from `@` on. Anything else means that the end is
        // missing.
        Some('[') => {
            while chars.next_if(|c| (' '..='?').contains(c)).is_some() {}
            chars.next_if(|c| ('@'..='~').contains(c));
        }
        // `ESC ] title BEL`: a title or a link. A line break means that the end is missing.
        Some(']' | 'P' | 'X' | '^' | '_') => {
            while let Some(c) = chars.next_if(|&c| c != '\n') {
                if c == '\u{7}' || c == '\u{1b}' && chars.next_if_eq(&'\\').is_some() {
                    break;
                }
            }
        }
        // `ESC ( B`: picks a character set.
        Some('(' | ')') => {
            chars.next();
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_reads_like_the_screen_would() {
        for (raw, want) in [
            ("\u{1b}[1;31mred\u{1b}[0m\n", "red\n"),
            (
                "\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{7} b",
                "link b\n",
            ),
            ("\u{1b}(Ba\tb\u{8}\r\nc", "a\tb\nc\n"),
            ("a\n10%\r99%\rdone\n", "a\ndone\n"),
            ("\u{1b}]no end\nkept", "\nkept\n"),
            ("cut \u{1b}[", "cut \n"),
            ("cut \u{1b}[3\nexit 0", "cut \nexit 0\n"),
            ("", ""),
        ] {
            let mut output = Output::default();
            output.push(raw.as_bytes());
            assert_eq!(output.finish(false).0, want, "{raw:?}");
        }
    }

    #[test]
    fn long_output_keeps_its_start_and_its_end() {
        let mut output = Output::default();
        let mut total = 0;
        for n in 0..100_000 {
            let line = format!("line {n}\n");
            total += line.len();
            output.push(line.as_bytes());
        }
        let text = output.finish(false).0;
        assert!(text.len() < TEXT_MAX + 200, "{}", text.len());
        assert!(text.starts_with("line 0\nline 1\n"), "{}", &text[..50]);
        assert!(text.ends_with("line 99998\nline 99999\n"));
        let (head, rest) = text.split_once("\n(… ").unwrap();
        let (left_out, tail) = rest.split_once(" bytes left out here").unwrap();
        let tail = tail.split_once('\n').unwrap().1;
        let left_out: usize = left_out.parse().unwrap();
        assert_eq!(head.len() + 1 + left_out + tail.len(), total);
    }
}
