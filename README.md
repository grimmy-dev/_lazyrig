# _lazyrig

A lazyvim-inspired multi-agent harness in Rust. Lazy, customizable and minimal, shaped around how I work.

I want to get better at Rust and understand agent orchestration end to end, from context and memory to what ends up on screen. I am a big TUI fan and use LazyVim every day, so I am building the harness I want to open every day, and learning by doing it properly.

## Status

Early. Two crates are done:

- [`disk`](crates/disk/README.md): home and project paths, crash-safe writes, the OS trash, the
  temp-file sweep, and the read, edit, walk and search behind the file tools.
- [`ticker`](crates/ticker/README.md): elapsed time for every running thing, and the hard and stale
  timers that fire a task's cancel token.

[`core`](crates/core/README.md) and [`ports`](crates/ports/README.md) hold only what those two need so
far. Next is a thin path through the whole stack: one prompt in, one model reply out, stored.

## Layout

```
core      types, no I/O
ports     traits over core
store, config, tools, mcp   adapters; each calls disk for file mechanics
binary    wiring
disk      beside the adapters: stateless file functions over std
```

## Build

Unix only (Linux, macOS). You need `rustup` and a C compiler, which builds the bundled lua and SQLite. `rust-toolchain.toml` pins
the Rust compiler and rustup picks it up.

```sh
cargo build
cargo test
cargo clippy --all-targets
cargo fmt --check
```

## Data

lazyrig keeps its data in `~/.lazyrig`, mode `0700`. Set `LAZYRIG_HOME` to use another dir, which is how I
keep a dev build away from my real sessions.

## License

Apache-2.0. See [LICENSE](LICENSE).
