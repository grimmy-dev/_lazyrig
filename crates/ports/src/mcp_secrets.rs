//! Where the secrets of MCP servers come from.

use crate::KeyFuture;

/// The secrets of MCP servers. The auth crate implements it.
pub trait McpSecrets: Send + Sync {
    /// The value for `env` of `server`. Read each time, because a server starts rarely.
    fn mcp_secret(&self, server: &str, env: &str) -> KeyFuture<'static>;
}
