//! `list_dir`: the names in a folder, as an indented tree.

use std::{fmt::Write, ops::ControlFlow, path::Path};

use lazyrig_core::prompt::ToolDef;
use lazyrig_disk::walk::{self, Entry};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::{error::ToolError, project::open_path, text::TEXT_MAX};

/// Levels shown when the model asks for none.
const DEPTH: usize = 2;
/// Most entries of one call.
const ENTRIES_MAX: usize = 500;

/// What the model sees.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "list_dir",
    description: "List a folder of the user's project as an indented tree, sorted by name. A folder ends \
                  in /. At most 500 entries per call: with more, the deepest levels are left out. Hidden \
                  and gitignored entries are not shown.",
    params: r#"{"type":"object","properties":{"path":{"type":"string","description":"Path of the folder, from the project folder. The project folder itself when left out"},"depth":{"type":"integer","description":"Levels to show, 2 when left out"}}}"#,
};

/// Arguments from the model.
#[derive(Deserialize)]
pub(crate) struct Args {
    path: Option<String>,
    depth: Option<usize>,
}

impl Args {
    /// The folder as asked.
    pub(crate) fn path(&self) -> &str {
        self.path.as_deref().unwrap_or(".")
    }
}

/// The tree under the folder asked for.
pub(crate) fn list(
    root: &Path,
    args: &Args,
    stop: &CancellationToken,
) -> Result<String, ToolError> {
    let dir = open_path(root, args.path())?;
    if !dir.is_dir() {
        return Err(ToolError::NotAFolder);
    }
    let depth = args.depth.unwrap_or(DEPTH).max(1);
    let mut kept = Kept {
        entries: Vec::new(),
        level: depth,
        more: 0,
    };
    walk::tree(&dir, depth, false, |entry| {
        if stop.is_cancelled() {
            return ControlFlow::Break(());
        }
        kept.add(entry);
        ControlFlow::Continue(())
    })?;
    Ok(kept.render(depth))
}

/// The entries to show, at most [`ENTRIES_MAX`].
struct Kept {
    entries: Vec<Entry>,
    /// Deepest level still kept.
    level: usize,
    /// Entries of the first level that found no room.
    more: usize,
}

impl Kept {
    /// Keeps `entry`. With no room left, the deepest level goes first: a big subfolder must not push out
    /// the folders next to it.
    fn add(&mut self, entry: Entry) {
        if entry.depth > self.level {
            return;
        }
        if self.entries.len() == ENTRIES_MAX {
            let kept = self.entries.iter().map(|e| e.depth).max().unwrap_or(1);
            let deepest = kept.max(entry.depth);
            if deepest == 1 {
                self.more += 1;
                return;
            }
            self.level = deepest - 1;
            self.entries.retain(|e| e.depth < deepest);
            if entry.depth == deepest {
                return;
            }
        }
        self.entries.push(entry);
    }

    /// One name per line, then what is missing. `depth` is what the call asked for.
    fn render(&self, depth: usize) -> String {
        let mut out = String::new();
        let mut more = self.more;
        for (i, entry) in self.entries.iter().enumerate() {
            if out.len() >= TEXT_MAX {
                more += self.entries.len() - i;
                break;
            }
            let name = entry.path.file_name().unwrap_or_default().display();
            let indent = 2 * (entry.depth - 1);
            let end = if entry.is_dir { "/" } else { "" };
            let _ = writeln!(out, "{:indent$}{name}{end}", "");
        }
        if self.entries.is_empty() {
            out.push_str("(nothing to show; hidden and gitignored entries are left out)");
        } else if more > 0 {
            let _ = write!(out, "({more} more entries are not shown)");
        } else if self.level < depth {
            let _ = write!(
                out,
                "(too many entries: levels below {} are left out, list a folder to see inside it)",
                self.level
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    /// A project with these files; a name that ends in `/` is a folder.
    fn project(files: &[&str]) -> TempDir {
        let home = tempfile::tempdir().unwrap();
        for file in files {
            let path = home.path().join(file);
            if file.ends_with('/') {
                fs::create_dir_all(path).unwrap();
            } else {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, "").unwrap();
            }
        }
        home
    }

    fn run(home: &TempDir, path: Option<&str>, depth: Option<usize>) -> Result<String, ToolError> {
        let root = home.path().canonicalize().unwrap();
        let path = path.map(str::to_owned);
        list(&root, &Args { path, depth }, &CancellationToken::new())
    }

    #[test]
    fn a_folder_is_a_sorted_tree() {
        let home = project(&["src/engine/run.rs", "src/lib.rs", "a.md", ".env", "empty/"]);
        assert_eq!(
            run(&home, None, None).unwrap(),
            "a.md\nempty/\nsrc/\n  engine/\n  lib.rs\n"
        );
        assert_eq!(
            run(&home, Some("src"), Some(9)).unwrap(),
            "engine/\n  run.rs\nlib.rs\n"
        );
        assert_eq!(run(&home, None, Some(0)).unwrap(), "a.md\nempty/\nsrc/\n");
        assert!(
            run(&home, Some("empty"), None)
                .unwrap()
                .starts_with("(nothing to show")
        );
        for (path, why) in [
            ("a.md", "not a folder"),
            ("..", "outside"),
            ("nope", "no such"),
        ] {
            let got = run(&home, Some(path), None).unwrap_err().to_string();
            assert!(got.contains(why), "{path}: {got}");
        }
    }

    #[test]
    fn a_big_subfolder_does_not_push_out_its_neighbours() {
        let home = project(&["big/deep/x", "z/last"]);
        for n in 0..ENTRIES_MAX {
            fs::write(home.path().join(format!("big/{n}")), "").unwrap();
        }
        let got = run(&home, None, Some(3)).unwrap();
        assert!(
            got.starts_with("big/\nz/\n(too many entries: levels below 1"),
            "{got}"
        );

        // One flat folder has no level to drop.
        let got = run(&home, Some("big"), Some(1)).unwrap();
        assert_eq!(got.lines().count(), ENTRIES_MAX + 1);
        assert!(got.ends_with("(1 more entries are not shown)"), "{got}");
    }

    #[test]
    fn long_names_stay_bounded() {
        let home = project(&[]);
        for n in 0..200 {
            fs::write(home.path().join(format!("{n:0250}")), "").unwrap();
        }
        let got = run(&home, None, None).unwrap();
        assert!(got.len() < TEXT_MAX + 400, "{}", got.len());
        let shown = got.lines().count() - 1;
        assert!(got.ends_with(&format!("({} more entries are not shown)", 200 - shown)));
    }
}
