# lazyrig

The binary. It parses the flags, wires the adapters into the agent, runs a frontend and turns how the
session ended into an exit code. It is the only crate that names a concrete adapter.

| File | Job |
| --- | --- |
| `main.rs` | flags, tracing, tasks, exit code |
| `boot.rs` | read the config and the project's store once, then open a session and its agent as often as asked |
| `logging.rs` | the log file and the panic line |
| `keys.rs` | `key set`: read a key, check it, save it |
| `setup.rs` | the first start: ask for a provider, its model and its key |
| `provider.rs` | `provider add`: a registry record into `plugins.lua`, then its key |
| `sessions.rs` | the project's sessions, for `-r` and `/sessions` |
| `control.rs` | own the open session, turn frontend commands into calls on it, change to another one |
| `git.rs` | the branch of the project, and whether a file changed |
| `mcp.rs` | `mcp key`: save a secret of an MCP server |
| `subagents.rs` | make what a subagent works with |
| `ask.rs` | answer what a frontend asks: sessions, usage, tasks, model, skills, MCP servers, settings |

`/model` changes the model of the open session from its next turn on. The next session starts on `defaults.model`.

`/config` shows the settings. `/config set chat.message_style bar plain.markdown raw` changes one or more, and
`/config import <file>` shows what a file would change before it writes anything. Both count from the next start.

Each run is a new session, saved in `~/.lazyrig/data/projects/<project>/sessions.db`. A run with no message leaves
no session.

`lazyrig -r` lists the last 20 sessions of the current folder, and `lazyrig -r <id>` goes on with one, also with `--plain`. Each
run ends with that command on stderr. The full screen does not show the old turns yet. A resumed session runs on the `defaults.model` of now. The model sees
the whole talk again, but not the old tool results, so it reads a file again before it changes it.

## Run

With no flag it opens the full-screen chat, which needs a terminal. `--plain` works everywhere.

The first start asks for a provider: Gemini, or the name, URL and model of any other that speaks the OpenAI chat
completions format. It writes them to `~/.lazyrig/config/`, then asks for the key with no echo and saves it in the
keyring. It asks on the terminal, so the lines of a piped script wait for the session. With no terminal it exits with 2.

```sh
printf 'hi\nthere\n' | cargo run -q -p lazyrig -- --plain
```

You can also write the file yourself, [`config`](../config/README.md) has the format. `key set` then saves the key, or a
new one later:

```sh
cargo run -q -p lazyrig -- key set gemini
```

With a [registry](../providers/README.md#registry), one command writes the block and asks for the key. There is
no public registry yet, so serve a folder of records:

```sh
python3 -m http.server 8377 --bind 127.0.0.1 --directory <registry folder> &
LAZYRIG_REGISTRY=http://127.0.0.1:8377 cargo run -q -p lazyrig -- provider add gemini
```

The model can read and change files of the current project and run commands; [`tools`](../tools/README.md) has the
limits and says when it asks. Rules of the project go in its `AGENTS.md`; [`config`](../config/README.md) says where. Add `-v` to see
what the tools did in each step, and `-u` to see the tokens of each turn, tool steps included.

In a script the input is a pipe, so a question goes to your terminal. In CI there is none, and the call is refused.
`--yes` allows every call without asking, also `rm` and `git push`. Use it only where you can lose everything that
your user can reach, such as a container.

`key set` also reads a key from a pipe. It asks the provider first and saves nothing when the key is refused.
With no answer, such as offline, it says so and saves the key.

| Exit | Meaning |
| --- | --- |
| 0 | ok |
| 1 | the last turn failed, or `key set` or `provider add` failed |
| 2 | no terminal for the full screen, bad flags, unreadable config or data, no model set, or a session that is not there or open elsewhere |
| 101 | a task of lazyrig panicked; the log says where |
| 130 | Ctrl-C, a closed terminal, or `kill` |

## Log

Each project has one log file a day in `~/.lazyrig/data/logs/<project>/`, and the last three stay. Times are UTC.
Nothing is logged to the terminal, so a frontend owns the whole screen.

| Line | Tells |
| --- | --- |
| `start` | version, and how long the config, the client and the store took |
| `session opened` | session, model, and whether it is an old one |
| `model request` | how long the key took, the first text and the whole reply, the retries, and how it ended |
| `tool call` | the tool, how long it ran and the size of its result, never its arguments |
| `turn ended`, `turn failed` | how long the turn ran and its tokens, or one word for why it failed |
| `panic` | the place in the code, without the panic text |
| `exit` | exit code and uptime |

Every line written inside a turn starts with `turn{scope=... conv=...}`, so one `grep` follows a turn through
every crate.

`--debug` adds each reply head and the source line. `LAZYRIG_LOG` sets any filter, such as
`LAZYRIG_LOG=lazyrig_store=trace`. At `lazyrig` levels no message text, key or provider error text is logged;
a test checks the text and the key. A filter that opens other crates has no such promise.
