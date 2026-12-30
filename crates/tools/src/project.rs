//! Which files a tool opens without asking the user: the project's own, except hidden and secret ones.

use std::{
    io,
    path::{Component, Path, PathBuf},
};

use crate::error::ToolError;

/// Extensions of key files.
const KEY_TYPES: [&str; 6] = ["pem", "key", "p12", "pfx", "keystore", "kdbx"];
/// Extensions of files that hold data, not code. `None` counts as one too.
const DATA_TYPES: [&str; 8] = ["json", "toml", "yaml", "yml", "ini", "csv", "xml", "txt"];

/// Where a path from the model really leads.
#[derive(Debug)]
pub(crate) struct Place {
    /// The path with every link followed.
    pub(crate) real: PathBuf,
    /// Why the user must allow it. `None` for a plain project file.
    pub(crate) why: Option<Box<str>>,
    /// It asks each time, so an "always" is not offered.
    pub(crate) each_time: bool,
}

impl Place {
    /// The same place, with one more reason to ask. The reason is this call and not the path, so it asks each time.
    pub(crate) fn because(mut self, more: &str) -> Self {
        self.why = Some(match self.why {
            None => more.into(),
            Some(why) => format!("{why}, {more}").into(),
        });
        self.each_time = true;
        self
    }
}

/// Finds the file or folder that `asked` leads to. `root` is canonical.
pub(crate) fn find(root: &Path, asked: &str) -> Result<Place, ToolError> {
    // Links are followed first, so the user is asked about the file that would be opened.
    let real = root.join(asked).canonicalize()?;
    Ok(rate(root, real))
}

/// Like [`find`], for a file that may not exist yet.
pub(crate) fn find_new(root: &Path, asked: &str) -> Result<Place, ToolError> {
    let path = root.join(asked);
    for dir in path.ancestors() {
        let mut real = match dir.canonicalize() {
            Ok(real) => real,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        };
        for part in path.strip_prefix(dir).unwrap_or(&path).components() {
            // `new/../x` could be a link that nobody followed. The kernel refuses such a path too.
            let Component::Normal(name) = part else {
                return Err(ToolError::NoSuchFile);
            };
            real.push(name);
        }
        return Ok(rate(root, real));
    }
    Err(ToolError::NoSuchFile)
}

/// Like [`find`], for the entry itself: a link stays the link, so a delete never takes its target.
pub(crate) fn find_entry(root: &Path, asked: &str) -> Result<Place, ToolError> {
    let path = root.join(asked);
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(ToolError::HoldsProject);
    };
    let real = dir.canonicalize()?.join(name);
    real.symlink_metadata()?;
    if root.starts_with(&real) {
        return Err(ToolError::HoldsProject);
    }
    Ok(rate(root, real))
}

/// Says why the user must allow `real`, a path with no links in it.
fn rate(root: &Path, real: PathBuf) -> Place {
    let why = match real.strip_prefix(root) {
        Err(_) => Some("outside the project".into()),
        Ok(inside) => is_private(inside).then(|| "hidden or secret".into()),
    };
    Place {
        real,
        why,
        each_time: false,
    }
}

/// The path is hidden, or its name looks like it holds a key or a password.
pub(crate) fn is_private(path: &Path) -> bool {
    is_hidden(path) || is_secret(path)
}

/// Any part of the path starts with a dot.
fn is_hidden(path: &Path) -> bool {
    path.components().any(|part| match part {
        Component::Normal(name) => name.as_encoded_bytes().starts_with(b"."),
        _ => true,
    })
}

/// The name looks like it holds a key or a password.
fn is_secret(path: &Path) -> bool {
    let part =
        |part: Option<&std::ffi::OsStr>| part.map(|p| p.to_string_lossy().to_ascii_lowercase());
    let stem = part(path.file_stem()).unwrap_or_default();
    let kind = part(path.extension());
    let kind = kind.as_deref();
    let is_key = kind.is_some_and(|k| KEY_TYPES.contains(&k))
        || ["id_rsa", "id_ed25519", "id_ecdsa"]
            .iter()
            .any(|name| stem.contains(name));
    // `credentials.rs` is code, `credentials.json` is not.
    let is_data = kind.is_none_or(|k| DATA_TYPES.contains(&k));
    is_key
        || is_data
            && ["credentials", "secrets"]
                .iter()
                .any(|name| stem.contains(name))
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::symlink};

    use super::*;

    #[test]
    fn only_plain_project_files_need_no_question() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let root = home.join("proj");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        for file in [
            "outside.txt",
            "proj/src/a.rs",
            "proj/src/credentials.rs",
            "proj/.env",
            "proj/.git/config",
            "proj/server.pem",
            "proj/credentials.json",
            "proj/id_rsa",
        ] {
            fs::write(home.join(file), "x").unwrap();
        }
        symlink(home.join("outside.txt"), root.join("out")).unwrap();
        symlink(root.join(".env"), root.join("env")).unwrap();
        symlink(root.join("src/a.rs"), root.join("a")).unwrap();
        // A sibling whose name starts like the project's.
        fs::create_dir(home.join("proj-2")).unwrap();
        fs::write(home.join("proj-2/b"), "x").unwrap();

        let absolute = root.join("src/a.rs");
        for asked in [
            "src/a.rs",
            "./src/../src/a.rs",
            "a",
            "src/credentials.rs",
            absolute.to_str().unwrap(),
        ] {
            assert_eq!(find(&root, asked).unwrap().why, None, "{asked}");
        }
        for (asked, why) in [
            ("../outside.txt", "outside"),
            ("/etc/passwd", "outside"),
            ("out", "outside"),
            ("../proj-2/b", "outside"),
            (".env", "secret"),
            ("env", "secret"),
            (".git/config", "secret"),
            ("server.pem", "secret"),
            ("credentials.json", "secret"),
            ("id_rsa", "secret"),
        ] {
            let got = find(&root, asked).unwrap().why.unwrap();
            assert!(got.contains(why), "{asked}: {got}");
        }
        for (asked, why) in [("nope", "no such file"), ("a\0b", "cannot read it")] {
            let got = find(&root, asked).unwrap_err().to_string();
            assert!(got.contains(why), "{asked}: {got}");
        }
        // A new file in a new folder, and never through a `..` that nobody followed.
        assert_eq!(find_new(&root, "new/a").unwrap().real, root.join("new/a"));
        assert_eq!(find_new(&root, "new/a").unwrap().why, None);
        assert!(find_new(&root, "new/../out").is_err());
        for (asked, why) in [
            ("new/.env", "secret"),
            ("../new", "outside"),
            ("out", "outside"),
        ] {
            let got = find_new(&root, asked).unwrap().why.unwrap();
            assert!(got.contains(why), "{asked}: {got}");
        }
        // A link is the entry. Nothing that holds the project is one.
        assert_eq!(find_entry(&root, "out").unwrap().real, root.join("out"));
        for asked in [".", "..", "../proj", "src/..", "/"] {
            assert!(find_entry(&root, asked).is_err(), "{asked}");
        }
        // The question names the target, not the link.
        assert_eq!(find(&root, "env").unwrap().real, root.join(".env"));
    }
}
