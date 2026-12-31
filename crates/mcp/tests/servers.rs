//! Real processes that speak MCP, from start to stop.

use std::{fs, path::Path, sync::Arc, time::Duration};

use lazyrig_core::{
    event::CredError,
    mcp::McpServer,
    pulse::Pulse,
    secret::Secret,
    time::{Budget, Timeouts},
};
use lazyrig_mcp::{Block, McpError, Servers};
use lazyrig_ports::{KeyFuture, McpSecrets};
use lazyrig_ticker::Ticker;
use serde_json::Map;
use tempfile::TempDir;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

/// Knows the secret `TOKEN` of `fake`, and no other.
struct OneSecret;

impl McpSecrets for OneSecret {
    fn mcp_secret(&self, server: &str, env: &str) -> KeyFuture<'static> {
        let known = (server, env) == ("fake", "TOKEN");
        Box::pin(async move {
            let secret = || Arc::new(Secret::new("s-1".to_owned()));
            known.then(secret).ok_or(CredError::Missing)
        })
    }
}

fn server(name: &str, cmd: &[&str], secret: &str) -> McpServer {
    McpServer {
        name: name.into(),
        cmd: cmd.iter().map(|&word| word.into()).collect(),
        env: vec![("PLAIN".into(), "p-1".into())],
        secrets: vec![secret.into()],
    }
}

/// The test server, one that lacks its secret and one that is not there.
fn servers(timeouts: Timeouts) -> (TempDir, Arc<Servers>) {
    let root = tempfile::tempdir().unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/server.sh");
    let declared = vec![
        server("fake", &["sh", script], "TOKEN"),
        server("locked", &["sh", script], "OTHER"),
    ];
    let clock = Arc::new(Ticker::new(move || timeouts));
    let path = root.path().to_owned();
    let servers = Servers::new(declared, Arc::new(OneSecret), clock, path);
    (root, servers)
}

async fn call(servers: &Arc<Servers>, server: &str, tool: &str) -> Result<Vec<Block>, McpError> {
    let pulse = Pulse::new(std::time::Instant::now());
    let stop = CancellationToken::new();
    let reply = servers.call(server, tool, Map::new(), pulse, &stop);
    let reply = timeout(Duration::from_secs(20), reply).await;
    Ok(reply.expect("an answer in time")?.blocks)
}

/// Waits until the process with the id in `file` is gone.
async fn assert_gone(root: &Path, file: &str) {
    let pid = fs::read_to_string(root.join(file)).unwrap();
    let proc = Path::new("/proc").join(pid.trim());
    for _ in 0..500 {
        // One that ended and waits for its parent has no command line.
        if fs::read(proc.join("cmdline")).map_or(true, |line| line.is_empty()) {
            return;
        }
        sleep(Duration::from_millis(10)).await;
    }
    panic!("{file} is still there");
}

// Linux only: it looks for the processes in /proc.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_server_starts_once_sees_only_its_own_values_and_leaves_nothing() {
    let (root, servers) = servers(Timeouts::default());
    let stop = CancellationToken::new();
    assert!(!servers.list()[0].is_running);

    let (one, two) = tokio::join!(call(&servers, "fake", "env"), servers.tools("fake", &stop));
    // This test runs with `CARGO_MANIFEST_DIR` set.
    let want = [
        Block::Text("p-1 s-1 hidden".to_owned()),
        Block::Dropped {
            kind: "image",
            bytes: 6,
        },
    ];
    assert_eq!(one.unwrap(), want);
    assert_eq!(&*two.unwrap()[0].about, "Shows values");
    servers.tools("fake", &stop).await.unwrap();
    assert_eq!(
        fs::read_to_string(root.path().join("lists")).unwrap(),
        "list\n"
    );
    let info = &servers.list()[0];
    assert!(info.is_running);
    assert_eq!(info.tools.as_ref().map(|tools| tools.len()), Some(2));
    // Its error output is read on the side, so it can come a moment later.
    let has_line = async {
        while servers.list()[0].errors != ["ready to serve".into()] {
            sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(Duration::from_secs(5), has_line).await.unwrap();

    servers.stop_all().await;
    assert_gone(root.path(), "pid").await;
    assert_gone(root.path(), "helper").await;
    let late = call(&servers, "fake", "env").await;
    assert_eq!(late, Err(McpError::Stopped));
}

#[tokio::test]
async fn a_failure_says_why_and_the_next_call_gets_a_new_server() {
    let (_root, servers) = servers(Timeouts::default());
    let missing = call(&servers, "locked", "env").await.unwrap_err();
    assert!(matches!(&missing, McpError::Secret { env, .. } if **env == *"OTHER"));
    assert_eq!(servers.list()[1].problem, Some(missing));
    let unknown = call(&servers, "nope", "env").await;
    assert_eq!(unknown, Err(McpError::NoServer));

    let wrong = call(&servers, "fake", "wrong").await.unwrap_err();
    assert!(matches!(wrong, McpError::Refused { code: -32602, .. }));
    // It is gone, or it only closed its output: the next call must not use it again.
    for end in ["die", "mute"] {
        assert_eq!(
            call(&servers, "fake", end).await,
            Err(McpError::Gone),
            "{end}"
        );
        assert!(call(&servers, "fake", "env").await.is_ok(), "after {end}");
    }
    assert!(call(&servers, "fake", "env").await.is_ok());

    // A stop ends the wait for an answer that never comes, and the server stays.
    let stop = CancellationToken::new();
    let pulse = Pulse::new(std::time::Instant::now());
    let slow = servers.call("fake", "slow", Map::new(), pulse, &stop);
    let (slow, ()) = tokio::join!(slow, async {
        sleep(Duration::from_millis(50)).await;
        stop.cancel();
    });
    assert_eq!(slow, Err(McpError::Stopped));
    assert!(servers.list()[0].is_running);
    servers.stop_all().await;
}

#[tokio::test]
async fn a_server_that_nobody_uses_ends() {
    let (_root, servers) = servers(Timeouts {
        idle_grace: Duration::ZERO,
        mcp_server: Budget {
            timeout: None,
            idle_timeout: Duration::from_millis(200),
        },
        ..Timeouts::default()
    });
    // Longer than the idle time: a server that works is not unused.
    call(&servers, "fake", "nap").await.unwrap();
    for _ in 0..500 {
        if !servers.list()[0].is_running {
            // It starts again when it is needed.
            assert!(call(&servers, "fake", "env").await.is_ok());
            return servers.stop_all().await;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("it still runs");
}
