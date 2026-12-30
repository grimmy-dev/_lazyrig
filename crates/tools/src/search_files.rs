//! `search_files`: the lines of the project that match a regex.

use std::{fmt::Write, path::Path};

use lazyrig_core::prompt::ToolDef;
use lazyrig_disk::search::{Found, Grep, grep};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::{
    Done, Tool, Work,
    error::ToolError,
    project::{self, Place, is_private},
    text::{TEXT_MAX, push_line},
};

/// Most matching lines of one call.
const MATCHES_MAX: usize = 200;
/// Why a search with `hidden` needs a yes.
const WITH_PRIVATE: &str = "with the hidden, ignored and secret files in it";

/// What the model sees.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "search_files",
    description: "Search the text files of the user's project with a regex, line by line. Gives each file \
                  with its matching lines as `number: text`, at most 200 per call. An all-lowercase \
                  pattern matches any case. Hidden, gitignored and secret files are \
                  searched only when path names one or hidden is true. The user is asked first for those, \
                  and for a path outside the project.",
    params: r#"{"type":"object","properties":{"pattern":{"type":"string","description":"Regex in Rust syntax, such as fn \\w+_path"},"path":{"type":"string","description":"File or folder to search, from the project folder. The whole project when left out"},"glob":{"type":"string","description":"Only search files that match, such as *.rs or src/**/*.rs, from path. A ! in front leaves them out"},"hidden":{"type":"boolean","description":"Search hidden, gitignored and secret files too"}},"required":["pattern"]}"#,
};

/// Arguments from the model.
#[derive(Deserialize)]
pub(crate) struct Args {
    pattern: String,
    path: Option<String>,
    glob: Option<String>,
    #[serde(default)]
    hidden: bool,
}

impl Tool for Args {
    fn path(&self) -> &str {
        self.path.as_deref().unwrap_or(".")
    }

    fn label(&self) -> &str {
        &self.pattern
    }

    fn place(&self, root: &Path) -> Result<Place, ToolError> {
        let place = project::find(root, self.path())?;
        Ok(if self.hidden {
            place.because(WITH_PRIVATE)
        } else {
            place
        })
    }

    fn run(&self, work: &Work, stop: &CancellationToken) -> Result<Done, ToolError> {
        search(&work.root, &work.path, self, stop).map(Done::from)
    }
}

/// The matching lines under `path`, by file. File names count from `root`.
fn search(
    root: &Path,
    path: &Path,
    args: &Args,
    stop: &CancellationToken,
) -> Result<String, ToolError> {
    let found = grep(
        path,
        &Grep {
            pattern: &args.pattern,
            glob: args.glob.as_deref(),
            // The user allowed `path`, not the private files inside it. `hidden` asks for those too.
            keep: &|file| args.hidden || !is_private(file.strip_prefix(path).unwrap_or(file)),
            hidden: args.hidden,
            context: 0,
            max: MATCHES_MAX,
            stop: &|| stop.is_cancelled(),
        },
    )?;
    Ok(render(root, &found))
}

/// Each file with its lines, then how much was found.
fn render(root: &Path, found: &Found) -> String {
    let mut out = String::new();
    let mut shown = 0;
    'files: for file in &found.files {
        for (i, line) in file.lines.iter().enumerate() {
            if out.len() >= TEXT_MAX {
                break 'files;
            }
            if i == 0 {
                let name = file.path.strip_prefix(root).unwrap_or(&file.path);
                let _ = writeln!(out, "{}", name.display());
            }
            let _ = write!(out, "{}: ", line.n);
            push_line(&mut out, &line.text);
            shown += 1;
        }
    }
    let (matches, files) = (found.matches, found.files_matched);
    let _ = match matches {
        0 => write!(
            out,
            "(no matches; hidden, gitignored and secret files are searched only with hidden=true)"
        ),
        _ if shown < matches => write!(
            out,
            "({shown} of {matches} matches in {files} files, narrow it with glob or path)"
        ),
        _ => write!(out, "({matches} matches in {files} files)"),
    };
    if found.unfinished > 0 {
        let _ = write!(
            out,
            "\n({} files could not be searched to the end)",
            found.unfinished
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn project(files: &[(&str, &str)]) -> TempDir {
        let home = tempfile::tempdir().unwrap();
        for (file, text) in files {
            let path = home.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        home
    }

    fn run(
        home: &TempDir,
        pattern: &str,
        path: Option<&str>,
        glob: Option<&str>,
    ) -> Result<String, ToolError> {
        let args = Args {
            pattern: pattern.to_owned(),
            path: None,
            glob: glob.map(str::to_owned),
            hidden: false,
        };
        let path = path.map_or(home.path().to_owned(), |path| home.path().join(path));
        search(home.path(), &path, &args, &CancellationToken::new())
    }

    #[test]
    fn matches_are_grouped_by_file_from_the_project_folder() {
        let home = project(&[
            ("src/a.rs", "fn parse()\n\nparse(x)\n"),
            ("src/b.md", "Parse\n"),
            ("c.rs", "other\n"),
        ]);
        let all =
            "src/a.rs\n1: fn parse()\n3: parse(x)\nsrc/b.md\n1: Parse\n(3 matches in 2 files)";
        assert_eq!(run(&home, "parse", None, None).unwrap(), all);
        assert_eq!(run(&home, "parse", Some("src"), None).unwrap(), all);
        let one = "src/b.md\n1: Parse\n(1 matches in 1 files)";
        assert_eq!(run(&home, "parse", None, Some("*.md")).unwrap(), one);
        assert_eq!(run(&home, "parse", Some("src/b.md"), None).unwrap(), one);
        assert!(
            run(&home, "nope", None, None)
                .unwrap()
                .starts_with("(no matches")
        );
    }

    #[test]
    fn a_search_shows_private_files_only_when_asked_to() {
        let secret = "token=hit\n";
        let home = project(&[
            (".env", secret),
            (".env.example", secret),
            (".git/config", secret),
            ("server.pem", secret),
            ("conf/credentials.json", secret),
            // Brings a hidden file back into the walk.
            (".gitignore", "!.env.example\n"),
        ]);
        for glob in [None, Some("*"), Some(".env*"), Some("*.pem")] {
            let got = run(&home, "hit", None, glob).unwrap();
            assert!(got.starts_with("(no matches"), "{glob:?}: {got}");
        }
        let got = run(&home, "hit", Some(".env"), None).unwrap();
        assert!(got.starts_with(".env\n1: token=hit\n"), "{got}");

        // A yes to a folder outside the project does not cover the private files in it.
        let project = home.path().join("elsewhere");
        let args = |hidden| Args {
            pattern: "hit".into(),
            path: None,
            glob: None,
            hidden,
        };
        let from = |hidden| {
            let stop = CancellationToken::new();
            search(&project, home.path(), &args(hidden), &stop).unwrap()
        };
        assert!(from(false).starts_with("(no matches"));
        assert!(
            from(true).ends_with("(4 matches in 4 files)"),
            "{}",
            from(true)
        );
    }

    #[test]
    fn many_matches_stay_bounded_and_say_so() {
        let home = project(&[("a", &"hit\n".repeat(300))]);
        let got = run(&home, "hit", None, None).unwrap();
        assert!(
            got.ends_with("(200 of 300 matches in 1 files, narrow it with glob or path)"),
            "{got}"
        );

        let home = project(&[("a", &format!("hit{}\n", "x".repeat(5000)).repeat(100))]);
        let got = run(&home, "hit", None, None).unwrap();
        assert!(got.len() < TEXT_MAX + 2200, "{}", got.len());
        assert!(got.contains("(17 of 100 matches"), "{}", &got[TEXT_MAX..]);
    }

    #[test]
    fn a_file_not_read_to_the_end_is_counted() {
        let long = "x".repeat(9 << 20);
        let home = project(&[("a", &long), ("b", "hit\n")]);
        let got = run(&home, "hit", None, None).unwrap();
        let end = "(1 matches in 1 files)\n(1 files could not be searched to the end)";
        assert!(got.ends_with(end), "{got}");
        let got = run(&home, "nope", None, None).unwrap();
        assert!(
            got.ends_with("(1 files could not be searched to the end)"),
            "{got}"
        );
    }

    #[test]
    fn an_ignored_file_is_searched_only_by_its_path() {
        let home = project(&[
            (".git/config", ""),
            (".gitignore", "*.log\n"),
            ("a.log", "hit\n"),
        ]);
        assert!(
            run(&home, "hit", None, None)
                .unwrap()
                .starts_with("(no matches")
        );
        let got = run(&home, "hit", Some("a.log"), None).unwrap();
        assert!(got.starts_with("a.log\n1: hit\n"), "{got}");
    }

    #[test]
    fn a_bad_pattern_or_glob_is_named() {
        let home = project(&[]);
        for (pattern, glob, why) in [
            ("(", None, r#"the pattern is not valid: "(""#),
            ("x", Some("["), r#"the glob is not valid: "[""#),
        ] {
            let got = run(&home, pattern, None, glob).unwrap_err().to_string();
            assert_eq!(got, why);
        }
    }
}
