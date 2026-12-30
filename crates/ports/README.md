# lazyrig-ports

The traits the application needs from the outside, one per outside thing. The agent names these and never
an adapter, so it cannot touch a file, a socket or a clock except through a port.

A port grows when the application needs something, never because an adapter wants to show something.

| Port | Implemented by | What the agent uses it for |
| --- | --- | --- |
| `Ledger` | `store` | append the user line and the assistant line, record tool calls |
| `Context` | `context` | build the messages for a turn |
| `Models` | `providers` | run one model step as a stream of frames |
| `Settings` | `config` | read the enabled provider records and the system prompt |
| `Credentials`, `CredentialSource` | `auth` | not used by the agent: `providers` reads a key through it |
| `ToolRunner` | `tools` | offer tools to the model, check the calls it makes and run them |
| `Clock`, `Watch` | `ticker` | time ticks, and watch work that can be killed |

Errors: `LedgerError`, `ContextError`, `ModelError`. Each adapter maps its own error into one of these.

## Rules

- Every trait is object safe, so the agent holds `Arc<dyn Models>` and a test holds a fake. A test checks it.
- A port names core types only, never a type from an adapter.
- Port errors are plain enums with `Display`, no `thiserror`.

## Test

```sh
cargo test -p lazyrig-ports
```
