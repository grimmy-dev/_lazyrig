//! Why an MCP server did not do what it was asked. No variant carries a secret or what the server wrote to its
//! error output.

use std::io;

use lazyrig_core::event::CredError;

/// A failed start, list or call.
#[derive(Clone, PartialEq, Eq, Debug, thiserror::Error)]
pub enum McpError {
    /// The user declared no such server.
    #[error("there is no such server, list_plugins gives the names")]
    NoServer,
    /// A secret of the server could not be read.
    #[error("its secret {env} is not in the keyring or cannot be read ({kind:?})")]
    Secret {
        /// The name of the environment value.
        env: Box<str>,
        /// What went wrong.
        kind: CredError,
    },
    /// The program did not start.
    #[error("it does not start: {0}")]
    Spawn(io::ErrorKind),
    /// The program started and does not speak MCP.
    #[error("it does not answer as an MCP server: {0}")]
    Handshake(Box<str>),
    /// The program ended, or closed its output.
    #[error("it ended")]
    Gone,
    /// It sent more than fits in one message.
    #[error("it sent a message that is too large")]
    TooLarge,
    /// It answered with an error of the protocol.
    #[error("it refused: {message} ({code})")]
    Refused {
        /// The code of the protocol, such as `-32602` for wrong arguments.
        code: i32,
        /// Its own text, cut.
        message: Box<str>,
    },
    /// It wants to ask the user something, or to answer later.
    #[error("it wants to ask back or to answer later, and that is not supported")]
    NeedsInput,
    /// The caller stopped it.
    #[error("it was stopped")]
    Stopped,
}
