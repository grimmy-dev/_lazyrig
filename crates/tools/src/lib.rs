//! The tools a model can use. Everything in a call comes from the model, so each tool checks its own input.

mod address;
mod change;
mod danger;
mod delete;
mod edit_file;
mod error;
mod fetch_url;
mod harmless;
mod list_dir;
mod live;
mod mcp;
mod memory;
mod output;
mod page;
mod project;
mod read_file;
mod recall;
mod search_files;
mod seen;
mod shell;
mod skill;
mod text;
mod todo;
mod write_file;

pub use output::clean;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use lazyrig_core::{
    event::{ALWAYS_MAX, ApprovalRequest, FileChange},
    prompt::{ToolCall, ToolDef},
};
use lazyrig_disk::paths::Project;
use lazyrig_mcp::Servers;
use lazyrig_ports::{
    Clock, NamedFuture, PrepareFuture, PreparedCall, Stops, ToolOutput, ToolRunner,
};
use lazyrig_skills::Skills;
use lazyrig_store::Session;
use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use error::ToolError;
use fetch_url::Pages;
use live::Live;
use project::Place;
use seen::Seen;

/// Every tool, in the order the model sees them.
const DEFS: [ToolDef; 14] = [
    read_file::DEF,
    list_dir::DEF,
    search_files::DEF,
    edit_file::DEF,
    write_file::DEF,
    delete::DEF,
    shell::DEF,
    fetch_url::DEF,
    recall::DEF,
    todo::WRITE,
    todo::COMPLETE,
    memory::DEF,
    skill::LIST,
    skill::LOAD,
];
/// The tools of a subagent. It has no plan and no memory of its own, and those of the session are not for it.
const SUBAGENT_DEFS: [ToolDef; 11] = [
    read_file::DEF,
    list_dir::DEF,
    search_files::DEF,
    edit_file::DEF,
    write_file::DEF,
    delete::DEF,
    shell::DEF,
    fetch_url::DEF,
    recall::DEF,
    skill::LIST,
    skill::LOAD,
];
/// Longest label, in chars.
const LABEL_MAX: usize = 80;

/// The tools whose calls a rule of the user can cover. The others work on nothing that is the user's.
pub const WITH_RULES: [&str; 9] = [
    "read_file",
    "list_dir",
    "search_files",
    "edit_file",
    "write_file",
    "delete",
    "shell",
    "fetch_url",
    "call_mcp_tool",
];

/// The tools of one project.
pub struct Tools {
    /// The project folder. No tool leaves it without a yes from the user.
    root: PathBuf,
    /// Ends a command that runs too long.
    clock: Arc<dyn Clock>,
    /// The talk these tools run for.
    session: Arc<Session>,
    seen: Arc<Seen>,
    pages: Arc<Pages>,
    /// The folders of kept facts.
    memory: Arc<[PathBuf; 2]>,
    live: Live,
    skills: Skills,
    /// What it offers. A call of any other tool fails.
    defs: Vec<ToolDef>,
    servers: Option<Arc<Servers>>,
    /// How long a web page may take.
    web_timeout: Duration,
    is_subagent: bool,
}

impl Tools {
    /// The tools of `session` for `project`. A web page may take as long as `web_timeout`.
    #[must_use]
    pub fn new(
        project: &Project,
        clock: Arc<dyn Clock>,
        session: Arc<Session>,
        web_timeout: Duration,
    ) -> Self {
        Self {
            root: project.dir.clone(),
            memory: Arc::new(project.memory()),
            clock,
            session,
            seen: Arc::default(),
            pages: Arc::default(),
            live: Live::default(),
            skills: Skills::at(&project.home),
            defs: DEFS.to_vec(),
            servers: None,
            web_timeout,
            is_subagent: false,
        }
    }

    /// Offers the tools of the user's MCP servers too.
    #[must_use]
    pub fn with_servers(mut self, servers: Arc<Servers>) -> Self {
        self.defs.extend([mcp::SCHEMA, mcp::CALL]);
        self.servers = Some(servers);
        self
    }

    /// The tools of a subagent of `session`. What it has read counts for it alone, so it changes no file blindly.
    #[must_use]
    pub fn for_subagent(
        project: &Project,
        clock: Arc<dyn Clock>,
        session: Arc<Session>,
        web_timeout: Duration,
    ) -> Self {
        Self {
            defs: SUBAGENT_DEFS.to_vec(),
            is_subagent: true,
            ..Self::new(project, clock, session, web_timeout)
        }
    }
}

impl ToolRunner for Tools {
    fn defs(&self) -> &[ToolDef] {
        &self.defs
    }

    fn prepare<'a>(&'a self, call: &'a ToolCall, stops: Stops<'a>) -> PrepareFuture<'a> {
        Box::pin(async move {
            let (args, stop) = (&call.args, stops.turn);
            if !self.defs.iter().any(|def| *def.name == *call.name) {
                return failed("", ToolError::UnknownTool);
            }
            match &*call.name {
                "read_file" => {
                    self.prepare_as::<read_file::Args>("read_file", args, stop)
                        .await
                }
                "list_dir" => {
                    self.prepare_as::<list_dir::Args>("list_dir", args, stop)
                        .await
                }
                "search_files" => {
                    self.prepare_as::<search_files::Args>("search_files", args, stop)
                        .await
                }
                "edit_file" => {
                    self.prepare_as::<edit_file::Args>("edit_file", args, stop)
                        .await
                }
                "write_file" => {
                    self.prepare_as::<write_file::Args>("write_file", args, stop)
                        .await
                }
                "delete" => self.prepare_as::<delete::Args>("delete", args, stop).await,
                "shell" => shell::prepare(self, args, stops).await,
                "fetch_url" => {
                    fetch_url::prepare(&self.session, &self.pages, args, self.web_timeout, stop)
                }
                "recall" => recall::prepare(self, args),
                "save_memory" => memory::prepare(&self.memory[0], args),
                "write_todos" => todo::prepare_write(&self.session, args),
                "complete_todos" => todo::prepare_complete(&self.session, args),
                "list_plugins" => skill::prepare_list(&self.skills, self.servers.as_ref(), args),
                "load_skill" => {
                    let session = (!self.is_subagent).then_some(&self.session);
                    skill::prepare_load(&self.skills, session, args)
                }
                name => match &self.servers {
                    Some(servers) if name == mcp::SCHEMA.name => {
                        mcp::prepare_schema(self, servers, args, stop)
                    }
                    Some(servers) if name == mcp::CALL.name => {
                        mcp::prepare_call(self, servers, args, stop)
                    }
                    _ => failed("", ToolError::UnknownTool),
                },
            }
        })
    }

    fn show<'a>(&'a self, path: &'a str, stops: Stops<'a>) -> NamedFuture<'a> {
        Box::pin(async move {
            let place = self.root.join(path);
            let is_dir = blocking(move |_| Ok(place.is_dir())).await;
            let args = serde_json::json!({ "path": path }).to_string();
            // What is not there fails in the read, with the reason.
            let (name, ready) = if is_dir.unwrap_or(false) {
                let name = list_dir::DEF.name;
                let ready = self.prepare_as::<list_dir::Args>(name, &args, stops.turn);
                (name, ready.await)
            } else {
                let name = read_file::DEF.name;
                let ready = self.prepare_as::<read_file::Args>(name, &args, stops.turn);
                (name, ready.await)
            };
            let call = ToolCall {
                id: "@".into(),
                name: name.into(),
                args: args.into(),
                extra: None,
            };
            (call, ready)
        })
    }
}

/// One tool, as the arguments of one call.
trait Tool: DeserializeOwned + Send + 'static {
    /// It changes files, so a stop does not cut it.
    const WRITES: bool = false;

    /// The file or folder it works on, as the model wrote it.
    fn path(&self) -> &str;

    /// What the user sees next to the tool's name.
    fn label(&self) -> &str {
        self.path()
    }

    /// Finds what [`Tool::path`] really is, and why it needs a yes.
    fn place(&self, root: &Path) -> Result<Place, ToolError> {
        project::find(root, self.path())
    }

    /// What it would change, to show in the question. Changes nothing.
    fn preview(&self, _: &Work) -> Result<Option<FileChange>, ToolError> {
        Ok(None)
    }

    /// The blocking work. Gives up when `stop` is cancelled, unless it writes.
    fn run(&self, work: &Work, stop: &CancellationToken) -> Result<Done, ToolError>;
}

/// What a tool works on.
struct Work {
    root: PathBuf,
    /// The real path from [`Tool::place`].
    path: PathBuf,
    seen: Arc<Seen>,
}

/// What a tool gives back.
struct Done {
    /// For the model.
    text: String,
    /// For the user, when it wrote.
    change: Option<FileChange>,
}

impl From<String> for Done {
    fn from(text: String) -> Self {
        Self { text, change: None }
    }
}

impl Tools {
    /// Reads the arguments and finds the path. The work it gives back uses that same path.
    async fn prepare_as<'a, T: Tool>(
        &self,
        name: &'static str,
        args: &str,
        stop: &'a CancellationToken,
    ) -> PreparedCall<'a> {
        let tool: T = match serde_json::from_str(args) {
            Ok(tool) => tool,
            Err(err) => return failed("", err.into()),
        };
        let label = printable(tool.label());
        let (root, seen) = (self.root.clone(), Arc::clone(&self.seen));
        let found = blocking(move |_| {
            let Place {
                real: path,
                why,
                each_time,
            } = tool.place(&root)?;
            let work = Work { root, path, seen };
            let mut ask = why
                .map(|why| approval(name, &tool, &work, why))
                .transpose()?;
            if let Some(ask) = &mut ask
                && !each_time
            {
                ask.always = always_path(&work);
            }
            Ok((tool, work, ask))
        });
        let (tool, work, ask) = match found.await {
            Ok(found) => found,
            Err(err) => return failed(&label, err),
        };
        PreparedCall {
            label,
            subject: Some(rule_path(&work).into()),
            ask,
            run: Box::pin(async move {
                let done = blocking(move |stop| tool.run(&work, stop));
                output(if T::WRITES {
                    done.await
                } else {
                    let done = stop.run_until_cancelled(done).await;
                    done.unwrap_or(Err(ToolError::Stopped))
                })
            }),
        }
    }
}

/// The question for a call that needs a yes. A write that cannot work fails here, before the user is asked.
fn approval(
    name: &str,
    tool: &impl Tool,
    work: &Work,
    why: Box<str>,
) -> Result<ApprovalRequest, ToolError> {
    let shown = match work.path.strip_prefix(&work.root) {
        Ok(inside) if inside.as_os_str().is_empty() => Path::new("."),
        Ok(inside) => inside,
        Err(_) => &work.path,
    };
    #[expect(
        clippy::unnecessary_debug_formatting,
        reason = "it keeps every byte and escapes the odd ones, so a file name cannot pose as another"
    )]
    let target = format!("{shown:?}").into();
    Ok(ApprovalRequest {
        tool: name.into(),
        target,
        why,
        change: tool.preview(work)?,
        always: None,
    })
}

/// The path as a rule names it: `./` and the path in the project, or the whole one.
fn rule_path(work: &Work) -> String {
    match work.path.strip_prefix(&work.root) {
        Ok(inside) => format!("./{}", inside.to_string_lossy()),
        Err(_) => work.path.to_string_lossy().into_owned(),
    }
}

/// What an "always" for this path covers. `None` when it is too long, or not UTF-8, because then two files could
/// share a name.
fn always_path(work: &Work) -> Option<Box<str>> {
    let path = work.path.to_str().map(|_| rule_path(work))?;
    (path.len() <= ALWAYS_MAX).then(|| path.into())
}

/// Runs `work` off the runtime. When this future drops, `work` sees its token cancelled.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce(&CancellationToken) -> Result<T, ToolError> + Send + 'static,
) -> Result<T, ToolError> {
    let stop = CancellationToken::new();
    let _guard = stop.clone().drop_guard();
    let done = tokio::task::spawn_blocking(move || work(&stop)).await;
    done.unwrap_or(Err(ToolError::Crashed))
}

/// A call that cannot run: its work only says why.
fn failed<'a>(label: &str, why: ToolError) -> PreparedCall<'a> {
    PreparedCall {
        label: printable(label),
        subject: None,
        ask: None,
        run: Box::pin(async { output(Err(why)) }),
    }
}

/// The result as the agent takes it.
fn output(result: Result<Done, ToolError>) -> ToolOutput {
    let failed = result.is_err();
    let done = result.unwrap_or_else(|why| format!("error: {why}").into());
    let Done { text, change } = done;
    ToolOutput {
        text,
        failed,
        change,
        kept: None,
        todo: None,
        background: None,
    }
}

/// `text` on one line, cut short and without control characters, so a model cannot steer the terminal.
fn printable(text: &str) -> Box<str> {
    let one_line = text
        .chars()
        .map(|c| if matches!(c, '\n' | '\t') { ' ' } else { c });
    let clean = one_line.filter(|c| !c.is_control());
    clean.take(LABEL_MAX).collect::<String>().into()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{fs, os::unix::fs::symlink, sync::LazyLock};

    use lazyrig_core::{
        ledger::{NewMessage, Role, ToolRecord, Turn},
        provider::{EntityParams, Generation},
        time::Timeouts,
    };
    use lazyrig_ports::Ledger;
    use lazyrig_store::Store;
    use lazyrig_ticker::Ticker;
    use serde_json::json;

    use super::*;

    fn call(name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: "1".into(),
            name: name.into(),
            args: args.into(),
            extra: None,
        }
    }

    /// Short, so the test of a slow page is fast.
    pub(crate) const WEB_TIMEOUT: Duration = Duration::from_secs(2);

    pub(crate) fn project_in(dir: PathBuf) -> Project {
        Project {
            home: dir.join("home"),
            dir,
            key: "p-1".into(),
        }
    }

    fn tools_in(root: PathBuf) -> Tools {
        let (_home, session) = session();
        Tools::new(
            &project_in(root),
            Arc::new(Ticker::new(Timeouts::default)),
            session,
            WEB_TIMEOUT,
        )
    }

    /// A new session, in a folder that is there as long as the first value.
    pub(crate) fn session() -> (tempfile::TempDir, Arc<Session>) {
        let home = tempfile::tempdir().unwrap();
        let store = Store::open(&Project {
            home: home.path().to_path_buf(),
            dir: home.path().to_path_buf(),
            key: "p-1".into(),
        });
        let params = EntityParams {
            provider: "p".parse().unwrap(),
            model: "m1".into(),
            generation: Generation::default(),
        };
        let session = store.unwrap().new_session(&params).unwrap();
        (home, Arc::new(session))
    }

    /// Prepares a call in a turn that nobody stops.
    async fn prepare<'a>(tools: &'a Tools, call: &'a ToolCall) -> PreparedCall<'a> {
        static NEVER: LazyLock<CancellationToken> = LazyLock::new(CancellationToken::new);
        let stops = Stops {
            turn: &NEVER,
            agent: &NEVER,
        };
        tools.prepare(call, stops).await
    }

    #[tokio::test]
    async fn a_bad_call_is_an_answer_not_a_crash() {
        let home = tempfile::tempdir().unwrap();
        let tools = tools_in(home.path().canonicalize().unwrap());
        for (name, args, why) in [
            ("rm", "{}", "no such tool"),
            ("read_file", "not json", "arguments"),
            ("read_file", "{}", "arguments"),
            ("read_file", r#"{"path":"\u001b[31mx"}"#, "no such file"),
            ("list_dir", r#"{"depth":-1}"#, "arguments"),
        ] {
            let call = call(name, args);
            let ready = prepare(&tools, &call).await;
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
        let tools = tools_in(root);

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
                Some("with the hidden, ignored and secret files in it"),
            ),
            (
                "search_files",
                r#"{"pattern":"x","path":"..","hidden":true}"#,
                home.to_str().unwrap(),
                Some("outside the project, with the hidden, ignored and secret files in it"),
            ),
        ] {
            let call = call(name, args);
            let ask = prepare(&tools, &call).await.ask;
            let got = ask.as_ref().map(|ask| (&*ask.target, &*ask.why));
            let target = format!("\"{target}\"");
            assert_eq!(got, why.map(|why| (&*target, why)), "{name} {args}");
            // A yes for good covers a path, never the private files in it.
            let always = ask.is_some_and(|ask| ask.always.is_some());
            let want = why.is_some_and(|why| !why.contains("with the hidden"));
            assert_eq!(always, want, "{name} {args}");
        }
    }

    #[tokio::test]
    async fn a_rule_sees_what_a_call_works_on_also_when_it_needs_no_yes() {
        let (_home, root, tools) = project();
        fs::write(root.join("a"), "x").unwrap();
        symlink(root.join("a"), root.join("link")).unwrap();
        let long = "x".repeat(600);
        let shell = format!(r#"{{"cmd":"{long}"}}"#);
        for (name, args, want) in [
            ("read_file", r#"{"path":"link"}"#, Some("./a")),
            ("read_file", r#"{"path":"/etc/hosts"}"#, Some("/etc/hosts")),
            ("list_dir", "{}", Some("./")),
            ("search_files", r#"{"pattern":"x"}"#, Some("./")),
            ("write_file", r#"{"path":"b","content":""}"#, Some("./b")),
            ("delete", r#"{"path":"a"}"#, Some("./a")),
            ("shell", r#"{"cmd":"ls"}"#, Some("ls")),
            // Too long for an "always", never for a rule that forbids.
            ("shell", &shell, Some(&*long)),
            (
                "fetch_url",
                r#"{"url":"https://a.test/b"}"#,
                Some("https://a.test/b"),
            ),
            ("list_plugins", r#"{"what":"skills"}"#, None),
        ] {
            let call = call(name, args);
            let subject = prepare(&tools, &call).await.subject;
            assert_eq!(subject.as_deref(), want, "{name} {args}");
            assert_eq!(WITH_RULES.contains(&name), want.is_some(), "{name}");
        }
        for name in WITH_RULES {
            let all = [&DEFS[..], &[mcp::CALL]].concat();
            assert!(all.iter().any(|def| def.name == name), "{name}");
        }
    }

    // Only Linux takes a file name that is not UTF-8.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn two_files_never_look_the_same_in_a_question() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let tools = tools_in(root.clone());
        let mut shown = Vec::new();
        for (link, name) in [("a", &b".env-\xFE"[..]), ("b", b".env-\xFF")] {
            let file = root.join(OsStr::from_bytes(name));
            fs::write(&file, "x").unwrap();
            symlink(&file, root.join(link)).unwrap();
            let call = call("read_file", &format!(r#"{{"path":"{link}"}}"#));
            let ask = prepare(&tools, &call).await.ask.unwrap();
            assert_eq!(ask.always, None);
            shown.push(ask.target);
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
        let tools = tools_in(root.clone());
        let call = call("read_file", r#"{"path":"link"}"#);

        let ready = prepare(&tools, &call).await;
        let ask = ready.ask.unwrap();
        assert_eq!(&*ask.target, "\".env\"");
        assert_eq!(ask.always.as_deref(), Some("./.env"));
        // The link moves while the user thinks.
        fs::remove_file(root.join("link")).unwrap();
        symlink(root.join(".other"), root.join("link")).unwrap();

        assert_eq!(ready.run.await.text, "1\tasked\n");
    }

    #[tokio::test]
    async fn a_path_of_the_user_is_read_or_listed_and_can_then_be_edited() {
        let (_home, root, tools) = project();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/a b"), "one\n").unwrap();
        let never = CancellationToken::new();
        let stops = Stops {
            turn: &never,
            agent: &never,
        };
        for (path, name, want) in [
            ("src/a b", "read_file", "1\tone\n"),
            ("src", "list_dir", "a b\n"),
            ("src/", "list_dir", "a b\n"),
            ("no\"pe", "read_file", "error: no such file or folder"),
        ] {
            let (call, ready) = tools.show(path, stops).await;
            assert_eq!(&*call.name, name, "{path}");
            assert_eq!(ready.run.await.text, want, "{path}");
        }
        let edit = json!({"path": "src/a b", "old": "one", "new": "two"});
        let got = run(&tools, "edit_file", &edit).await;
        assert!(got.starts_with("edited"), "{got}");
    }

    /// Runs a call that must not ask, and gives its text.
    async fn run(tools: &Tools, name: &str, args: &serde_json::Value) -> String {
        let call = call(name, &args.to_string());
        let ready = prepare(tools, &call).await;
        assert!(ready.ask.is_none(), "{:?}", ready.ask);
        ready.run.await.text
    }

    fn project() -> (tempfile::TempDir, PathBuf, Tools) {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        (home, root.clone(), tools_in(root))
    }

    #[tokio::test]
    async fn an_edit_needs_a_read_and_never_overwrites_someone_else() {
        let (_home, root, tools) = project();
        let file = root.join("a");
        fs::write(&file, "one\ntwo\n").unwrap();
        let edit = |old, new| json!({"path": "a", "old": old, "new": new});

        let got = run(&tools, "edit_file", &edit("two", "2")).await;
        assert!(got.contains("read the file first"), "{got}");

        run(&tools, "read_file", &json!({"path": "a"})).await;
        let got = run(&tools, "edit_file", &edit("two", "2")).await;
        assert_eq!(got, "edited (+1 -1)\n   1   one\n   2 - two\n   2 + 2\n");
        // Its own write counts as seen.
        run(&tools, "edit_file", &edit("one", "1")).await;
        assert_eq!(fs::read_to_string(&file).unwrap(), "1\n2\n");

        fs::write(&file, "1\n2 by the user\n").unwrap();
        let got = run(&tools, "edit_file", &edit("1", "x")).await;
        assert!(got.contains("changed since"), "{got}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "1\n2 by the user\n");
    }

    #[tokio::test]
    async fn an_edit_that_does_not_fit_says_why() {
        let (_home, root, tools) = project();
        fs::write(root.join("a"), "x\r\ny\r\nx\r\n").unwrap();
        run(&tools, "read_file", &json!({"path": "a"})).await;
        for (old, why) in [
            ("nope", "not in the file"),
            ("", "not in the file"),
            ("x\ny", "\\r\\n"),
            ("x", "matches 2 places"),
        ] {
            let args = json!({"path": "a", "old": old, "new": "z"});
            let got = run(&tools, "edit_file", &args).await;
            assert!(got.contains(why), "{old:?}: {got}");
        }
        let all = json!({"path": "a", "old": "x", "new": "z", "all": true});
        let got = run(&tools, "edit_file", &all).await;
        assert!(got.starts_with("edited (+2 -2)"), "{got}");
        assert_eq!(fs::read(root.join("a")).unwrap(), b"z\r\ny\r\nz\r\n");
    }

    #[tokio::test]
    async fn a_write_makes_a_file_and_never_overwrites_an_unread_one() {
        let (_home, root, tools) = project();
        fs::write(root.join("old"), "mine\n").unwrap();
        let write = |path, content| json!({"path": path, "content": content});

        let got = run(&tools, "write_file", &write("new/a", "1\n2\n")).await;
        assert_eq!(got, "created (+2)");
        let got = run(&tools, "write_file", &write("new/a", "1\n3\n4\n")).await;
        assert_eq!(got, "overwrote (+2 -1)");
        assert_eq!(fs::read_to_string(root.join("new/a")).unwrap(), "1\n3\n4\n");

        let got = run(&tools, "write_file", &write("old", "x")).await;
        assert!(got.contains("read the file first"), "{got}");
        let got = run(&tools, "write_file", &write("new", "x")).await;
        assert!(got.contains("not a file"), "{got}");
        assert_eq!(fs::read_to_string(root.join("old")).unwrap(), "mine\n");
    }

    #[tokio::test]
    async fn a_question_about_a_write_shows_the_change_and_writes_nothing() {
        let (_home, root, tools) = project();
        let args = json!({"path": ".env", "content": "A=1\n"}).to_string();
        let call = call("write_file", &args);
        let ready = prepare(&tools, &call).await;
        let change = ready.ask.unwrap().change.unwrap();
        assert_eq!(&*change.lines, "   1 + A=1\n");
        drop(ready.run);
        assert!(!root.join(".env").exists());
    }

    // Asks only: a test must not fill the user's trash.
    #[tokio::test]
    async fn a_delete_always_asks_and_names_the_link_not_its_target() {
        let (_home, root, tools) = project();
        fs::create_dir(root.join("dir")).unwrap();
        fs::write(root.join("a"), "x").unwrap();
        symlink("/etc", root.join("link")).unwrap();
        let (one, all) = (
            "moves it to the trash",
            "moves the folder and everything in it to the trash",
        );
        for (path, why) in [("a", one), ("link", one), ("dir", all)] {
            let call = call("delete", &json!({"path": path}).to_string());
            let ask = prepare(&tools, &call).await.ask.unwrap();
            assert_eq!(&*ask.target, format!("\"{path}\""));
            assert_eq!(&*ask.why, why);
            assert_eq!(ask.always, None);
        }
        let got = run(&tools, "delete", &json!({"path": "."})).await;
        assert!(got.contains("does not hold the project"), "{got}");
    }

    #[tokio::test]
    async fn recall_gives_an_old_turn_back() {
        let (_home, session) = session();
        let long = "line\n".repeat(8000);
        for (turn, role, content) in [
            (Turn::New, Role::User, "fix the bug"),
            (Turn::Same, Role::Assistant, "fixed in lexer.rs"),
            (Turn::New, Role::User, &long),
        ] {
            let (content, digest) = (content.to_owned(), None);
            let (usage, duration) = (None, None);
            session
                .append(NewMessage {
                    turn,
                    role,
                    content,
                    digest,
                    usage,
                    duration,
                })
                .unwrap();
            if role == Role::Assistant {
                let (name, args, failed) = ("edit_file", r#"{"path":"lexer.rs"}"#, false);
                let (duration, bytes) = (1, 1);
                session
                    .record_tool(ToolRecord {
                        name,
                        args,
                        failed,
                        duration,
                        bytes,
                        output: Some("t0000004".parse().unwrap()),
                    })
                    .unwrap();
            }
        }
        let clock = Arc::new(Ticker::new(Timeouts::default));
        let tools = Tools::new(&project_in("/".into()), clock, session, WEB_TIMEOUT);

        let got = run(&tools, "recall", &json!({"id": "c0000000"})).await;
        let want = "[c0000000]\nuser: fix the bug\nassistant: fixed in lexer.rs\ntools_used(1):\n\
                    edit_file {\"path\":\"lexer.rs\"} → t0000004\n";
        assert_eq!(got, want);

        // A long one comes in parts that fit together.
        let first = run(&tools, "recall", &json!({"id": "c0000001"})).await;
        assert!(first.len() < text::TEXT_MAX + 100, "{}", first.len());
        let (body, next) = first
            .rsplit_once("(more lines follow, continue with offset=")
            .unwrap();
        let next: usize = next.trim_end_matches(')').parse().unwrap();
        assert_eq!(body.lines().count() + 1, next);
        let rest = run(&tools, "recall", &json!({"id": "c0000001", "offset": next})).await;
        assert!(
            rest.starts_with("line\n") && !rest.contains("more lines"),
            "{rest}"
        );

        // One very long line loses nothing either.
        let line = NewMessage {
            turn: Turn::New,
            role: Role::User,
            content: format!("{}end", "é".repeat(5000)),
            digest: None,
            usage: None,
            duration: None,
        };
        tools.session.append(line).unwrap();
        let got = run(&tools, "recall", &json!({"id": "c0000002"})).await;
        assert_eq!(got.matches('é').count(), 5000);
        assert!(got.ends_with("end\n") && !got.contains("line cut"));

        for id in ["c0000009", "t0000000", "x"] {
            let got = run(&tools, "recall", &json!({"id": id})).await;
            assert!(got.contains("no such id"), "{got}");
        }
    }

    #[tokio::test]
    async fn a_subagent_has_its_own_tools_and_its_work_can_be_read_when_it_is_over() {
        let (_home, root, tools) = project();
        let clock = Arc::new(Ticker::new(Timeouts::default));
        let session = Arc::clone(&tools.session);
        let own = Tools::for_subagent(&project_in(root.clone()), clock, session, WEB_TIMEOUT);
        fs::write(root.join("a"), "one\n").unwrap();
        run(&tools, "read_file", &json!({"path": "a"})).await;
        // What the parent has read is new to the subagent.
        let edit = json!({"path": "a", "old": "one", "new": "two"});
        let got = run(&own, "edit_file", &edit).await;
        assert!(got.contains("read the file first"), "{got}");

        let params = EntityParams {
            provider: "p".parse().unwrap(),
            model: "m1".into(),
            generation: Generation::default(),
        };
        let line = |turn, role, content: &str| NewMessage {
            turn,
            role,
            content: content.to_owned(),
            digest: None,
            usage: None,
            duration: None,
        };
        let child = tools.session.new_subagent(&params).unwrap();
        let id = json!({"id": child.id().as_str()});
        child.append(line(Turn::New, Role::User, "task")).unwrap();
        let got = run(&tools, "recall", &id).await;
        assert!(got.contains("still works"), "{got}");
        let reply = line(Turn::Same, Role::Assistant, "found");
        child.append(reply).unwrap();
        let got = run(&tools, "recall", &id).await;
        assert!(got.contains("user: task\nassistant: found"), "{got}");

        // It reads no talk, and it has no memory or plan to write.
        let first = line(Turn::New, Role::User, "private talk");
        tools.session.append(first).unwrap();
        for (name, args, why) in [
            ("recall", json!({"id": "c0000000"}), "no such id"),
            ("recall", id, "no such id"),
            ("save_memory", json!({}), "no such tool"),
            ("write_todos", json!({"items": []}), "no such tool"),
        ] {
            let got = run(&own, name, &args).await;
            assert!(got.contains(why), "{name}: {got}");
        }
    }

    #[tokio::test]
    async fn the_model_loads_a_skill_unless_only_the_user_may() {
        let (_home, root, tools) = project();
        for (name, more) in [("plan", ""), ("deploy", "disable-model-invocation: true\n")] {
            let dir = root.join("home/data/skills").join(name);
            fs::create_dir_all(&dir).unwrap();
            let text = format!("---\ndescription: to {name}\n{more}---\nhow to {name}\n");
            fs::write(dir.join("SKILL.md"), text).unwrap();
        }
        let got = run(&tools, "list_plugins", &json!({"what": "skills"})).await;
        assert_eq!(got, "plan: to plan\n");
        for (name, want) in [
            ("plan", "how to plan"),
            ("deploy", "error: only the user can load this skill"),
            ("../plan", "error: there is no such skill"),
        ] {
            let got = run(&tools, "load_skill", &json!({"name": name})).await;
            assert!(got.starts_with(want), "{name}: {got}");
        }
        let loaded = tools.session.skills().unwrap();
        assert_eq!(loaded, [("plan".to_owned(), "how to plan".to_owned())]);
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
