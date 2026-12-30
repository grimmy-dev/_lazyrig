//! The output of a command, bounded and cleaned for the model.

use crate::text::TEXT_MAX;

/// Most bytes kept from the start. It tells what ran.
const HEAD_MAX: usize = 8 << 10;
/// Most bytes kept from the end. It tells how it went.
const TAIL_MAX: usize = TEXT_MAX - HEAD_MAX;

/// Collects output and keeps its start and its end.
#[derive(Default)]
pub(crate) struct Output {
    head: Vec<u8>,
    /// Holds up to twice [`TAIL_MAX`], so old bytes move out in blocks and not on each push.
    tail: Vec<u8>,
    /// Bytes dropped between the two.
    dropped: usize,
}

impl Output {
    pub(crate) fn push(&mut self, mut bytes: &[u8]) {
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

    /// The text for the model. It ends with a newline, unless it is empty.
    pub(crate) fn into_text(mut self) -> String {
        self.drop_old();
        let mut text = if self.dropped == 0 {
            self.head.append(&mut self.tail);
            clean(&String::from_utf8_lossy(&self.head))
        } else {
            // Whole lines on both sides of the gap, when there are any.
            let head_end = self.head.iter().rposition(|&b| b == b'\n');
            let head = &self.head[..head_end.map_or(self.head.len(), |end| end + 1)];
            let tail_start = self.tail.iter().position(|&b| b == b'\n');
            let tail = &self.tail[tail_start.map_or(0, |start| start + 1)..];
            let left_out =
                self.dropped + self.head.len() - head.len() + self.tail.len() - tail.len();
            format!(
                "{}\n(… {left_out} bytes left out here, run it with a filter such as grep to see them)\n{}",
                clean(&String::from_utf8_lossy(head)).trim_end_matches('\n'),
                clean(&String::from_utf8_lossy(tail))
            )
        };
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text
    }
}

/// `text` as a terminal would leave it: no color codes, and only the last state of a progress line.
fn clean(text: &str) -> String {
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
        // `ESC [ 3 1 m`: ends at the first letter or symbol from `@` on.
        Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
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
            ("", ""),
        ] {
            let mut output = Output::default();
            output.push(raw.as_bytes());
            assert_eq!(output.into_text(), want, "{raw:?}");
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
        let text = output.into_text();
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
