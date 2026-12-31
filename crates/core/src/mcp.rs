//! MCP servers as data: what the user declared.

/// Longest name of a server, in bytes.
pub const SERVER_NAME_MAX: usize = 64;

/// One declared MCP server: a program that offers tools over its input and output.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct McpServer {
    /// Its name: `a-z 0-9 _ -`.
    pub name: Box<str>,
    /// The program, then its arguments. Never empty.
    pub cmd: Box<[Box<str>]>,
    /// Plain values for its environment.
    pub env: Vec<(Box<str>, Box<str>)>,
    /// Names of the environment values that come from the keyring.
    pub secrets: Vec<Box<str>>,
}

/// Whether `name` can name a server.
#[must_use]
pub fn is_server_name(name: &str) -> bool {
    let is_plain = |b: u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-');
    (1..=SERVER_NAME_MAX).contains(&name.len()) && name.bytes().all(is_plain)
}
