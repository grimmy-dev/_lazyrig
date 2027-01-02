//! Shows the model's markdown on a terminal while it still comes in: bold, headings, list marks and code. All other
//! text stays as it is. No control character of the model gets through, so it cannot steer the terminal.

use std::mem;

const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
/// Ends both of them.
const NORMAL: &str = "\x1b[22m";
const CYAN: &str = "\x1b[36m";
const NO_COLOR: &str = "\x1b[39m";
/// Opens and closes a block of code.
const FENCE: &str = "```";

/// Paints one answer, piece by piece.
#[derive(Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one for each mark that can be open"
)]
pub(crate) struct Painter {
    /// With `false` only the control characters go.
    has_style: bool,
    /// An answer began and did not end yet.
    is_open: bool,
    /// Its last character is no line break.
    is_mid_line: bool,
    /// The start of a line that can still become a mark.
    start: Option<String>,
    /// Stars that came in a row: what they mean depends on what follows.
    stars: usize,
    is_bold: bool,
    is_heading: bool,
    /// In `code` inside a line.
    is_code: bool,
    /// In a block of code.
    is_block: bool,
    /// The rest of this line is the mark of a block.
    skips_line: bool,
}

impl Painter {
    pub(crate) fn new(has_style: bool) -> Self {
        Self {
            has_style,
            ..Self::default()
        }
    }

    /// The next piece, as the terminal gets it. A mark that is not whole yet waits for the next one, and the empty
    /// lines before the first word are left out.
    pub(crate) fn push(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len() + 16);
        for c in text.chars() {
            if c.is_control() && !matches!(c, '\n' | '\t') || !self.is_open && c == '\n' {
                continue;
            }
            if !self.is_open {
                self.is_open = true;
                self.start = Some(String::new());
            }
            self.is_mid_line = c != '\n';
            if self.has_style {
                self.add(c, &mut out);
            } else {
                out.push(c);
            }
        }
        out
    }

    pub(crate) fn is_open(&self) -> bool {
        self.is_open
    }

    /// Ends the answer: what still waits, and a line break when one is missing. No style is left open.
    pub(crate) fn finish(&mut self) -> String {
        let mut out = String::new();
        if self.has_style {
            self.end_start(&mut out);
            self.end_line(&mut out);
        }
        if self.is_mid_line && !self.skips_line {
            out.push('\n');
        }
        *self = Self::new(self.has_style);
        out
    }

    fn add(&mut self, c: char, out: &mut String) {
        if c == '\n' {
            self.end_start(out);
            self.end_line(out);
            // The line with the mark of a block is not shown.
            if !mem::take(&mut self.skips_line) {
                out.push('\n');
            }
            self.start = Some(String::new());
        } else if self.skips_line {
        } else if let Some(start) = &mut self.start
            && matches!(c, ' ' | '#' | '-' | '*' | '`')
        {
            start.push(c);
            // Known at once, so the words after it are not taken for more of the mark.
            if start.ends_with(FENCE) || start.trim_start() == "- " || start.trim_start() == "* " {
                self.end_start(out);
            }
        } else {
            self.end_start(out);
            if !self.skips_line {
                self.inline(c, out);
            }
        }
    }

    /// Decides what the start of the line is.
    fn end_start(&mut self, out: &mut String) {
        let Some(start) = self.start.take() else {
            return;
        };
        let mark = start.trim_start();
        let hashes = mark.trim_end_matches(' ');
        if mark == FENCE {
            self.is_block = !self.is_block;
            self.skips_line = true;
        } else if self.is_block {
            out.push_str(CYAN);
            self.is_code = true;
            out.push_str(&start);
        } else if mark == "- " || mark == "* " {
            let indent = &start[..start.len() - mark.len()];
            out.extend([indent, DIM, "-", NORMAL, " "]);
        } else if !hashes.is_empty()
            && hashes.len() < mark.len()
            && hashes.trim_matches('#').is_empty()
        {
            out.push_str(BOLD);
            self.is_heading = true;
        } else {
            start.chars().for_each(|c| self.inline(c, out));
        }
    }

    fn inline(&mut self, c: char, out: &mut String) {
        if self.is_block {
            out.push(c);
            return;
        }
        if c == '*' && !self.is_code {
            self.stars += 1;
            return;
        }
        self.end_stars(!c.is_whitespace(), out);
        if c == '`' {
            self.is_code = !self.is_code;
            out.push_str(if self.is_code { CYAN } else { NO_COLOR });
        } else {
            out.push(c);
        }
    }

    /// Two stars open bold before a word and close it after one. All others are only stars, as in `2 * 3`.
    fn end_stars(&mut self, before_word: bool, out: &mut String) {
        let stars = mem::take(&mut self.stars);
        if stars == 2 && (self.is_bold || before_word) {
            self.is_bold = !self.is_bold;
            // A heading stays bold.
            if !self.is_heading {
                out.push_str(if self.is_bold { BOLD } else { NORMAL });
            }
        } else {
            out.extend((0..stars).map(|_| '*'));
        }
    }

    /// Ends what cannot go over the end of a line, so one lost mark never colors the rest.
    fn end_line(&mut self, out: &mut String) {
        self.end_stars(false, out);
        if mem::take(&mut self.is_bold) | mem::take(&mut self.is_heading) {
            out.push_str(NORMAL);
        }
        if mem::take(&mut self.is_code) {
            out.push_str(NO_COLOR);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With `<b>`, `<d>` and `<c>` in place of the codes.
    fn painted(has_style: bool, pieces: &[&str]) -> String {
        let mut painter = Painter::new(has_style);
        let mut out: String = pieces.iter().map(|piece| painter.push(piece)).collect();
        out.push_str(&painter.finish());
        for (code, shown) in [
            (BOLD, "<b>"),
            (DIM, "<d>"),
            (NORMAL, "</>"),
            (CYAN, "<c>"),
            (NO_COLOR, "</c>"),
        ] {
            out = out.replace(code, shown);
        }
        out
    }

    #[test]
    fn marks_become_a_style_and_other_text_stays() {
        for (text, want) in [
            ("an **error**.", "an <b>error</>."),
            ("**a** b **c", "<b>a</> b <b>c</>"),
            ("2 ** 3 * 4 *x*", "2 ** 3 * 4 *x*"),
            ("call `a**b` now", "call <c>a**b</c> now"),
            ("a ` lost\nnext", "a <c> lost</c>\nnext"),
            ("# Title **x** y\ntext", "<b>Title x y</>\ntext"),
            ("#tag and #1", "#tag and #1"),
            (
                "- one\n  * **two**\n-3",
                "<d>-</> one\n  <d>-</> <b>two</>\n-3",
            ),
            ("---\n***", "---\n***"),
            (
                "see:\n```rust\n# let **x**;\n\n  - y\n```\nend",
                "see:\n<c># let **x**;</c>\n<c></c>\n<c>  - y</c>\nend",
            ),
            ("\n\nafter a step\n", "after a step\n"),
            ("ok\n-", "ok\n-"),
            ("```\nx\n```", "<c>x</c>\n"),
        ] {
            let want = format!("{}\n", want.trim_end());
            assert_eq!(painted(true, &[text]), want, "{text:?}");
            // The model sends pieces of any size.
            let chars: Vec<String> = text.chars().map(String::from).collect();
            let chars: Vec<&str> = chars.iter().map(|c| &**c).collect();
            assert_eq!(painted(true, &chars), want, "{text:?} in pieces");
        }
    }

    #[test]
    fn a_model_cannot_steer_the_terminal() {
        let text = "a\x1b[2Jb\r\u{9b}c\td **e**";
        assert_eq!(painted(false, &[text]), "a[2Jbc\td **e**\n");
        assert_eq!(painted(true, &[text]), "a[2Jbc\td <b>e</>\n");
    }
}
