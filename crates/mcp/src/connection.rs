//! One running server: its process and the talk with it. The only file that names the MCP library.

use std::{
    collections::VecDeque,
    env,
    path::Path,
    pin::Pin,
    process::Stdio,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use lazyrig_core::{mcp::McpServer, pulse::Pulse, secret::Secret};
use lazyrig_process::{Group, Signal};
use parking_lot::Mutex;
use rmcp::{
    ServiceError,
    model::{
        CallToolRequestParams, CallToolResponse, ClientConfig, ContentBlock, Implementation,
        ResourceContents,
    },
    service::{Peer, RoleClient, RunningService, serve_client},
    transport::async_rw::AsyncRwTransport,
};
use serde_json::{Map, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader, ReadBuf},
    process::{ChildStderr, Command},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{Block, McpError, Reply, ToolSchema};

/// What a server gets of the user's environment. `PATH` finds its program, the others its settings.
const ENV_KEPT: [&str; 6] = ["PATH", "HOME", "USER", "LANG", "TERM", "TMPDIR"];
/// The same, for a family of names.
const ENV_KEPT_PREFIX: &str = "XDG_";
/// Longest message of a server, in bytes. A long list of tools fits, and one endless line cannot fill the memory.
const MESSAGE_MAX: usize = 8 << 20;
/// Most chars kept of an error text of a server.
const ERROR_MAX: usize = 300;
/// How long a server may take to end after its input closed, and once more after it was asked to.
const GRACE: Duration = Duration::from_secs(2);
/// How long the last answer of a server that ended may still be on its way.
const LAST_WORDS: Duration = Duration::from_millis(200);
/// Lines and bytes kept of what a server writes to its error output.
const STDERR_LINES: usize = 20;
const STDERR_LINE_MAX: u64 = 512;

/// The last lines a server wrote to its error output. They can quote a secret, so they are for the user's screen
/// only: never for a log, the model or the session.
pub(crate) type ErrorLines = Arc<Mutex<VecDeque<Box<str>>>>;

/// A server that answered the handshake.
pub(crate) struct Connection {
    peer: Peer<RoleClient>,
    /// Empty once it was stopped.
    running: tokio::sync::Mutex<Option<Running>>,
    /// Fires when the process is gone. Its output is no sign: a helper that it started can hold that open.
    exited: CancellationToken,
    calls: Arc<Calls>,
}

struct Running {
    service: RunningService<RoleClient, ClientConfig>,
    group: Group,
}

impl Connection {
    /// Starts `server` in `root` and shakes hands. What it writes to its error output goes to `errors`.
    pub(crate) async fn open(
        server: &McpServer,
        secrets: &[(Box<str>, Arc<Secret>)],
        root: &Path,
        errors: &ErrorLines,
        stop: &CancellationToken,
    ) -> Result<Self, McpError> {
        errors.lock().clear();
        let spawned = command(server, secrets, root).spawn();
        let mut child = spawned.map_err(|e| McpError::Spawn(e.kind()))?;
        // From here on a drop ends the whole group.
        let group = Group::of(&child);
        let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (Some(stdin), Some(stdout), Some(stderr)) = pipes else {
            return Err(McpError::Gone);
        };
        tokio::spawn(keep_lines(stderr, Arc::clone(errors)));
        let exited = CancellationToken::new();
        let tell = exited.clone();
        tokio::spawn(async move {
            if let Err(e) = child.wait().await {
                tracing::warn!(kind = ?e.kind(), "cannot wait for an mcp server");
            }
            tell.cancel();
        });

        let calls = Arc::<Calls>::default();
        let stdout = Heard {
            stdout,
            calls: Arc::clone(&calls),
        };
        let transport = AsyncRwTransport::new_client(stdout, stdin);
        let transport = transport.with_max_line_length(MESSAGE_MAX);
        let mut info = ClientConfig::default();
        info.client_info = Implementation::new("lazyrig", env!("CARGO_PKG_VERSION"));
        let service = answer(serve_client(info, transport), &exited, stop).await?;
        let service = service.map_err(|e| McpError::Handshake(short(&e.to_string())))?;
        Ok(Self {
            peer: service.peer().clone(),
            running: tokio::sync::Mutex::new(Some(Running { service, group })),
            exited,
            calls,
        })
    }

    /// Every tool it offers.
    pub(crate) async fn tools(
        &self,
        stop: &CancellationToken,
    ) -> Result<Vec<ToolSchema>, McpError> {
        let tools = answer(self.peer.list_all_tools(), &self.exited, stop).await?;
        let tools = tools.map_err(failed)?;
        let tools = tools.into_iter().map(|tool| ToolSchema {
            name: tool.name.into(),
            about: tool.description.unwrap_or_default().into(),
            args: Value::Object((*tool.input_schema).clone())
                .to_string()
                .into(),
        });
        Ok(tools.collect())
    }

    /// Runs one tool. `pulse` beats on each sign of life from the server. Many calls can run at once.
    pub(crate) async fn call(
        &self,
        tool: &str,
        args: Map<String, Value>,
        pulse: Pulse,
        stop: &CancellationToken,
    ) -> Result<Reply, McpError> {
        let _heard = self.calls.add(pulse);
        let params = CallToolRequestParams::new(tool.to_owned()).with_arguments(args);
        // Dropped on a stop, it tells the server to give up.
        let result = answer(self.peer.call_tool_once(params), &self.exited, stop).await?;
        let CallToolResponse::Complete(result) = result.map_err(failed)? else {
            return Err(McpError::NeedsInput);
        };
        let mut blocks: Vec<Block> = result.content.into_iter().map(block).collect();
        if let (true, Some(value)) = (blocks.is_empty(), result.structured_content) {
            blocks.push(Block::Text(value.to_string()));
        }
        Ok(Reply {
            blocks,
            is_error: result.is_error.unwrap_or(false),
        })
    }

    /// Whether it can take a call: the process runs and its output is open.
    pub(crate) fn is_alive(&self) -> bool {
        !self.exited.is_cancelled() && !self.peer.is_transport_closed()
    }

    /// Fires when the process is gone.
    pub(crate) fn exited(&self) -> CancellationToken {
        self.exited.clone()
    }

    /// Closes its input, then ends the whole group. Calls that still run end with `Gone`. A second stop does nothing.
    pub(crate) async fn stop(&self) {
        let Some(running) = self.running.lock().await.take() else {
            return;
        };
        let Running { mut service, group } = running;
        // Closes its input: most servers end by themselves then.
        let _ = service.close_with_timeout(GRACE).await;
        let _ = timeout(GRACE, self.exited.cancelled()).await;
        // Also when it ended: this reaches the helpers that it left behind.
        group.signal(Signal::TERM);
        let _ = timeout(GRACE, self.exited.cancelled()).await;
        drop(group);
        self.exited.cancelled().await;
    }
}

/// Waits for `work` of a server, unless the server ends or the caller stops.
async fn answer<T>(
    work: impl Future<Output = T>,
    exited: &CancellationToken,
    stop: &CancellationToken,
) -> Result<T, McpError> {
    tokio::select! {
        biased;
        () = stop.cancelled() => Err(McpError::Stopped),
        done = work => Ok(done),
        () = async {
            exited.cancelled().await;
            sleep(LAST_WORDS).await;
        } => Err(McpError::Gone),
    }
}

/// The program with an environment of its own: what is kept, then the plain values, then the secrets.
fn command(server: &McpServer, secrets: &[(Box<str>, Arc<Secret>)], root: &Path) -> Command {
    let kept = env::vars_os().filter(|(name, _)| {
        let name = name.to_str().unwrap_or_default();
        ENV_KEPT.contains(&name) || name.starts_with(ENV_KEPT_PREFIX)
    });
    let env = server.env.iter().map(|(name, value)| (&**name, &**value));
    let secrets = secrets
        .iter()
        .map(|(name, value)| (&**name, value.expose()));
    let mut command = Command::new(&*server.cmd[0]);
    command
        .args(server.cmd[1..].iter().map(|arg| &**arg))
        .env_clear()
        .envs(kept)
        .envs(env)
        .envs(secrets)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    command
}

/// Keeps the last lines of `stderr` until it closes. Reads all of it, or the server would block on a full pipe.
async fn keep_lines(stderr: ChildStderr, lines: ErrorLines) {
    let mut stderr = BufReader::new(stderr);
    let mut line = Vec::new();
    loop {
        line.clear();
        // A very long line comes in parts.
        let mut part = (&mut stderr).take(STDERR_LINE_MAX);
        match part.read_until(b'\n', &mut line).await {
            Ok(0) => return,
            Ok(_) => {}
            Err(e) => {
                let text = format!("(the rest cannot be read: {})", e.kind());
                lines.lock().push_back(text.into());
                return;
            }
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end().replace(char::is_control, " ");
        let mut lines = lines.lock();
        if lines.len() == STDERR_LINES {
            lines.pop_front();
        }
        lines.push_back(text.into());
    }
}

/// The library's error as ours.
fn failed(err: ServiceError) -> McpError {
    match err {
        ServiceError::McpError(err) => McpError::Refused {
            code: err.code.0,
            message: short(&err.message),
        },
        ServiceError::ResponseTooLarge { .. } => McpError::TooLarge,
        ServiceError::Cancelled { .. } => McpError::Stopped,
        ServiceError::TransportClosed | ServiceError::TransportSend(_) => McpError::Gone,
        other => McpError::Handshake(short(&other.to_string())),
    }
}

/// A text of the server on one line, cut and without control characters.
fn short(text: &str) -> Box<str> {
    let clean = text.replace(char::is_control, " ");
    clean.chars().take(ERROR_MAX).collect::<String>().into()
}

/// One part of an answer. The model reads text only, so of the rest only the size is left.
fn block(block: ContentBlock) -> Block {
    // Base64 has four chars for three bytes, and fills up with `=`.
    let size = |data: &str| {
        let filled = data.len() - data.trim_end_matches('=').len();
        (data.len() / 4 * 3).saturating_sub(filled)
    };
    match block {
        ContentBlock::Text(text) => Block::Text(text.text),
        ContentBlock::Image(image) => Block::Dropped {
            kind: "image",
            bytes: size(&image.data),
        },
        ContentBlock::Audio(audio) => Block::Dropped {
            kind: "audio",
            bytes: size(&audio.data),
        },
        ContentBlock::Resource(embedded) => match embedded.resource {
            ResourceContents::TextResourceContents { text, .. } => Block::Text(text),
            ResourceContents::BlobResourceContents { blob, .. } => Block::Dropped {
                kind: "file",
                bytes: size(&blob),
            },
            _ => Block::Text("(a resource of an unknown kind)".to_owned()),
        },
        ContentBlock::ResourceLink(link) => Block::Text(format!("resource: {}", link.uri)),
        _ => Block::Text("(a part of an unknown kind)".to_owned()),
    }
}

/// The calls that wait for an answer, each under a number of its own.
#[derive(Default)]
struct Calls(Mutex<Waiting>);

#[derive(Default)]
struct Waiting {
    next: u64,
    pulses: Vec<(u64, Pulse)>,
}

/// One waiting call. Dropped, it counts as answered.
struct Call {
    calls: Arc<Calls>,
    number: u64,
}

impl Calls {
    fn add(self: &Arc<Self>, pulse: Pulse) -> Call {
        let mut waiting = self.0.lock();
        let number = waiting.next;
        waiting.next += 1;
        waiting.pulses.push((number, pulse));
        let calls = Arc::clone(self);
        Call { calls, number }
    }

    fn beat(&self) {
        for (_, pulse) in &self.0.lock().pulses {
            pulse.beat();
        }
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let mut waiting = self.calls.0.lock();
        waiting.pulses.retain(|(number, _)| *number != self.number);
    }
}

/// The output of a server. Each read of something is a sign of life for all its calls.
struct Heard<R> {
    stdout: R,
    calls: Arc<Calls>,
}

impl<R: AsyncRead + Unpin> AsyncRead for Heard<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let read = Pin::new(&mut self.stdout).poll_read(cx, buf);
        if buf.filled().len() > before {
            self.calls.beat();
        }
        read
    }
}
