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
| `models` | `models`: model ids per provider, default first |
| `provider` | `Provider`, `UnknownProvider`, `Effort`, `Generation`, `EntityParams`, `ProviderProfile`, `Providers` |
| `prompt` | `Part`, `Msg`, `Step`, `Frame`, `StopReason`, `UsageDelta` |
| `ledger` | `Role`, `Turn`, `Usage`, `NewMessage` |
| `event` | `Event`, `EventKind`, `Failure`, `CredError`, `Accepted`, `MARK_*` |
| `time` | `TickId`, `TickKind`, `WatchKind`, `Tick`, `Budget`, `Timeouts`, `Expiry` |
| `pulse` | `Pulse`, `Hold`: activity signal of a running task |

## Rules

- Ids come from strings only through `FromStr`, which checks prefix, length and alphabet.
- Ids are fixed-size arrays: `Copy`, no allocation.
- Provider names parse once into `Provider`, a 1-byte `Copy` enum. A new variant does not compile until
  `name`, `profile` and `models` handle it; add it to `Provider::ALL` too.
- To add a model, edit `models.rs`. The first id per provider is the default.
- `Event` stays at 48 bytes or less. A test checks it.
- A new `Failure` arm does not compile until `push_marker` gives it a word.

## Test

```sh
cargo test -p lazyrig-core
```
