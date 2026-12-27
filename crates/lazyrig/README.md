# lazyrig

The binary. It parses the flags, wires the adapters into the agent, runs a frontend and turns how the
session ended into an exit code. It is the only crate that names a concrete adapter.

| File | Job |
| --- | --- |
| `main.rs` | flags, tracing, tasks, exit code |
| `boot.rs` | read the config, build the rig and start the session agent |
| `control.rs` | turn frontend commands into agent calls |
| `testkit.rs` | in-memory ledger and context, echo model |

`testkit` holds stand-ins for adapters not built yet. Each one goes when its real adapter lands.

## Run

Set a provider and a model in `~/.lazyrig/init.lua` first; [`config`](../config/README.md) has the format.

```sh
printf 'hi\nthere\n' | cargo run -q -p lazyrig -- --plain
```

The reply still comes from the echo model, whatever provider is set.

| Exit | Meaning |
| --- | --- |
| 0 | ok |
| 1 | the last turn failed |
| 2 | bad flags, unreadable config, or no model set |
| 101 | the agent task panicked |
| 130 | Ctrl-C |

Logs go to stderr; set `RUST_LOG=debug` for more.
