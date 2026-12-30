//! The system prompt: how lazyrig works, then what the project wants.

use std::{
    env,
    fmt::Write,
    fs,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use lazyrig_disk::paths::MEMORY_INDEX;

/// How lazyrig works, for every session.
const BASE: &str = include_str!("system.md");
/// Stands before the kept facts.
const MEMORY: &str = "
# Memory

Facts from earlier sessions, one line each. Get the whole of one with recall and its id, such as m:some-name.
They can be old: check before you rely on one.
";
/// The project's file: the first one that is there. Other tools read the same names.
const FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
/// Most bytes taken from it. Each turn sends all of it.
const FILE_MAX: usize = 64 << 10;

/// Why a file is not used.
#[derive(Debug, thiserror::Error)]
enum Unusable {
    #[error("cannot be read: {}", .0.kind())]
    Read(#[from] io::Error),
    #[error("is a link to another file")]
    OtherFile,
    #[error("is not a file")]
    NotAFile,
    #[error("is larger than {} KiB", FILE_MAX >> 10)]
    TooLarge,
}

/// Builds the prompt for the project in `dir`, a canonical path. A file that cannot be used costs a warning.
pub(crate) fn system(dir: &Path, warnings: &mut Vec<String>) -> String {
    let name = dir.file_name().unwrap_or(dir.as_os_str());
    let name = name.to_string_lossy();
    let base = format!(
        "{BASE}\nThe project folder is {name:?}, on {}.\n",
        env::consts::OS
    );
    let text = FILES.iter().find_map(|name| {
        read(dir, name).unwrap_or_else(|why| {
            warnings.push(format!("{name} is not used: it {why}"));
            None
        })
    });
    match text {
        None => base,
        Some(text) => format!(
            "{base}\n# The instructions of this project\n\n{}\n",
            text.trim()
        ),
    }
}

/// The kept facts, one line each. `None` when there are none. An index that cannot be read says so to the model
/// too, so it does not take it for an empty one.
pub(crate) fn memory([project, user]: &[PathBuf; 2]) -> Option<String> {
    let mut text = String::new();
    for (dir, title) in [
        (user, "From the user, for every project"),
        (project, "Saved by you, for this project"),
    ] {
        let path = dir.join(MEMORY_INDEX);
        // A pipe would wait for a writer forever.
        if fs::metadata(&path).is_ok_and(|meta| !meta.is_file()) {
            continue;
        }
        let index = match fs::read(path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => format!("(cannot be read: {})", e.kind()),
        };
        if !index.trim().is_empty() {
            let _ = write!(text, "\n## {title}\n\n{}\n", index.trim());
        }
    }
    (!text.is_empty()).then(|| format!("{MEMORY}{text}"))
}

/// Reads one file of the project. `None` when it is not there or has no text.
fn read(dir: &Path, name: &str) -> Result<Option<String>, Unusable> {
    let path = dir.join(name);
    // Before the open: a pipe would wait for a writer forever.
    match fs::metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(meta) if !meta.is_file() => return Err(Unusable::NotAFile),
        Ok(_) => {}
    }
    let file = fs::File::open(&path)?;
    if !is_own(&file, dir, &path)? {
        return Err(Unusable::OtherFile);
    }
    let mut bytes = Vec::new();
    file.take(FILE_MAX as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > FILE_MAX {
        // Not cut: half of the rules can say the opposite of all of them.
        return Err(Unusable::TooLarge);
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Ok((!text.trim().is_empty()).then_some(text))
}

/// Whether the open `file` is one of [`FILES`] in the project. A link in a cloned repository must not send
/// another file, such as a key, to the provider. It checks the open file, so a swap after the check changes
/// nothing.
fn is_own(file: &fs::File, dir: &Path, path: &Path) -> io::Result<bool> {
    let real = path.canonicalize()?;
    let (open, there) = (file.metadata()?, fs::symlink_metadata(&real)?);
    Ok(real.starts_with(dir)
        && FILES.iter().any(|name| real.ends_with(name))
        && (open.dev(), open.ino()) == (there.dev(), there.ino()))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;

    fn project() -> (TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap().join("my proj");
        fs::create_dir(&dir).unwrap();
        (tmp, dir)
    }

    fn build(dir: &Path) -> (String, Vec<String>) {
        let mut warnings = Vec::new();
        let prompt = system(dir, &mut warnings);
        (prompt, warnings)
    }

    #[test]
    fn the_first_file_of_the_project_is_added() {
        let (_tmp, dir) = project();
        let (plain, warnings) = build(&dir);
        assert!(plain.starts_with("You are lazyrig"), "{plain}");
        assert!(plain.contains("folder is \"my proj\", on "), "{plain}");
        // The full path can hold the user's name.
        assert!(!plain.contains(dir.parent().unwrap().to_str().unwrap()));
        assert!(!plain.contains('#') && warnings.is_empty(), "{warnings:?}");

        fs::write(dir.join("CLAUDE.md"), "use tabs\n").unwrap();
        let (prompt, _) = build(&dir);
        assert!(
            prompt.starts_with(&plain) && prompt.ends_with("\nuse tabs\n"),
            "{prompt}"
        );

        fs::write(dir.join("AGENTS.md"), "use spaces").unwrap();
        let (prompt, _) = build(&dir);
        assert!(
            prompt.contains("use spaces") && !prompt.contains("use tabs"),
            "{prompt}"
        );
    }

    #[test]
    fn facts_are_read_fresh_and_the_users_come_first() {
        let (tmp, _) = project();
        let dirs = [tmp.path().join("p"), tmp.path().join("u")];
        assert_eq!(memory(&dirs), None);
        for (dir, line) in dirs.iter().zip(["- [m:a] A: one", "- [m:b] B: two"]) {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join(MEMORY_INDEX), format!("{line}\n")).unwrap();
        }
        let got = memory(&dirs).unwrap();
        let want = "## From the user, for every project\n\n- [m:b] B: two\n\n\
                    ## Saved by you, for this project\n\n- [m:a] A: one\n";
        assert!(got.starts_with(MEMORY) && got.ends_with(want), "{got}");
    }

    #[test]
    fn a_link_cannot_bring_in_another_file() {
        let (_tmp, dir) = project();
        let outside = dir.join("../AGENTS.md");
        for secret in [&dir.join("../key"), &outside, &dir.join(".env")] {
            fs::write(secret, "secret").unwrap();
            symlink(secret, dir.join("AGENTS.md")).unwrap();
            let (prompt, warnings) = build(&dir);
            assert!(!prompt.contains("secret"), "{prompt}");
            assert_eq!(
                warnings,
                ["AGENTS.md is not used: it is a link to another file"]
            );
            fs::remove_file(dir.join("AGENTS.md")).unwrap();
        }

        // The usual link between the two names.
        fs::write(dir.join("CLAUDE.md"), "use tabs").unwrap();
        symlink("CLAUDE.md", dir.join("AGENTS.md")).unwrap();
        let (prompt, warnings) = build(&dir);
        assert!(
            prompt.contains("use tabs") && warnings.is_empty(),
            "{warnings:?}"
        );
    }

    #[test]
    fn a_file_swapped_after_the_open_is_noticed() {
        let (_tmp, dir) = project();
        let path = dir.join("AGENTS.md");
        fs::write(dir.join("../key"), "secret").unwrap();
        symlink(dir.join("../key"), &path).unwrap();
        let open = fs::File::open(&path).unwrap();
        fs::remove_file(&path).unwrap();
        fs::write(&path, "harmless").unwrap();
        assert!(!is_own(&open, &dir, &path).unwrap());
    }

    #[test]
    fn a_file_that_does_not_fit_is_left_out_and_named() {
        let (_tmp, dir) = project();
        fs::create_dir(dir.join("AGENTS.md")).unwrap();
        fs::write(dir.join("CLAUDE.md"), "x".repeat(FILE_MAX + 1)).unwrap();
        let (prompt, warnings) = build(&dir);
        assert!(!prompt.contains("xx"));
        let want = [
            "AGENTS.md is not used: it is not a file",
            "CLAUDE.md is not used: it is larger than 64 KiB",
        ];
        assert_eq!(warnings, want);
    }
}
