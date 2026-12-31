# lazyrig-mcp

The MCP servers of the user: programs that offer more tools. This crate owns their processes and the talk with them. What
the model may call and what it reads is decided in [`tools`](../tools/README.md).

| Call | Does |
| --- | --- |
| `Servers::new` | takes the declared servers, starts none |
| `Servers::tools` | the tools of a server, asked once |
| `Servers::call` | runs one tool |
| `Servers::list` | what is known of each server, without a call to it |
| `Servers::stop_all` | ends all of them, and none starts after it |

## Rules

- A server starts at its first use. Two calls at once start it once. It ends after 30 minutes without a call.
- It sees `PATH`, `HOME`, `USER`, `LANG`, `TERM`, `TMPDIR`, `XDG_*`, its own `env` and its secrets, and nothing else of your
  environment.
- It leads its own process group. A stop closes its input, waits 2 s, asks the group to end, waits 2 s, then kills what
  is left. When lazyrig itself is killed with SIGKILL, a server that ignores its closed input can stay.
- When it ends during a call, that call fails and is not sent again: nobody knows what it did. The next call starts it again.
- A call ends after 15 minutes, or after 5 minutes without a sign of life.
- One message is at most 8 MiB. Its error output is kept for your screen only, because it can quote a secret.
- It cannot ask back: no files, no model calls, no questions to you.
- `connection.rs` is the only file that names the MCP library, `rmcp`, so an update of it stays in there.

Only servers that speak over their input and output work. Remote ones over HTTP do not yet.

## Test

```sh
cargo test -p lazyrig-mcp
```

The tests start real processes, with a small server in `sh`. No network.
