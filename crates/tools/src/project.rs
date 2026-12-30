//! Which files a tool opens without asking the user: the project's own, except hidden and secret ones.

use std::path::{Component, Path, PathBuf};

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
    pub(crate) why: Option<&'static str>,
}

/// Finds what `asked` leads to. `root` is canonical.
pub(crate) fn find(root: &Path, asked: &str) -> Result<Place, ToolError> {
    // Links are followed first, so the user is asked about the file that would be opened.
    let real = root.join(asked).canonicalize()?;
    let why = match real.strip_prefix(root) {
        Err(_) => Some("outside the project"),
        Ok(inside) => is_private(inside).then_some("hidden or secret"),
    };
    Ok(Place { real, why })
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
        // The question names the target, not the link.
        assert_eq!(find(&root, "env").unwrap().real, root.join(".env"));
    }
}
