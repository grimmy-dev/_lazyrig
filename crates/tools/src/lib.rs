//! The tools a model can use. Everything in a call comes from the model, so each tool checks its own input.

mod error;
mod list_dir;
mod project;
mod read_file;
mod search_files;
mod text;

use std::path::{Path, PathBuf};

use lazyrig_core::prompt::{ToolCall, ToolDef};
use lazyrig_ports::{ToolFuture, ToolOutput, ToolRunner};
use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use error::ToolError;

/// Every tool, in the order the model sees them.
const DEFS: [ToolDef; 3] = [read_file::DEF, list_dir::DEF, search_files::DEF];
/// Longest label, in chars.
const LABEL_MAX: usize = 80;

/// The tools of one project.
pub struct Tools {
    /// The project folder. No tool leaves it.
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

    fn run<'a>(&'a self, call: &'a ToolCall) -> ToolFuture<'a> {
        Box::pin(async move {
            let (root, args) = (&self.root, &call.args);
            let (label, result) = match &*call.name {
                "read_file" => {
                    let read = |root: &Path, args: &_, _: &_| read_file::window(root, args);
                    run(root, args, |args| &args.path, read).await
                }
                "list_dir" => run(root, args, list_dir::Args::path, list_dir::list).await,
                "search_files" => run(root, args, |args| &args.pattern, search_files::search).await,
                _ => (String::new(), Err(ToolError::UnknownTool)),
            };
            let failed = result.is_err();
            ToolOutput {
                label: printable(&label),
                text: result.unwrap_or_else(|why| format!("error: {why}")),
                failed,
            }
        })
    }
}

/// Runs the blocking `work` of one call off the runtime. Gives the call's label, and the text or why there
/// is none. When the turn stops, this future drops and `work` sees its token cancelled.
async fn run<A: DeserializeOwned + Send + 'static>(
    root: &Path,
    args: &str,
    label: impl Fn(&A) -> &str,
    work: impl FnOnce(&Path, &A, &CancellationToken) -> Result<String, ToolError> + Send + 'static,
) -> (String, Result<String, ToolError>) {
    let args: A = match serde_json::from_str(args) {
        Ok(args) => args,
        Err(e) => return (String::new(), Err(e.into())),
    };
    let label = label(&args).to_owned();
    let root = root.to_owned();
    let stop = CancellationToken::new();
    let _guard = stop.clone().drop_guard();
    let done = tokio::task::spawn_blocking(move || work(&root, &args, &stop)).await;
    (label, done.unwrap_or(Err(ToolError::Crashed)))
}

/// `text` cut short and without control characters, so a model cannot steer the terminal.
fn printable(text: &str) -> Box<str> {
    let clean = text.chars().filter(|c| !c.is_control());
    clean.take(LABEL_MAX).collect::<String>().into()
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let call = ToolCall {
                id: "1".into(),
                name: name.into(),
                args: args.into(),
                extra: None,
            };
            let out = tools.run(&call).await;
            assert!(out.failed, "{name}");
            assert!(out.text.contains(why), "{}", out.text);
            assert!(!out.label.contains('\u{1b}'), "{:?}", out.label);
        }
    }

    #[tokio::test]
    async fn a_stopped_call_stops_its_work() {
        let (started, on_start) = tokio::sync::oneshot::channel();
        let (stopped, on_stop) = tokio::sync::oneshot::channel();
        let work = |_: &Path, (): &(), stop: &CancellationToken| {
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
        let call = tokio::spawn(run(Path::new("/"), "null", |()| "", work));
        on_start.await.unwrap();
        call.abort();
        assert!(on_stop.await.unwrap());
    }
}
