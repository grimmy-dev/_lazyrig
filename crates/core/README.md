# lazyrig-core

Shared types for every lazyrig crate: ids, scopes, timing and the turn vocabulary. No I/O, no async, no
traits, no workspace dependency.

It grows only when another crate needs a new type.

## Modules

| Module | Holds |
| --- | --- |
| `id` | `ConvId`, `ToolId`, `SubSessionId`, `SubagentId` |
| `scope` | `Scope`: who owns a call, record, tick or tab |
| `status` | `Status`: lifecycle state |
| `provider` | `ProviderName`, `Dialect`, `ProviderRecord`, `Effort`, `Generation`, `EntityParams` |
| `prompt` | `Part`, `Msg`, `ToolCall`, `ToolResult`, `ToolDef`, `Step`, `Frame`, `StopReason`, `UsageDelta`, `Retry`, `RetryReason` |
| `ledger` | `Role`, `Turn`, `Usage`, `NewMessage`, `ToolRecord` |
| `event` | `Event`, `EventKind`, `ToolDone`, `Cut`, `Failure`, `CredError`, `Accepted`, `MARK_*` |
| `secret` | `Secret`: a key that never prints and is wiped on drop |
| `time` | `TickId`, `TickKind`, `WatchKind`, `Tick`, `Budget`, `Timeouts`, `Expiry` |
| `pulse` | `Pulse`, `Hold`: activity signal of a running task |

## Rules

- Ids come from strings only through `FromStr`, which checks prefix, length and alphabet.
- Ids are fixed-size arrays: `Copy`, no allocation.
- No provider is compiled in. A provider is a `ProviderRecord` from lua; its name parses once into
  `ProviderName` (`[a-z0-9-]+`, 1-32 bytes).
- `Dialect` names a wire format. A new variant does not compile until every `match` handles it; add it to
  `Dialect::ALL` too.
- `Event` stays at 48 bytes or less. A test checks it.
- A new `Failure` arm does not compile until `push_marker` gives it a word.

## Test

```sh
cargo test -p lazyrig-core
```
