//! The tools a model can use. Everything in a call comes from the model, so each tool checks its own input.

mod error;
mod list_dir;
mod project;
mod read_file;
mod search_files;
mod text;

use std::path::{Path, PathBuf};

use lazyrig_core::{
    event::ApprovalRequest,
    prompt::{ToolCall, ToolDef},
};
use lazyrig_ports::{PrepareFuture, PreparedCall, ToolOutput, ToolRunner};
use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use error::ToolError;
use project::Place;

/// Every tool, in the order the model sees them.
const DEFS: [ToolDef; 3] = [read_file::DEF, list_dir::DEF, search_files::DEF];
/// Longest label, in chars.
const LABEL_MAX: usize = 80;
/// Added to the question when a call also opens private files.
const WITH_PRIVATE: &str = "with the hidden, ignored and secret files in it";

/// The tools of one project.
pub struct Tools {
    /// The project folder. No tool leaves it without a yes from the user.
    root: PathBuf,
}

impl Tools {
    /// The tools for the project in `root`, a canonical path.
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
}

impl ToolRunner for Tools {
    fn defs(&self) -> &[ToolDef] {
        &DEFS
    }

    fn prepare<'a>(&'a self, call: &'a ToolCall) -> PrepareFuture<'a> {
        Box::pin(async move {
            let (root, args) = (&self.root, &call.args);
            match &*call.name {
                "read_file" => prepare::<read_file::Args>("read_file", root, args).await,
                "list_dir" => prepare::<list_dir::Args>("list_dir", root, args).await,
                "search_files" => prepare::<search_files::Args>("search_files", root, args).await,
                _ => failed("", &ToolError::UnknownTool),
            }
        })
    }
}

/// One tool, as the arguments of one call.
trait Tool: DeserializeOwned + Send + 'static {
    /// The file or folder it works on, as the model wrote it.
    fn path(&self) -> &str;

    /// What the user sees next to the tool's name.
    fn label(&self) -> &str {
        self.path()
    }

    /// It also opens the private files inside `path`.
    fn opens_private(&self) -> bool {
        false
    }

    /// The blocking work on `path`, the real path of [`Tool::path`]. Gives up when `stop` is cancelled.
    fn run(&self, root: &Path, path: &Path, stop: &CancellationToken) -> Result<String, ToolError>;
}

/// Reads the arguments and finds the path. The work it gives back opens that same path.
async fn prepare<'a, T: Tool>(name: &str, root: &Path, args: &str) -> PreparedCall<'a> {
    let tool: T = match serde_json::from_str(args) {
        Ok(tool) => tool,
        Err(err) => return failed("", &err.into()),
    };
    let (root, asked) = (root.to_owned(), tool.path().to_owned());
    let found = tokio::task::spawn_blocking(move || (project::find(&root, &asked), root)).await;
    let (place, root) = match found {
        Ok((Ok(place), root)) => (place, root),
        Ok((Err(err), _)) => return failed(tool.label(), &err),
        Err(_) => return failed(tool.label(), &ToolError::Crashed),
    };
    PreparedCall {
        label: printable(tool.label()),
        ask: approval(name, &root, &place, tool.opens_private()),
        run: Box::pin(async move {
            output(blocking(move |stop| tool.run(&root, &place.real, stop)).await)
        }),
    }
}

/// What the user must allow, or `None` when the call may run at once.
fn approval(name: &str, root: &Path, place: &Place, private: bool) -> Option<ApprovalRequest> {
    let why = match (place.why, private) {
        (None, false) => return None,
        (Some(why), false) => why.into(),
        (None, true) => WITH_PRIVATE.into(),
        (Some(why), true) => format!("{why}, {WITH_PRIVATE}").into(),
    };
    let shown = match place.real.strip_prefix(root) {
        Ok(inside) if inside.as_os_str().is_empty() => Path::new("."),
        Ok(inside) => inside,
        Err(_) => &place.real,
    };
    #[expect(
        clippy::unnecessary_debug_formatting,
        reason = "it keeps every byte and escapes the odd ones, so a file name cannot pose as another"
    )]
    let target = format!("{shown:?}").into();
    Some(ApprovalRequest {
        tool: name.into(),
        target,
        why,
    })
}

/// Runs `work` off the runtime. When the turn stops, this future drops and `work` sees `stop` cancelled.
async fn blocking(
    work: impl FnOnce(&CancellationToken) -> Result<String, ToolError> + Send + 'static,
) -> Result<String, ToolError> {
    let stop = CancellationToken::new();
    let _guard = stop.clone().drop_guard();
    let done = tokio::task::spawn_blocking(move || work(&stop)).await;
    done.unwrap_or(Err(ToolError::Crashed))
}

/// A call that cannot run: its work only says why.
fn failed<'a>(label: &str, why: &ToolError) -> PreparedCall<'a> {
    let text = format!("error: {why}");
    PreparedCall {
        label: printable(label),
        ask: None,
        run: Box::pin(async { ToolOutput { text, failed: true } }),
    }
}

/// The result as the model reads it.
fn output(result: Result<String, ToolError>) -> ToolOutput {
    let failed = result.is_err();
    let text = result.unwrap_or_else(|why| format!("error: {why}"));
    ToolOutput { text, failed }
}

/// `text` cut short and without control characters, so a model cannot steer the terminal.
fn printable(text: &str) -> Box<str> {
    let clean = text.chars().filter(|c| !c.is_control());
    clean.take(LABEL_MAX).collect::<String>().into()
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::symlink};

    use super::*;

    fn call(name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: "1".into(),
            name: name.into(),
            args: args.into(),
            extra: None,
        }
    }

    #[tokio::test]
    async fn a_bad_call_is_an_answer_not_a_crash() {
        let home = tempfile::tempdir().unwrap();
        let tools = Tools::new(home.path().canonicalize().unwrap());
        for (name, args, why) in [
            ("rm", "{}", "no such tool"),
            ("read_file", "not json", "arguments"),
            ("read_file", "{}", "arguments"),
            ("read_file", r#"{"path":"\u001b[31mx"}"#, "no such file"),
            ("list_dir", r#"{"depth":-1}"#, "arguments"),
        ] {
            let call = call(name, args);
            let ready = tools.prepare(&call).await;
            assert!(ready.ask.is_none(), "{name}");
            assert!(!ready.label.contains('\u{1b}'), "{:?}", ready.label);
            let out = ready.run.await;
            assert!(out.failed, "{name}");
            assert!(out.text.contains(why), "{}", out.text);
        }
    }

    #[tokio::test]
    async fn the_question_names_what_would_really_open() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let root = home.join("proj");
        fs::create_dir(&root).unwrap();
        for file in ["proj/a", "proj/.env", "proj/.\u{202e}b", "other"] {
            fs::write(home.join(file), "text").unwrap();
        }
        symlink(root.join(".env"), root.join("notes")).unwrap();
        let other = home.join("other");
        let other = other.to_str().unwrap();
        let tools = Tools::new(root);

        let secret = Some("hidden or secret");
        for (name, args, target, why) in [
            ("read_file", r#"{"path":"a"}"#, "", None),
            ("list_dir", r#"{"hidden":true}"#, "", None),
            ("read_file", r#"{"path":"notes"}"#, ".env", secret),
            (
                "search_files",
                r#"{"pattern":"x","path":".env"}"#,
                ".env",
                secret,
            ),
            (
                "read_file",
                r#"{"path":"../other"}"#,
                other,
                Some("outside the project"),
            ),
            ("read_file", r#"{"path":".\u202eb"}"#, ".\\u{202e}b", secret),
            (
                "search_files",
                r#"{"pattern":"x","hidden":true}"#,
                ".",
                Some(WITH_PRIVATE),
            ),
            (
                "search_files",
                r#"{"pattern":"x","path":"..","hidden":true}"#,
                home.to_str().unwrap(),
                Some("outside the project, with the hidden, ignored and secret files in it"),
            ),
        ] {
            let call = call(name, args);
            let ask = tools.prepare(&call).await.ask;
            let got = ask.as_ref().map(|ask| (&*ask.target, &*ask.why));
            let target = format!("\"{target}\"");
            assert_eq!(got, why.map(|why| (&*target, why)), "{name} {args}");
        }
    }

    // Only Linux takes a file name that is not UTF-8.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn two_files_never_look_the_same_in_a_question() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let tools = Tools::new(root.clone());
        let mut shown = Vec::new();
        for (link, name) in [("a", &b".env-\xFE"[..]), ("b", b".env-\xFF")] {
            let file = root.join(OsStr::from_bytes(name));
            fs::write(&file, "x").unwrap();
            symlink(&file, root.join(link)).unwrap();
            let call = call("read_file", &format!(r#"{{"path":"{link}"}}"#));
            shown.push(tools.prepare(&call).await.ask.unwrap().target);
        }
        assert_ne!(shown[0], shown[1]);
    }

    #[tokio::test]
    async fn an_allowed_call_opens_the_file_the_user_saw() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        fs::write(root.join(".env"), "asked").unwrap();
        fs::write(root.join(".other"), "not asked").unwrap();
        symlink(root.join(".env"), root.join("link")).unwrap();
        let tools = Tools::new(root.clone());
        let call = call("read_file", r#"{"path":"link"}"#);

        let ready = tools.prepare(&call).await;
        assert_eq!(&*ready.ask.unwrap().target, "\".env\"");
        // The link moves while the user thinks.
        fs::remove_file(root.join("link")).unwrap();
        symlink(root.join(".other"), root.join("link")).unwrap();

        assert_eq!(ready.run.await.text, "1\tasked\n");
    }

    #[tokio::test]
    async fn a_stopped_call_stops_its_work() {
        let (started, on_start) = tokio::sync::oneshot::channel();
        let (stopped, on_stop) = tokio::sync::oneshot::channel();
        let work = |stop: &CancellationToken| {
            started.send(()).unwrap();
            // Ends on its own too, so a broken stop fails the test and does not hang it.
            for _ in 0..500 {
                if stop.is_cancelled() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            stopped.send(stop.is_cancelled()).unwrap();
            Ok(String::new())
        };
        let call = tokio::spawn(blocking(work));
        on_start.await.unwrap();
        call.abort();
        assert!(on_stop.await.unwrap());
    }
}
