//! `get_mcp_schema` and `call_mcp_tool`: the tools of the user's MCP servers. All that a server says is data from a
//! stranger, so it is masked and cut like the output of a command.

use std::{fmt::Write, sync::Arc};

use lazyrig_core::{
    event::{ALWAYS_MAX, ApprovalRequest},
    mcp::is_server_name,
    prompt::ToolDef,
    scope::Scope,
    time::WatchKind,
};
use lazyrig_mcp::{Block, McpError, Reply, Servers, ToolSchema};
use lazyrig_ports::{PreparedCall, ToolOutput};
use serde::Deserialize;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    Tools,
    error::ToolError,
    failed,
    output::Output,
    printable,
    text::{one_line, shown},
};

/// Most tool names of one server in a list.
const NAMES_MAX: usize = 100;
/// The code of a server that does not take the arguments.
const WRONG_ARGS: &str = "-32602";

/// What the model sees.
pub(crate) const SCHEMA: ToolDef = ToolDef {
    name: "get_mcp_schema",
    description: "Show what the tools of an MCP server do and which arguments they take. list_plugins gives the \
                  servers. Name the tools you need: all of a server can be long.",
    params: r#"{"type":"object","properties":{"server":{"type":"string"},"tools":{"type":"array","items":{"type":"string"}}},"required":["server"]}"#,
};

/// What the model sees.
pub(crate) const CALL: ToolDef = ToolDef {
    name: "call_mcp_tool",
    description: "Call a tool of an MCP server of the user. Its arguments must fit the schema from get_mcp_schema. \
                  The user is asked first.",
    params: r#"{"type":"object","properties":{"target":{"type":"string","description":"server:tool, such as github:get_issue"},"args":{"type":"object"}},"required":["target","args"]}"#,
};

/// Arguments of [`SCHEMA`].
#[derive(Deserialize)]
struct Schema {
    server: String,
    tools: Option<Vec<String>>,
}

/// Arguments of [`CALL`].
#[derive(Deserialize)]
struct Call {
    target: String,
    #[serde(default)]
    args: Map<String, Value>,
}

/// Checks a `get_mcp_schema` call. It needs no yes: the user declared the server, and no tool of it runs.
pub(crate) fn prepare_schema<'a>(
    tools: &'a Tools,
    servers: &Arc<Servers>,
    args: &str,
    stop: &'a CancellationToken,
) -> PreparedCall<'a> {
    let args: Schema = match serde_json::from_str(args) {
        Ok(args) => args,
        Err(err) => return failed("", err.into()),
    };
    let servers = Arc::clone(servers);
    PreparedCall {
        subject: None,
        label: printable(&args.server),
        ask: None,
        run: Box::pin(async move {
            match servers.tools(&args.server, stop).await {
                Ok(all) => tools.kept(&render_schemas(&all, args.tools.as_deref()), false),
                Err(why) => tools.kept(&format!("error: {why}\n"), true),
            }
        }),
    }
}

/// Checks a `call_mcp_tool` call. It asks: nobody here knows what the tool does.
pub(crate) fn prepare_call<'a>(
    tools: &'a Tools,
    servers: &Arc<Servers>,
    args: &str,
    stop: &'a CancellationToken,
) -> PreparedCall<'a> {
    let Call { target, args } = match serde_json::from_str(args) {
        Ok(args) => args,
        Err(err) => return failed("", err.into()),
    };
    let Some((server, tool)) = target
        .split_once(':')
        .filter(|(server, tool)| is_server_name(server) && !tool.is_empty())
    else {
        return failed(&target, ToolError::BadTarget);
    };
    // Before the question: the user should not think about a call that cannot work.
    let Some(info) = servers.list().into_iter().find(|s| *s.name == *server) else {
        return failed(&target, McpError::NoServer.into());
    };
    let has_tool = |all: &Arc<[ToolSchema]>| all.iter().any(|one| *one.name == *tool);
    if info.tools.as_ref().is_some_and(|all| !has_tool(all)) {
        return failed(&target, ToolError::NoSuchMcpTool);
    }

    let ask = ApprovalRequest {
        tool: CALL.name.into(),
        target: shown(&format!("{target} {}", Value::Object(args.clone()))).into(),
        why: format!("sends this to the MCP server {server}, which can do what you can").into(),
        change: None,
        always: can_be_always(&target).then(|| target.as_str().into()),
    };
    let servers = Arc::clone(servers);
    let (server, tool) = (server.to_owned(), tool.to_owned());
    PreparedCall {
        label: printable(&target),
        subject: Some(target.as_str().into()),
        ask: Some(ask),
        run: Box::pin(async move {
            let ended = stop.child_token();
            let (kind, owner) = (WatchKind::McpCall, Scope::Session);
            let watch = tools
                .clock
                .watch(kind, owner, None, None, None, ended.clone());
            let reply = servers.call(&server, &tool, args, watch.pulse(), &ended);
            let (mut text, is_wrong) = match reply.await {
                Err(McpError::Stopped) if watch.expired().is_some() => {
                    return failed("", ToolError::McpTime).run.await;
                }
                Err(why) => (format!("error: {why}\n"), true),
                Ok(reply) => (render(&reply), reply.is_error),
            };
            // Saves the model a step: it guessed the arguments.
            if is_wrong
                && text.contains(WRONG_ARGS)
                && let Ok(all) = servers.tools(&server, &ended).await
            {
                text.push_str(&render_schemas(&all, Some(&[tool])));
            }
            tools.kept(&text, is_wrong)
        }),
    }
}

impl Tools {
    /// A text of a server as a result: masked, cut for the model, and whole in the session.
    fn kept(&self, text: &str, failed: bool) -> ToolOutput {
        let mut output = Output::kept_in(self.session.spool());
        output.push(text.as_bytes());
        let (text, kept) = output.finish(false);
        ToolOutput {
            text,
            failed,
            change: None,
            kept,
            todo: None,
            background: None,
        }
    }
}

/// The servers for `list_plugins`.
pub(crate) fn list(servers: Option<&Arc<Servers>>) -> String {
    let mut text = String::new();
    for server in servers.map(|servers| servers.list()).unwrap_or_default() {
        let tools = match &server.tools {
            None => "get_mcp_schema shows its tools".to_owned(),
            Some(tools) => {
                let shown = tools.iter().take(NAMES_MAX);
                let names: Vec<String> = shown.map(|tool| one_line(&tool.name)).collect();
                let more = match tools.len() - names.len() {
                    0 => String::new(),
                    more => format!(" and {more} more"),
                };
                format!("tools: {}{more}", names.join(" "))
            }
        };
        let _ = writeln!(text, "{} · {tools}", server.name);
    }
    if text.is_empty() {
        text.push_str("(the user has no MCP servers)");
    }
    text
}

/// Whether an "always" can cover `target`. In the list of what is allowed, some characters stand for others.
fn can_be_always(target: &str) -> bool {
    let is_plain =
        |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/' | b':');
    target.len() <= ALWAYS_MAX && target.bytes().all(is_plain)
}

/// The tools with these names, or all of them, each with its schema.
fn render_schemas(all: &[ToolSchema], names: Option<&[String]>) -> String {
    let is_wanted = |tool: &&ToolSchema| {
        names.is_none_or(|names| names.iter().any(|name| **name == *tool.name))
    };
    let mut text = String::new();
    for tool in all.iter().filter(is_wanted) {
        let (name, about) = (one_line(&tool.name), one_line(&tool.about));
        let _ = writeln!(text, "{name}  {about}\n{}", tool.args);
    }
    if text.is_empty() {
        let known: Vec<String> = all.iter().map(|tool| one_line(&tool.name)).collect();
        let _ = writeln!(text, "(no such tool, the server has: {})", known.join(" "));
    }
    text
}

/// The parts of a reply as text.
fn render(reply: &Reply) -> String {
    let mut out = String::new();
    for block in &reply.blocks {
        let _ = match block {
            Block::Dropped { kind, bytes } => {
                writeln!(out, "({kind} of {bytes} bytes, it cannot be shown)")
            }
            // Indented JSON is mostly spaces.
            Block::Text(text) => match serde_json::from_str::<Value>(text) {
                Ok(json @ (Value::Object(_) | Value::Array(_))) => writeln!(out, "{json}"),
                _ => writeln!(out, "{text}"),
            },
        };
    }
    if out.is_empty() {
        out.push_str("(no output)\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use lazyrig_core::{event::CredError, mcp::McpServer, prompt::ToolCall, time::Timeouts};
    use lazyrig_ports::{KeyFuture, McpSecrets, Stops, ToolRunner};
    use lazyrig_ticker::Ticker;

    use super::*;
    use crate::tests::{WEB_TIMEOUT, project_in, session};

    struct NoSecrets;

    impl McpSecrets for NoSecrets {
        fn mcp_secret(&self, _: &str, _: &str) -> KeyFuture<'static> {
            Box::pin(async { Err(CredError::Missing) })
        }
    }

    #[tokio::test]
    async fn a_call_shows_its_arguments_and_a_wrong_one_gets_the_schema() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../mcp/tests/server.sh");
        let declared = McpServer {
            name: "fake".into(),
            cmd: ["sh", script].map(Into::into).into(),
            // Looks like a secret, so it must be masked.
            env: vec![("PLAIN".into(), "password=hunter2hunter2".into())],
            secrets: Vec::new(),
        };
        let clock = Arc::new(Ticker::new(Timeouts::default));
        let servers = Servers::new(
            vec![declared],
            Arc::new(NoSecrets),
            Arc::clone(&clock) as _,
            root.clone(),
        );
        let (_store, session) = session();
        let tools = Tools::new(&project_in(root), clock, session, WEB_TIMEOUT);
        let tools = tools.with_servers(Arc::clone(&servers));

        let never = CancellationToken::new();
        let run = async |name: &str, args: &str| {
            let call = ToolCall {
                id: "1".into(),
                name: name.into(),
                args: args.into(),
                extra: None,
            };
            let stops = Stops {
                turn: &never,
                agent: &never,
            };
            let ready = tools.prepare(&call, stops).await;
            (ready.ask, ready.run.await.text)
        };

        let (_, got) = run("list_plugins", r#"{"what":"mcp"}"#).await;
        assert_eq!(got, "fake · get_mcp_schema shows its tools\n");
        let target = r#"{"target":"fake:env","args":{"n":7}}"#;
        let (ask, got) = run("call_mcp_tool", target).await;
        let ask = ask.unwrap();
        assert_eq!(&*ask.target, r#"fake:env {"n":7}"#);
        assert_eq!(ask.always.as_deref(), Some("fake:env"));
        assert!(!got.contains("hunter2"), "{got}");
        assert!(
            got.contains("(image of 6 bytes, it cannot be shown)"),
            "{got}"
        );

        let (_, got) = run("call_mcp_tool", r#"{"target":"fake:wrong","args":{}}"#).await;
        assert!(got.contains("no such field (-32602)"), "{got}");
        assert!(got.contains("the server has: env slow"), "{got}");
        // It has its list now, so a wrong name is refused before the user is asked.
        for (target, why) in [
            ("fake:nope", "no such tool"),
            ("other:x", "no such server"),
            ("fake", "server:tool"),
        ] {
            let args = format!(r#"{{"target":"{target}","args":{{}}}}"#);
            let (ask, got) = run("call_mcp_tool", &args).await;
            assert!(ask.is_none() && got.contains(why), "{target}: {got}");
        }
        servers.stop_all().await;
    }
}
