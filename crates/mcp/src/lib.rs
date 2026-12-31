//! The MCP servers of the user: programs that offer tools. One starts at its first use and ends when nobody used it
//! for a while. What the model may call, and what it reads, is not decided here.

mod connection;
mod error;

use std::{path::PathBuf, sync::Arc};

use futures_util::future::join_all;
use lazyrig_core::{
    mcp::McpServer,
    pulse::{Hold, Pulse},
    scope::Scope,
    time::WatchKind,
};
use lazyrig_ports::{Clock, McpSecrets, Watch};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use connection::{Connection, ErrorLines};
pub use error::McpError;

/// One tool of a server. All of it is the server's own text.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ToolSchema {
    /// Its name.
    pub name: Box<str>,
    /// What it does.
    pub about: Box<str>,
    /// The JSON schema of its arguments.
    pub args: Box<str>,
}

/// What a tool gave back.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Reply {
    /// Its parts, in order.
    pub blocks: Vec<Block>,
    /// The tool says that it failed.
    pub is_error: bool,
}

/// One part of a [`Reply`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Block {
    /// Text.
    Text(String),
    /// Something the model cannot read. Only its size is left.
    Dropped {
        /// `image`, `audio` or `file`.
        kind: &'static str,
        /// Its size.
        bytes: usize,
    },
}

/// What is known of a server without a call to it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ServerInfo {
    /// Its name.
    pub name: Box<str>,
    /// Its process runs.
    pub is_running: bool,
    /// Its tools, once it was asked for them.
    pub tools: Option<Arc<[ToolSchema]>>,
    /// Why its last start failed.
    pub problem: Option<McpError>,
    /// The last lines of its error output. They can hold a secret: for the user's screen only.
    pub errors: Vec<Box<str>>,
}

/// The declared servers of one run.
pub struct Servers {
    slots: Vec<Slot>,
    secrets: Arc<dyn McpSecrets>,
    clock: Arc<dyn Clock>,
    /// Where they run.
    root: PathBuf,
    /// Set at the end of the run. No server starts after it.
    closing: CancellationToken,
}

/// One declared server.
struct Slot {
    server: McpServer,
    /// Held while it starts or stops, so two calls at once start it once.
    live: tokio::sync::Mutex<Option<Live>>,
    known: Mutex<Known>,
    errors: ErrorLines,
}

/// A server that runs.
struct Live {
    connection: Arc<Connection>,
    /// Fires `spent` when nobody used it for a while.
    idle: Box<dyn Watch>,
    spent: CancellationToken,
}

/// What stays after it stopped.
#[derive(Default)]
struct Known {
    tools: Option<Arc<[ToolSchema]>>,
    problem: Option<McpError>,
}

impl Servers {
    /// The servers in `declared`, which run in `root`. Starts none.
    #[must_use]
    pub fn new(
        declared: Vec<McpServer>,
        secrets: Arc<dyn McpSecrets>,
        clock: Arc<dyn Clock>,
        root: PathBuf,
    ) -> Arc<Self> {
        let slot = |server| Slot {
            server,
            live: tokio::sync::Mutex::default(),
            known: Mutex::default(),
            errors: ErrorLines::default(),
        };
        Arc::new(Self {
            slots: declared.into_iter().map(slot).collect(),
            secrets,
            clock,
            root,
            closing: CancellationToken::new(),
        })
    }

    /// What is known of each server, in the order of the user.
    #[must_use]
    pub fn list(&self) -> Vec<ServerInfo> {
        let info = |slot: &Slot| {
            // One that starts or stops right now is not running.
            let live = slot.live.try_lock();
            let live = live.as_ref().ok().and_then(|live| live.as_ref());
            let known = slot.known.lock();
            ServerInfo {
                name: slot.server.name.clone(),
                is_running: live.is_some_and(|live| live.connection.is_alive()),
                tools: known.tools.clone(),
                problem: known.problem.clone(),
                errors: slot.errors.lock().iter().cloned().collect(),
            }
        };
        self.slots.iter().map(info).collect()
    }

    /// The tools of `server`. Asks it once, and starts it for that.
    ///
    /// # Errors
    /// See [`McpError`].
    pub async fn tools(
        self: &Arc<Self>,
        server: &str,
        stop: &CancellationToken,
    ) -> Result<Arc<[ToolSchema]>, McpError> {
        let slot = self.slot(server)?;
        let known = slot.known.lock().tools.clone();
        if let Some(tools) = known {
            return Ok(tools);
        }
        let (connection, _used) = self.connect(server, stop).await?;
        let tools: Arc<[ToolSchema]> = connection.tools(stop).await?.into();
        slot.known.lock().tools = Some(Arc::clone(&tools));
        Ok(tools)
    }

    /// Runs `tool` of `server`, and starts the server for that. `pulse` beats while the server gives signs of life. A
    /// call is never sent twice: nobody knows what the first one did.
    ///
    /// # Errors
    /// See [`McpError`].
    pub async fn call(
        self: &Arc<Self>,
        server: &str,
        tool: &str,
        args: Map<String, Value>,
        pulse: Pulse,
        stop: &CancellationToken,
    ) -> Result<Reply, McpError> {
        let (connection, _used) = self.connect(server, stop).await?;
        connection.call(tool, args, pulse, stop).await
    }

    /// Ends every server, and starts none after it.
    pub async fn stop_all(&self) {
        self.closing.cancel();
        join_all(self.slots.iter().map(|slot| async {
            let live = slot.live.lock().await.take();
            if let Some(live) = live {
                live.connection.stop().await;
            }
        }))
        .await;
    }

    fn slot(&self, name: &str) -> Result<&Slot, McpError> {
        let slot = self.slots.iter().find(|slot| *slot.server.name == *name);
        slot.ok_or(McpError::NoServer)
    }

    /// The running server `name`, started when it does not run. It does not count as unused while the `Hold` lives.
    async fn connect(
        self: &Arc<Self>,
        name: &str,
        stop: &CancellationToken,
    ) -> Result<(Arc<Connection>, Hold), McpError> {
        let slot = self.slot(name)?;
        let opened = tokio::select! {
            biased;
            () = stop.cancelled() => return Err(McpError::Stopped),
            () = self.closing.cancelled() => return Err(McpError::Stopped),
            opened = self.live(slot, stop) => opened,
        };
        slot.known.lock().problem = opened.as_ref().err().cloned();
        opened
    }

    async fn live(
        self: &Arc<Self>,
        slot: &Slot,
        stop: &CancellationToken,
    ) -> Result<(Arc<Connection>, Hold), McpError> {
        let mut live = slot.live.lock().await;
        if let Some(old) = live.take() {
            // One whose time is up belongs to the task that ends it, also when that task still waits for the lock.
            if old.connection.is_alive() && !old.spent.is_cancelled() {
                let used = (Arc::clone(&old.connection), old.idle.pulse().hold());
                *live = Some(old);
                return Ok(used);
            }
            // What it left behind ends now.
            old.connection.stop().await;
        }

        let server = &slot.server;
        let mut secrets = Vec::new();
        for env in &server.secrets {
            let secret = self.secrets.mcp_secret(&server.name, env).await;
            let secret = secret.map_err(|kind| McpError::Secret {
                env: env.clone(),
                kind,
            })?;
            secrets.push((env.clone(), secret));
        }
        let connection = Connection::open(server, &secrets, &self.root, &slot.errors, stop).await?;
        let connection = Arc::new(connection);

        let spent = CancellationToken::new();
        let (kind, owner) = (WatchKind::McpServer, Scope::Session);
        let idle = self
            .clock
            .watch(kind, owner, None, None, None, spent.clone());
        let used = idle.pulse().hold();
        *live = Some(Live {
            connection: Arc::clone(&connection),
            idle,
            spent: spent.clone(),
        });
        self.end_when_spent(&server.name, &connection, spent);
        tracing::info!(server = &*server.name, "mcp server started");
        Ok((connection, used))
    }

    /// Ends `connection` when `spent` fires, unless another one took its place.
    fn end_when_spent(
        self: &Arc<Self>,
        name: &str,
        connection: &Arc<Connection>,
        spent: CancellationToken,
    ) {
        let (closing, exited) = (self.closing.clone(), connection.exited());
        // Weak ones, so this task keeps neither the servers nor the process alive.
        let (servers, connection) = (Arc::downgrade(self), Arc::downgrade(connection));
        let name: Box<str> = name.into();
        tokio::spawn(async move {
            tokio::select! {
                () = closing.cancelled() => return,
                () = exited.cancelled() => return,
                () = spent.cancelled() => {}
            }
            let (Some(servers), Some(connection)) = (servers.upgrade(), connection.upgrade())
            else {
                return;
            };
            let Ok(slot) = servers.slot(&name) else {
                return;
            };
            let mut live = slot.live.lock().await;
            if live
                .as_ref()
                .is_some_and(|live| Arc::ptr_eq(&live.connection, &connection))
            {
                live.take();
                connection.stop().await;
                tracing::info!(server = &*name, "mcp server ended, nobody used it");
            }
        });
    }
}
