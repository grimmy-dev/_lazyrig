//! The control task: turns frontend commands into agent calls.

use lazyrig_agent::{Agent, AgentError};
use lazyrig_tui::protocol::Command;
use tokio::sync::mpsc;

/// Serve commands until the frontend drops its sender, then close the agent.
pub(crate) async fn run(
    agent: Agent,
    mut commands: mpsc::Receiver<Command>,
) -> Result<(), AgentError> {
    while let Some(command) = commands.recv().await {
        match command {
            Command::Send { text } => {
                if let Err(e) = agent.send(text) {
                    tracing::warn!(%e, "line dropped");
                }
            }
            Command::Answer { allow } => agent.answer(allow),
            Command::Stop => agent.stop_turn(),
        }
    }
    agent.close().await
}
