//! What git says about the project folder.

use std::{
    path::Path,
    process::{Command, Stdio},
};

use lazyrig_tui::protocol::Branch;

/// Letters of a commit id that are shown.
const COMMIT: usize = 7;

/// The branch of `dir` and whether something in it changed. `None` when it is in no repository, or git is not there.
/// It can take long in a large folder, so never call it on the runtime.
pub(crate) fn branch(dir: &Path) -> Option<Branch> {
    let output = Command::new("git")
        // The user can work in the same folder: no lock of ours may get in the way.
        .arg("--no-optional-locks")
        // A program that the config of the repository can name for each status.
        .args(["-c", "core.fsmonitor=false"])
        .args(["status", "--porcelain=v2", "--branch"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let output = match output {
        Ok(output) if output.status.success() => output,
        // Most often the folder is in no repository. What git wrote can hold a path, so it stays out of the log.
        Ok(output) => {
            tracing::debug!(code = output.status.code(), "git status failed");
            return None;
        }
        Err(e) => {
            tracing::debug!("git did not start: {}", e.kind());
            return None;
        }
    };
    read(&String::from_utf8_lossy(&output.stdout))
}

/// Reads what `git status` printed.
fn read(status: &str) -> Option<Branch> {
    let header = |name| status.lines().find_map(|line| line.strip_prefix(name));
    let name = match header("# branch.head ")? {
        "(detached)" => {
            let commit = header("# branch.oid ")?;
            commit.get(..COMMIT).unwrap_or(commit)
        }
        name => name,
    };
    Some(Branch {
        name: name.into(),
        has_changes: status.lines().any(|line| !line.starts_with('#')),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_gives_the_branch_and_whether_it_has_changes() {
        let status = |head: &str, rest: &str| {
            format!(
                "# branch.oid 0123456789abcdef\n# branch.head {head}\n# branch.ab +9 -0\n{rest}"
            )
        };
        for (status, want) in [
            (status("fix/input", ""), Some(("fix/input", false))),
            (status("main", "? new.rs\n"), Some(("main", true))),
            (status("(detached)", ""), Some(("0123456", false))),
            (String::new(), None),
        ] {
            let got = read(&status);
            let got = got.as_ref().map(|got| (&*got.name, got.has_changes));
            assert_eq!(got, want, "{status}");
        }
    }
}
