//! Keeps the output of a tool call in a file of the session, so the model can read the rest of it later.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use lazyrig_core::id::ToolId;

use crate::{Session, StoreError, error, id::numbered, redact::Redactor};

/// Most bytes kept of one output. A command can print without end.
const KEPT_MAX: usize = 16 << 20;
/// Folder of the outputs in the session's folder.
const FOLDER: &str = "tools";

impl Session {
    /// A place for the output of one call. Nothing is on disk until its first write.
    #[must_use]
    pub fn spool(&self) -> Spool {
        let dir = self.dir.join(FOLDER);
        let mut next = self.next_output.lock();
        // Read once: this process is the only one that adds outputs.
        let number = next.unwrap_or_else(|| count_from(&dir));
        *next = Some(number + 1);
        Spool {
            id: numbered(b't', number),
            dir,
            state: State::Unopened,
            kept: 0,
            redactor: Redactor::default(),
        }
    }

    /// A kept output, whole. `None` when this session has none with that id.
    ///
    /// # Errors
    /// Fails when the file is there and cannot be read.
    pub fn output(&self, id: ToolId) -> Result<Option<Vec<u8>>, StoreError> {
        let path = path(&self.dir.join(FOLDER), id);
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(error::io(&path)(e)),
        }
    }

    /// At most the last `max` bytes of a kept output, from the start of a line on. `None` when this session has none
    /// with that id.
    ///
    /// # Errors
    /// Fails when the file is there and cannot be read.
    pub fn output_end(&self, id: ToolId, max: u64) -> Result<Option<Vec<u8>>, StoreError> {
        let path = path(&self.dir.join(FOLDER), id);
        match read_end(&path, max) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(error::io(&path)(e)),
        }
    }
}

fn read_end(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(max);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    // It can grow while it is read.
    file.take(max).read_to_end(&mut bytes)?;
    if start > 0 {
        let line = bytes.iter().position(|&b| b == b'\n');
        bytes.drain(..line.map_or(0, |at| at + 1));
    }
    Ok(bytes)
}

/// The number after the last output in `dir`.
fn count_from(dir: &Path) -> u64 {
    let names = fs::read_dir(dir).into_iter().flatten().flatten();
    let numbers = names.filter_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        let id: ToolId = name.strip_suffix(".txt")?.parse().ok()?;
        u64::from_str_radix(&id.as_str()[1..], 36).ok()
    });
    numbers.max().map_or(0, |last| last + 1)
}

fn path(dir: &Path, id: ToolId) -> PathBuf {
    dir.join(format!("{id}.txt"))
}

/// The output of one running call. Secrets are masked on the way in.
pub struct Spool {
    /// `None` when the ids have run out.
    id: Option<ToolId>,
    dir: PathBuf,
    state: State,
    kept: usize,
    redactor: Redactor,
}

enum State {
    Unopened,
    Open(File),
    /// The file is not whole, so it does not count.
    Failed,
}

impl Spool {
    /// Its id, for who must know it before the end.
    #[must_use]
    pub fn id(&self) -> Option<ToolId> {
        self.id
    }

    /// Whether it holds back the start of a line that has no end yet.
    #[must_use]
    pub fn is_mid_line(&self) -> bool {
        self.redactor.is_mid_line()
    }

    /// Adds a chunk. Puts the masked text that is ready into `ready`, whether it could be kept or not.
    pub fn write(&mut self, chunk: &[u8], ready: &mut Vec<u8>) {
        let start = ready.len();
        self.redactor.write(chunk, ready);
        self.keep(&ready[start..]);
    }

    /// Ends the output: the rest goes into `ready`. Gives its id, or `None` when there is nothing to read back.
    pub fn finish(mut self, ready: &mut Vec<u8>) -> Option<ToolId> {
        let start = ready.len();
        self.redactor.flush(ready);
        self.keep(&ready[start..]);
        matches!(self.state, State::Open(_)).then_some(self.id)?
    }

    fn keep(&mut self, text: &[u8]) {
        let text = &text[..text.len().min(KEPT_MAX - self.kept)];
        if text.is_empty() {
            return;
        }
        self.kept += text.len();
        if matches!(self.state, State::Unopened) {
            self.state = match self.open() {
                Ok(file) => State::Open(file),
                Err(e) => failed(&e),
            };
        }
        if let State::Open(file) = &mut self.state
            && let Err(e) = file.write_all(text)
        {
            self.state = failed(&e);
        }
    }

    fn open(&self) -> io::Result<File> {
        let id = self.id.ok_or(io::ErrorKind::StorageFull)?;
        fs::create_dir_all(&self.dir)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        options.open(path(&self.dir, id))
    }
}

/// The call goes on without a kept output, so only the log says why.
fn failed(err: &io::Error) -> State {
    tracing::warn!("tool output not kept: {err}");
    State::Failed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::tests::{start, store};

    fn keep(session: &Session, chunks: &[&str]) -> (Option<ToolId>, String) {
        let (mut spool, mut ready) = (session.spool(), Vec::new());
        for chunk in chunks {
            spool.write(chunk.as_bytes(), &mut ready);
        }
        let id = spool.finish(&mut ready);
        (id, String::from_utf8(ready).unwrap())
    }

    #[test]
    fn an_output_comes_back_masked_and_no_id_is_used_twice() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let session = start(&store);

        assert_eq!(keep(&session, &[]).0, None);
        let (id, ready) = keep(&session, &["a\npass", "word=hunter22\nb"]);
        let id = id.unwrap();
        assert_eq!(ready, "a\npassword=[redacted]\nb");
        assert_eq!(session.output(id).unwrap().unwrap(), ready.as_bytes());
        assert_eq!(session.output("tzzzzzzz".parse().unwrap()).unwrap(), None);
        for (max, want) in [(1000, &*ready), (4, "b"), (1, "b"), (0, "")] {
            let end = session.output_end(id, max).unwrap().unwrap();
            assert_eq!(end, want.as_bytes(), "{max}");
        }
        let none = session.output_end("tzzzzzzz".parse().unwrap(), 9);
        assert_eq!(none.unwrap(), None);

        // As after a restart.
        *session.next_output.lock() = None;
        let (next, _) = keep(&session, &["c"]);
        assert!(next.unwrap().as_str() > id.as_str());
        assert_eq!(session.output(id).unwrap().unwrap(), ready.as_bytes());
    }

    #[test]
    fn an_endless_output_is_cut_and_a_folder_that_cannot_be_used_keeps_nothing() {
        let home = tempfile::tempdir().unwrap();
        let store = store(home.path());
        let session = start(&store);
        let line = format!("{}\n", "x".repeat(1023));
        let block = line.repeat(1024);
        let id = keep(&session, &[block.as_str(); 17]).0.unwrap();
        assert_eq!(session.output(id).unwrap().unwrap().len(), KEPT_MAX);

        let dir = session.dir.join(FOLDER);
        fs::remove_dir_all(&dir).unwrap();
        fs::write(&dir, "").unwrap();
        assert_eq!(keep(&session, &["a"]), (None, "a".to_owned()));
        fs::remove_file(dir).unwrap();
    }
}
