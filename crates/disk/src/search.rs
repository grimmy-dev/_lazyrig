//! The engine behind `search_files`: a parallel regex search on ripgrep's crates. It keeps at most
//! `max` lines but counts every match, so the footer can say how much it left out.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use grep_regex::RegexMatcherBuilder;
use grep_searcher::{
    BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkContextKind, SinkMatch,
};
use ignore::WalkState;
use ignore::overrides::{Override, OverrideBuilder};

use crate::Result;
use crate::error::invalid;
use crate::walk::walker;

/// Size and DFA limit for a compiled pattern, so a hostile pattern fails at build time instead
/// of eating memory.
const REGEX_LIMIT: usize = 1024 * 1024;
/// Most bytes kept of one line. A minified file is one line of megabytes.
const LINE_KEPT: usize = 8 << 10;
/// Longest line a worker holds while it searches. The rest of a file with a longer one is skipped.
const LINE_HELD: usize = 8 << 20;

/// One search request.
pub struct Grep<'a> {
    /// A regex. Smart case: all lowercase matches any case, one capital makes it exact.
    pub pattern: &'a str,
    /// One glob such as `*.rs`, from `root`; only matching files are searched. A `!` in front turns it
    /// around. It never brings back a file that `hidden` leaves out.
    pub glob: Option<&'a str>,
    /// The caller's own check per file: one it gives `false` for is not opened.
    pub keep: &'a (dyn Fn(&Path) -> bool + Sync),
    /// Same as [`crate::walk::tree`]: false skips dot and gitignored entries.
    pub hidden: bool,
    /// Lines kept before and after each match.
    pub context: usize,
    /// Match lines kept. Counting goes on past it.
    pub max: usize,
    /// The caller's cancel check, asked once per file.
    pub stop: &'a (dyn Fn() -> bool + Sync),
}

/// One kept line.
#[derive(Debug)]
pub struct Line {
    /// Line number, from 1.
    pub n: u64,
    /// The bytes without the `\n`, at most 8 KiB; a `\r` stays.
    pub text: Box<[u8]>,
    /// True for a context line, false for a match.
    pub is_context: bool,
}

/// The kept lines of one file, in line order.
#[derive(Debug)]
pub struct FileHits {
    /// The file.
    pub path: PathBuf,
    /// Its kept lines.
    pub lines: Vec<Line>,
}

/// The result of a search.
#[derive(Debug)]
pub struct Found {
    /// Files with kept lines, sorted by path.
    pub files: Vec<FileHits>,
    /// Every match, kept or not.
    pub matches: usize,
    /// Every file with a match, kept or not.
    pub files_matched: usize,
    /// True when `matches` went past `max`, so some lines were left out.
    pub capped: bool,
    /// Files that could not be read to the end, so they can hold more matches.
    pub unfinished: usize,
}

/// Searches every file under `root` in parallel, with the same hidden and ignore rules as
/// [`crate::walk::tree`]. Binary files are skipped, and so is the rest of a file from a line over 8 MiB.
/// Workers keep lines until the shared count passes `max` and only count after that, so memory stays
/// bounded on any repo.
/// Blocking: a caller on the runtime runs it inside one `spawn_blocking`.
///
/// # Errors
/// [`crate::Error::Invalid`] for a bad pattern or glob; [`crate::Error::Io`] when `root` cannot be read.
pub fn grep(root: &Path, g: &Grep) -> Result<Found> {
    let regex = RegexMatcherBuilder::new()
        .case_smart(true)
        .size_limit(REGEX_LIMIT)
        .dfa_size_limit(REGEX_LIMIT)
        .build(g.pattern)
        .map_err(|_| invalid("pattern", g.pattern))?;
    // Not `WalkBuilder::overrides`: those win over the hidden and ignore rules, so `*` finds `.env`.
    let globs = match g.glob {
        None => Override::empty(),
        Some(glob) => OverrideBuilder::new(root)
            .add(glob)
            .and_then(|o| o.build())
            .map_err(|_| invalid("glob", glob))?,
    };
    let builder = walker(root, g.hidden)?;

    let hits = Mutex::new(Vec::new());
    let matches = AtomicUsize::new(0);
    let files_matched = AtomicUsize::new(0);
    let unfinished = AtomicUsize::new(0);
    let max = g.max;

    // The outer closure runs once per thread: each worker owns its regex and searcher, and
    // takes the lock only to push a finished file.
    builder.build_parallel().run(|| {
        let regex = regex.clone();
        let mut searcher = SearcherBuilder::new()
            .binary_detection(BinaryDetection::quit(0))
            .line_number(true)
            .before_context(g.context)
            .after_context(g.context)
            .heap_limit(Some(LINE_HELD))
            .build();
        // Borrow here so `move` takes the references, not the shared state.
        let (globs, hits) = (&globs, &hits);
        let (matches, files_matched, unfinished) = (&matches, &files_matched, &unfinished);
        Box::new(move |item| {
            if (g.stop)() {
                return WalkState::Quit;
            }
            let Ok(entry) = item else {
                return WalkState::Continue;
            };
            let kind = entry.file_type();
            let is_dir = kind.is_some_and(|t| t.is_dir());
            // `root` itself was asked for by name, so no glob drops it.
            if entry.depth() > 0 && globs.matched(entry.path(), is_dir).is_ignore() {
                return WalkState::Skip;
            }
            if !kind.is_some_and(|t| t.is_file()) || !(g.keep)(entry.path()) {
                return WalkState::Continue;
            }
            let mut sink = Collect {
                matches,
                max,
                lines: Vec::new(),
                pending: Vec::new(),
                had_match: false,
                kept_last: false,
            };
            // A file that fails half way keeps its lines: their matches are counted already.
            if searcher
                .search_path(&regex, entry.path(), &mut sink)
                .is_err()
            {
                unfinished.fetch_add(1, Ordering::Relaxed);
            }
            if sink.had_match {
                files_matched.fetch_add(1, Ordering::Relaxed);
            }
            if !sink.lines.is_empty() {
                // A poisoned lock still holds good data: take it rather than panic.
                hits.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(FileHits {
                        path: entry.into_path(),
                        lines: sink.lines,
                    });
            }
            WalkState::Continue
        })
    });

    let mut files = hits.into_inner().unwrap_or_else(PoisonError::into_inner);
    // Workers finish in any order; one sort at the end gives a stable output.
    files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let matches = matches.into_inner();
    Ok(Found {
        files,
        matches,
        files_matched: files_matched.into_inner(),
        capped: matches > max,
        unfinished: unfinished.into_inner(),
    })
}

/// Collects one file's lines while the shared match count is under `max`.
struct Collect<'a> {
    matches: &'a AtomicUsize,
    max: usize,
    lines: Vec<Line>,
    pending: Vec<Line>,
    had_match: bool,
    kept_last: bool,
}

impl Sink for Collect<'_> {
    type Error = io::Error;

    fn matched(&mut self, _: &Searcher, m: &SinkMatch<'_>) -> io::Result<bool> {
        self.had_match = true;
        // `fetch_add` returns the count before this match.
        let seen = self.matches.fetch_add(1, Ordering::Relaxed) + 1;
        // Decide once here; context reads `kept_last`, never the shared count, which other
        // workers keep moving.
        self.kept_last = seen <= self.max;
        if self.kept_last {
            self.lines.append(&mut self.pending);
            self.lines.push(Line {
                n: m.line_number().unwrap_or(0),
                text: line_text(m.bytes()),
                is_context: false,
            });
        } else {
            self.pending.clear();
        }
        Ok(true)
    }

    fn context(&mut self, _: &Searcher, c: &SinkContext<'_>) -> io::Result<bool> {
        let line = Line {
            n: c.line_number().unwrap_or(0),
            text: line_text(c.bytes()),
            is_context: true,
        };
        // Before-context waits in `pending` until its match is kept or dropped.
        match c.kind() {
            SinkContextKind::Before => self.pending.push(line),
            SinkContextKind::After if self.kept_last => self.lines.push(line),
            SinkContextKind::After | SinkContextKind::Other => {}
        }
        Ok(true)
    }
}

/// The line bytes without the `\n`, up to [`LINE_KEPT`]. A `\r` stays, the same rule as
/// [`crate::read::lines`].
fn line_text(bytes: &[u8]) -> Box<[u8]> {
    let line = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    line[..line.len().min(LINE_KEPT)].into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use std::fs;
    use tempfile::TempDir;

    fn run(
        root: &Path,
        pattern: &str,
        glob: Option<&str>,
        context: usize,
        max: usize,
    ) -> Result<Found> {
        grep(
            root,
            &Grep {
                pattern,
                glob,
                keep: &|path| !path.ends_with("private"),
                hidden: false,
                context,
                max,
                stop: &|| false,
            },
        )
    }

    #[test]
    fn grep_finds_sorted_with_smart_case_and_skips_binary() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("b.rs"), "fn main() {}\n").unwrap();
        fs::write(tmp.path().join("a.rs"), "x\nfn main() {}\nFoo\nfoo\n").unwrap();
        fs::write(tmp.path().join("bin.dat"), b"fn main\0").unwrap();

        let f = run(tmp.path(), "fn main", None, 0, 100).unwrap();
        assert_eq!(f.matches, 2);
        let paths: Vec<_> = f
            .files
            .iter()
            .map(|h| h.path.file_name().unwrap())
            .collect();
        assert_eq!(paths, ["a.rs", "b.rs"]);
        assert_eq!(f.files[0].lines[0].n, 2);

        assert_eq!(run(tmp.path(), "Foo", None, 0, 100).unwrap().matches, 1);
        assert_eq!(run(tmp.path(), "foo", None, 0, 100).unwrap().matches, 2);
    }

    #[test]
    fn grep_caps_lines_but_counts_all() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("f.txt"), "hit\n".repeat(5)).unwrap();
        let f = run(tmp.path(), "hit", None, 0, 2).unwrap();
        assert_eq!(f.files[0].lines.len(), 2);
        assert_eq!(f.matches, 5);
        assert!(f.capped);
    }

    #[test]
    fn grep_keeps_context_only_for_kept_matches() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("f.txt"), "hit\nx\ny\nhit\n").unwrap();
        let f = run(tmp.path(), "hit", None, 1, 1).unwrap();
        let kept: Vec<_> = f.files[0]
            .lines
            .iter()
            .map(|l| (l.n, l.is_context))
            .collect();
        assert_eq!(kept, [(1, false), (2, true)]);
    }

    #[test]
    fn a_glob_never_shows_hidden_or_ignored_files() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        for dir in [".git", "src", "target"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();
        for file in [".env", "a.log", "b.md", "src/c.rs", "target/d.rs"] {
            fs::write(root.join(file), "hit\n").unwrap();
        }
        for (glob, want) in [
            ("*", &["b.md", "src/c.rs"][..]),
            (".env", &[]),
            ("*.log", &[]),
            ("src/*.rs", &["src/c.rs"]),
            ("!src/", &["b.md"]),
        ] {
            let found = run(root, "hit", Some(glob), 0, 10).unwrap();
            let paths: Vec<_> = found
                .files
                .iter()
                .map(|f| f.path.strip_prefix(root).unwrap().to_str().unwrap())
                .collect();
            assert_eq!(paths, want, "{glob}");
        }
        // The root was asked for by name, so the glob does not drop it.
        let file = run(&root.join("b.md"), "hit", Some("*.rs"), 0, 10).unwrap();
        assert_eq!(file.matches, 1);
    }

    #[test]
    fn a_file_the_caller_refuses_is_not_searched() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("private"), "hit\n").unwrap();
        fs::write(tmp.path().join("open"), "hit\n").unwrap();
        let found = run(tmp.path(), "hit", Some("*"), 0, 10).unwrap();
        assert_eq!((found.matches, found.files_matched), (1, 1));
        assert!(found.files[0].path.ends_with("open"));
    }

    #[test]
    fn a_very_long_line_stays_bounded() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("min.js");
        fs::write(&file, format!("hit{}", "x".repeat(100_000))).unwrap();
        let found = run(tmp.path(), "hit", None, 0, 10).unwrap();
        assert_eq!(found.files[0].lines[0].text.len(), LINE_KEPT);

        fs::write(&file, format!("hit\nhit{}", "x".repeat(LINE_HELD + 1))).unwrap();
        let found = run(tmp.path(), "hit", None, 0, 10).unwrap();
        assert_eq!((found.matches, found.files[0].lines.len()), (1, 1));
        assert_eq!(found.unfinished, 1);
    }

    #[test]
    fn grep_rejects_bad_pattern_and_glob() {
        let tmp = TempDir::new().unwrap();
        assert!(matches!(
            run(tmp.path(), "(", None, 0, 10),
            Err(Error::Invalid {
                kind: "pattern",
                ..
            })
        ));
        assert!(matches!(
            run(tmp.path(), "x", Some("["), 0, 10),
            Err(Error::Invalid { kind: "glob", .. })
        ));
    }
}
