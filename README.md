# _lazyrig

A lazyvim-inspired multi-agent harness in Rust. Lazy, customizable and minimal, shaped around how I work.

I want to get better at Rust and understand agent orchestration end to end, from context and memory to what ends up on screen. I am a big TUI fan and use LazyVim every day, so I am building the harness I want to open every day, and learning by doing it properly.

## Status

Early, and I can work in it. `lazyrig` opens a full-screen chat, and `lazyrig --plain` runs the same session as lines, for
a script or a pipe.

What works now:

- A chat with any provider that speaks the OpenAI chat completions format. I use it with Gemini.
- A full-screen chat: the reply as it comes in, questions with their change, scrolling, and `/` commands.
- Tools to read, list, search, edit, write and delete files, run commands, also in the background, read web pages, recall
  an old turn or output, keep a plan, and save a fact for later sessions.
- `@path` in a message, which shows a file or a folder to the model at once.
- A question before anything outside the project, private or risky. "Always" remembers the answer for the project.
- Sessions that are saved as they go, and that `-r` goes on with.
- Subagents: the model can give up to 4 tasks away and goes on until their results come.
- MCP servers that you declare in `plugins.lua`. [`crates/config`](crates/config/README.md) has the format.
- Skills, the same ones that other agent tools use. `/<skill>` loads one, and the model can look for one itself.
  [`crates/skills`](crates/skills/README.md) says how to install one.
- `/` commands to change the session or its model, see the usage and stop a background command. `/help` lists them.
- Long sessions: old turns shrink to one line each, and the oldest ones to one summary.

What comes next: the rest of the full screen. It shows markdown as plain text for now, and only one line for each tool
call.

## Layout

```
core                                types, no I/O
ports                               traits over core
agent                               the turn engine, calls ports only
store config context providers      adapters behind the ports
auth tools ticker skills mcp
tui                                 the screens: full screen and plain
lazyrig                             the binary, the one place that names every adapter
disk process                        files and child processes, shared by the adapters
```

Each crate has a README with its rules.

## Use

Start it in a project folder:

```sh
lazyrig
```

The first start asks for a provider and its key. I test with Gemini. The key goes in the OS
keyring, and the rest in `~/.lazyrig/config/`. Your own settings go in `init.lua` there, which lazyrig never changes:

```lua
defaults.model = "gemini/gemini-3.1-flash-lite"
limits.command_timeout = "20m"
```

[`crates/lazyrig`](crates/lazyrig/README.md) has the flags, the exit codes and the log.
[`crates/tools`](crates/tools/README.md) says what the model can do and when it asks. There is no sandbox: a command
that you allow can do what you can.

## Build

Unix only (Linux, macOS). You need `rustup` and a C compiler, which builds the bundled lua and SQLite. `rust-toolchain.toml` pins
the Rust compiler and rustup picks it up.

```sh
cargo install --path crates/lazyrig
cargo test
cargo clippy --all-targets
cargo fmt --check
```

## Data

lazyrig keeps everything in `~/.lazyrig`, mode `0700`. Your settings are in `config/`, and nothing there changes by
itself, so you can keep it with your dotfiles. What lazyrig collects is in `data/`. Set `LAZYRIG_HOME` to use another
dir, which is how I keep a dev build away from my real sessions.

## License

Apache-2.0. See [LICENSE](LICENSE).
