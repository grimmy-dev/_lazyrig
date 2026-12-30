//! Masks secrets in tool output, before it reaches the disk or a model. It knows common token shapes, not every
//! secret.

use std::sync::LazyLock;

use aho_corasick::{AhoCorasick, MatchKind};

/// How tokens of known services start.
const PREFIXES: [&str; 18] = [
    "sk-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "AKIA",
    "ASIA",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "glpat-",
    "AIza",
    "npm_",
    "pypi-",
    "eyJ",
    "Bearer ",
];
/// What stands before a secret in a setting.
const NAMES: [&str; 5] = ["key=", "token=", "secret=", "password=", "passwd="];
/// Fewest characters after a prefix that make a token.
const TOKEN_MIN: usize = 16;
/// Fewest characters of a setting that is masked.
const VALUE_MIN: usize = 8;
/// A line longer than this is checked in parts.
const LINE_MAX: usize = 64 << 10;
/// Longest pattern, in bytes.
const PATTERN_MAX: usize = 11;
/// Around a private key.
const KEY_START: &[u8] = b"PRIVATE KEY-----";
const KEY_END: &[u8] = b"-----END";
const MASK: &[u8] = b"[redacted]";

static PATTERNS: LazyLock<AhoCorasick> = LazyLock::new(|| {
    AhoCorasick::builder()
        .ascii_case_insensitive(true)
        .match_kind(MatchKind::LeftmostLongest)
        .build(PREFIXES.iter().chain(&NAMES))
        .expect("the patterns are few and fixed")
});

/// `text` with its secrets masked.
#[must_use]
pub fn redact(text: &str) -> String {
    let (mut redactor, mut out) = (Redactor::default(), Vec::with_capacity(text.len()));
    redactor.write(text.as_bytes(), &mut out);
    redactor.flush(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

/// Masks a stream of chunks. It works on whole lines, so a token split between two chunks is found too.
#[derive(Default)]
pub(crate) struct Redactor {
    line: Vec<u8>,
    /// Inside a private key block.
    in_key: bool,
}

impl Redactor {
    /// Adds a chunk, and puts what is ready into `out`.
    pub(crate) fn write(&mut self, chunk: &[u8], out: &mut Vec<u8>) {
        for piece in chunk.split_inclusive(|&b| b == b'\n') {
            self.line.extend_from_slice(piece);
            if piece.ends_with(b"\n") {
                self.flush(out);
            } else if self.line.len() > LINE_MAX && !self.in_key {
                let done = mask(&self.line, false, out);
                self.line.drain(..done);
                // One value that fills the buffer is no secret of a known shape.
                if done == 0 {
                    self.flush(out);
                }
            }
        }
    }

    pub(crate) fn is_mid_line(&self) -> bool {
        !self.line.is_empty()
    }

    /// Puts the last, unfinished line into `out`.
    pub(crate) fn flush(&mut self, out: &mut Vec<u8>) {
        let line = std::mem::take(&mut self.line);
        let mut rest = &*line;
        if !self.in_key {
            let Some(at) = find(rest, KEY_START) else {
                mask(rest, true, out);
                return;
            };
            let body = at + KEY_START.len();
            out.extend_from_slice(&rest[..body]);
            rest = &rest[body..];
            self.in_key = true;
            if rest.iter().all(u8::is_ascii_whitespace) {
                out.extend_from_slice(rest);
                return;
            }
        }
        // A key can also stand in one line, with `\n` written out, as in JSON.
        if let Some(end) = find(rest, KEY_END) {
            if end > 0 {
                out.extend_from_slice(MASK);
            }
            self.in_key = false;
            mask(&rest[end..], true, out);
        } else if !rest.is_empty() {
            out.extend_from_slice(MASK);
            out.push(b'\n');
        }
    }
}

fn find(line: &[u8], text: &[u8]) -> Option<usize> {
    line.windows(text.len()).position(|part| part == text)
}

/// Copies `line` with its secrets masked, and gives how much of it is done. When it is not `whole`, what can go
/// on in the next chunk is left.
fn mask(line: &[u8], whole: bool, out: &mut Vec<u8>) -> usize {
    let mut done = 0;
    for found in PATTERNS.find_iter(line) {
        // Inside a value that is masked already.
        if found.start() < done {
            continue;
        }
        let is_prefix = found.pattern().as_usize() < PREFIXES.len();
        let mut start = found.end();
        let (len, min) = if is_prefix {
            // `disk-` is no `sk-`.
            if found.start() > 0 && line[found.start() - 1].is_ascii_alphanumeric() {
                continue;
            }
            let len = line[start..].iter().take_while(|&&b| is_token(b)).count();
            (len, TOKEN_MIN)
        } else {
            let quote = line.get(start).copied().filter(|b| b"\"'".contains(b));
            start += usize::from(quote.is_some());
            (value_len(&line[start..], quote), VALUE_MIN)
        };
        if !whole && start + len == line.len() {
            out.extend_from_slice(&line[done..found.start()]);
            return found.start();
        }
        if len >= min {
            out.extend_from_slice(&line[done..start]);
            out.extend_from_slice(MASK);
            done = start + len;
        }
    }
    let end = if whole {
        line.len()
    } else {
        // The start of a pattern can stand at the end.
        done.max(line.len().saturating_sub(PATTERN_MAX))
    };
    out.extend_from_slice(&line[done..end]);
    end
}

/// The length of a value: to its closing quote, or to the next space when it has none.
fn value_len(text: &[u8], quote: Option<u8>) -> usize {
    let Some(quote) = quote else {
        let is_end = |b: &u8| b.is_ascii_whitespace() || b"\"'".contains(b);
        return text.iter().position(is_end).unwrap_or(text.len());
    };
    let mut is_escaped = false;
    let end = text.iter().position(|&b| {
        let ends = b == b'\n' || b == quote && !is_escaped;
        is_escaped = b == b'\\' && !is_escaped;
        ends
    });
    end.unwrap_or(text.len())
}

fn is_token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"_-+/=.".contains(&b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_masked_and_the_rest_stays() {
        let token = "a1B2".repeat(6);
        for (text, want) in [
            (format!("x ghp_{token} y\n"), "x ghp_[redacted] y\n"),
            (
                format!("Authorization: bearer {token}"),
                "Authorization: bearer [redacted]",
            ),
            (
                "password=hunter22 next".to_owned(),
                "password=[redacted] next",
            ),
            (
                "API_KEY=\"hunter22\"\n".to_owned(),
                "API_KEY=\"[redacted]\"\n",
            ),
            (
                "password=\"a b c d \\\" e\" x\n".to_owned(),
                "password=\"[redacted]\" x\n",
            ),
            (
                "{\"k\":\"-----BEGIN PRIVATE KEY-----\\nabc\\n-----END PRIVATE KEY-----\"}\nabc\n"
                    .to_owned(),
                "{\"k\":\"-----BEGIN PRIVATE KEY-----[redacted]-----END PRIVATE KEY-----\"}\nabc\n",
            ),
            ("key=abc\n".to_owned(), "key=abc\n"),
            (
                "crates/disk-something-very-long/x\n".to_owned(),
                "crates/disk-something-very-long/x\n",
            ),
            (
                "-----BEGIN RSA PRIVATE KEY-----\nabc\ndef\n-----END RSA PRIVATE KEY-----\nabc\n"
                    .to_owned(),
                "-----BEGIN RSA PRIVATE KEY-----\n[redacted]\n[redacted]\n-----END RSA PRIVATE KEY-----\nabc\n",
            ),
        ] {
            // Whole, and split at every byte.
            for size in [text.len(), 1] {
                let (mut redactor, mut out) = (Redactor::default(), Vec::new());
                for chunk in text.as_bytes().chunks(size) {
                    redactor.write(chunk, &mut out);
                }
                redactor.flush(&mut out);
                assert_eq!(String::from_utf8(out).unwrap(), want);
            }
        }
    }

    #[test]
    fn a_secret_is_found_wherever_a_very_long_line_is_split() {
        let secret = format!("ghp_{}", "a1B2".repeat(6));
        for before in LINE_MAX - 40..LINE_MAX + 5 {
            let text = format!("{}{secret} end", " ".repeat(before));
            let (mut redactor, mut out) = (Redactor::default(), Vec::new());
            for chunk in text.as_bytes().chunks(LINE_MAX + 1) {
                redactor.write(chunk, &mut out);
            }
            redactor.flush(&mut out);
            let want = format!("{}ghp_[redacted] end", " ".repeat(before));
            assert!(out == want.as_bytes(), "{before}");
        }
    }
}
