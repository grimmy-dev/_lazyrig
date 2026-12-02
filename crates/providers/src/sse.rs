//! Cuts an SSE byte stream into event payloads, whatever the chunk boundaries.

use lazyrig_ports::ModelError;
use memchr::memchr;

/// Largest event payload, and largest unfinished line.
pub(crate) const SSE_EVENT_MAX: usize = 16 << 20;

/// Joins chunks into lines and lines into events.
#[derive(Default)]
pub(crate) struct SseFramer {
    /// Bytes of the unfinished last line.
    buf: Vec<u8>,
    /// `data:` values of the unfinished event.
    data: Vec<u8>,
}

impl SseFramer {
    /// Feeds one chunk and pushes the payload of each event it completes.
    pub(crate) fn push(&mut self, chunk: &[u8], out: &mut Vec<Vec<u8>>) -> Result<(), ModelError> {
        self.buf.extend_from_slice(chunk);
        let mut start = 0;
        while let Some(end) = memchr(b'\n', &self.buf[start..]) {
            let mut line = &self.buf[start..start + end];
            if let Some(stripped) = line.strip_suffix(b"\r") {
                line = stripped;
            }
            start += end + 1;
            if line.is_empty() {
                if !self.data.is_empty() {
                    out.push(std::mem::take(&mut self.data));
                }
            } else if let Some(value) = line.strip_prefix(b"data:") {
                let value = value.strip_prefix(b" ").unwrap_or(value);
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                if self.data.len() + value.len() > SSE_EVENT_MAX {
                    return Err(ModelError::Decode("event too large".into()));
                }
                self.data.extend_from_slice(value);
            }
            // Any other line (`: ping`, `event:`, `id:`) carries nothing a decoder reads.
        }
        self.buf.drain(..start);
        if self.buf.len() > SSE_EVENT_MAX {
            return Err(ModelError::Decode("line too large".into()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_event_joins() {
        let mut framer = SseFramer::default();
        let mut out = Vec::new();
        for chunk in [
            "da",
            "ta: he",
            "llo\r",
            "\n\r\n: ping\n\ndata: a\ndata: b\n\n",
        ] {
            framer.push(chunk.as_bytes(), &mut out).unwrap();
        }
        assert_eq!(out, [b"hello".to_vec(), b"a\nb".to_vec()]);
    }
}
