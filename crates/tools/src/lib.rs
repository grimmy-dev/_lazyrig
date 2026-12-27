//! The tools a model can use. Everything in a call comes from the model, so each tool checks its own input.

mod error;
mod project;
mod read_file;

use std::path::PathBuf;

use lazyrig_core::prompt::{ToolCall, ToolDef};
use lazyrig_ports::{ToolFuture, ToolOutput, ToolRunner};

use error::ToolError;

/// Every tool, in the order the model sees them.
const DEFS: [ToolDef; 1] = [read_file::DEF];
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
            let (label, result) = match &*call.name {
                "read_file" => read_file::run(&self.root, &call.args).await,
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
}
