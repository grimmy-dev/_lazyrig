//! The control task: owns the open session, and turns frontend commands into calls on it.

use std::{mem, sync::Arc};

use lazyrig_agent::AgentError;
use lazyrig_store::Session;
use lazyrig_tui::protocol::{Command, Opened, Reply};
use tokio::sync::mpsc;

use crate::{
    ask,
    boot::{Host, Open},
};

/// Serve commands until the frontend drops its sender, then close the agent. Gives the session that is open then,
/// for the caller to close.
pub(crate) async fn run(
    host: Host,
    mut open: Open,
    mut commands: mpsc::Receiver<Command>,
) -> Result<Arc<Session>, AgentError> {
    while let Some(command) = commands.recv().await {
        match command {
            Command::Send { text } => {
                if let Err(e) = open.agent.send(text) {
                    tracing::warn!(%e, "line dropped");
                }
            }
            Command::Answer(id, answer) => open.agent.answer(id, answer),
            Command::Stop => open.agent.stop_turn(),
            Command::Open(id, reply) => switch(&host, &mut open, id, reply).await,
            Command::Ask(question) => ask::answer(&host, &mut open, question),
        }
    }
    let closed = open.agent.close().await;
    // Also after a crash of the agent: no server may outlive the run.
    host.servers.stop_all().await;
    closed.map(|()| open.session)
}

/// Open another session, then close the one of now. When the other cannot be opened nothing changes.
async fn switch(host: &Host, open: &mut Open, id: Option<Box<str>>, reply: Reply<Opened>) {
    let (next, opened) = match ask::open_next(host, open, id.as_deref()) {
        Ok(next) => next,
        Err(why) => {
            let _ = reply.send(Err(why));
            return;
        }
    };
    let old = mem::replace(open, next);
    // Before the close: the frontend then drops the old events, and an agent that still sends one cannot wait on it.
    let _ = reply.send(Ok(opened));
    if let Err(e) = old.agent.close().await {
        tracing::error!(%e, "agent failed");
    }
    if let Err(e) = old.session.close() {
        tracing::error!("session did not close: {e}");
    }
}
