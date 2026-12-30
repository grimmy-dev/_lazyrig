//! Takes the digest off the end of a reply: `¤asked → done¤`, on one line. It holds back only text that can
//! still be one, so the reply streams on.

use lazyrig_core::prompt::{DIGEST_MARK, Frame};

/// Longest digest, in bytes. A longer block is text.
const DIGEST_MAX: usize = 2 << 10;

/// The digest filter of one reply.
#[derive(Default)]
pub(crate) struct DigestFilter {
    /// The end of the text so far: space, or space and what can be a digest.
    held: String,
    /// Some text went out.
    has_text: bool,
}

impl DigestFilter {
    /// Rewrites the frames of one chunk.
    pub(crate) fn pass(&mut self, frames: &mut Vec<Frame>) {
        for frame in std::mem::take(frames) {
            match frame {
                Frame::Text(delta) => {
                    self.held.push_str(&delta);
                    let rest = self.held.split_off(held_from(&self.held));
                    let ready = std::mem::replace(&mut self.held, rest);
                    self.text(ready, frames);
                }
                other => {
                    self.finish(frames);
                    frames.push(other);
                }
            }
        }
    }

    /// The text held back, for a reply that broke off.
    pub(crate) fn give_up(&mut self) -> Option<Box<str>> {
        let held = std::mem::take(&mut self.held);
        (!held.is_empty()).then(|| held.into())
    }

    /// The text is over: what is held is the digest, or text after all.
    fn finish(&mut self, frames: &mut Vec<Frame>) {
        let held = std::mem::take(&mut self.held);
        let body = held.trim().strip_prefix(DIGEST_MARK);
        let body = body
            .and_then(|body| body.strip_suffix(DIGEST_MARK))
            .map(str::trim);
        match body {
            Some(body) if !body.is_empty() => {
                // A reply that is only a digest must still say something.
                if !self.has_text {
                    self.text(body.to_owned(), frames);
                }
                frames.push(Frame::Digest(body.into()));
            }
            _ => self.text(held, frames),
        }
    }

    fn text(&mut self, text: String, frames: &mut Vec<Frame>) {
        if !text.is_empty() {
            self.has_text |= !text.trim().is_empty();
            frames.push(Frame::Text(text.into()));
        }
    }
}

/// Where the part of `text` starts that can still become the end of the reply, with the space before it.
fn held_from(text: &str) -> usize {
    let mut marks = text.match_indices(DIGEST_MARK).map(|(at, _)| at);
    let start = marks.find(|&at| {
        let body = &text[at + DIGEST_MARK.len_utf8()..];
        let (body, after) = body.split_once(DIGEST_MARK).unwrap_or((body, ""));
        body.len() <= DIGEST_MAX && !body.contains('\n') && after.trim().is_empty()
    });
    text[..start.unwrap_or(text.len())].trim_end().len()
}

#[cfg(test)]
mod tests {
    use lazyrig_core::prompt::StopReason;

    use super::*;

    /// The text and the digest of a reply that comes in these pieces.
    fn read(pieces: &[&str]) -> (String, Option<String>) {
        let mut filter = DigestFilter::default();
        let mut frames: Vec<_> = pieces.iter().map(|p| Frame::Text((*p).into())).collect();
        frames.push(Frame::Done(StopReason::End));
        filter.pass(&mut frames);
        assert_eq!(frames.pop(), Some(Frame::Done(StopReason::End)));
        let (mut text, mut digest) = (String::new(), None);
        for frame in frames {
            match frame {
                Frame::Text(delta) => text.push_str(&delta),
                Frame::Digest(body) => digest = Some(body.into()),
                other => panic!("{other:?}"),
            }
        }
        (text, digest)
    }

    #[test]
    fn only_the_last_block_that_ends_the_reply_is_the_digest() {
        let long = format!("a ¤{}¤", "x".repeat(DIGEST_MAX + 1));
        for (reply, text, digest) in [
            (
                "done.\n\n¤fix it → fixed¤\n",
                "done.",
                Some("fix it → fixed"),
            ),
            ("a ¤b¤ c ¤d → e¤", "a ¤b¤ c", Some("d → e")),
            ("costs ¤5, ok\n¤a → b¤", "costs ¤5, ok", Some("a → b")),
            // Text after all.
            ("a ¤b¤ c", "a ¤b¤ c", None),
            ("a ¤b\nc¤", "a ¤b\nc¤", None),
            ("a ¤b", "a ¤b", None),
            ("a ¤¤", "a ¤¤", None),
            ("plain \n", "plain \n", None),
            (&long, &long, None),
            // It must not leave the user with nothing.
            ("¤hi → said hi¤", "hi → said hi", Some("hi → said hi")),
        ] {
            let want = (text.to_owned(), digest.map(str::to_owned));
            assert_eq!(read(&[reply]), want, "{reply}");
            // The same in the smallest pieces.
            let chars: Vec<String> = reply.chars().map(String::from).collect();
            let pieces: Vec<&str> = chars.iter().map(String::as_str).collect();
            assert_eq!(read(&pieces), want, "{reply}");
        }
    }

    #[test]
    fn text_streams_on_and_a_broken_reply_loses_nothing() {
        let mut filter = DigestFilter::default();
        let mut frames = vec![Frame::Text("one two ¤a".into())];
        filter.pass(&mut frames);
        assert_eq!(frames, [Frame::Text("one two".into())]);
        assert_eq!(filter.give_up().as_deref(), Some(" ¤a"));
        assert_eq!(filter.give_up(), None);
    }
}
