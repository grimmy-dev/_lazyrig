# lazyrig-store

Session data on disk. One SQLite file per project, and one locked folder per open session. SQL and paths stay
inside; a caller sees typed values only.

`Session` implements the `Ledger` port, so the agent writes lines and never sees SQL. The `context` crate reads
them back for each turn.

```
$ROOT/data/projects/<project key>/
├── sessions.db             sessions and messages, mode 0600
└── sessions/<session id>/
    ├── .lock               held while the session is open; its text is the holder's pid
    └── tools/<id>.txt      the output of one tool call, mode 0600
```

| Call | Does |
| --- | --- |
| `Store::open` | opens the project's data, creates it on first use |
| `Store::new_session` | makes the folder, takes the lock, writes the row |
| `Store::resume` | takes the lock of an old session and goes on; `Busy` names the process that holds it |
| `Store::sessions` | the last used sessions with their name and first words, for a list |
| `Session::rename` | names it, on one line |
| `Session::usage`, `Store::usage` | tokens by model and calls by tool, for one session or all of the project |
| `Ledger::append` | saves one line in one transaction; `Turn::New` starts a conv, `Turn::Same` joins the last one |
| `Ledger::record_tool` | saves the name, arguments, result size and time of a tool call, and the id of its kept output |
| `Session::spool` | keeps the output of a call as it comes, up to 16 MiB, with known secrets masked; `Session::output` reads it back |
| `Ledger::save_fold` | replaces the summary that stands for the oldest turns; `Session::fold` reads it |
| `Session::todo`, `save_todo` | the model's step list |
| `Session::new_subagent`, `subagent_turn` | the rows of a subagent, a child of its session; `usage` counts them too |
| `Session::skills`, `add_skill` | the loaded skills with their text, so an old session goes on as it was |
| `Session::turn` | one turn in full, by its id, with the name and arguments of its tool calls |
| `Session::lines_after` | the lines after a given one, so a turn reads only what is new |
| `Session::close` | marks the session closed; one with no message leaves nothing on disk |

## Rules

- A session belongs to one process. The kernel holds the lock and frees it however the process ends, so no
  lock goes stale.
- One process at a time opens a project's file, for a few milliseconds. Without that, two first starts at the
  same moment fail with "database is locked".
- The schema only grows. `user_version` counts the steps a file has. A file from a newer lazyrig is refused
  and not changed.
- A crash of lazyrig loses no saved message. A power cut can lose the last seconds, never the file.
- A user line has no usage and no duration, and no line is over 1 MiB. A closed session takes no line.
- `Store::open` blocks, so a caller on the runtime wraps it in `spawn_blocking`. `append` runs inline: about
  70 µs for a 2 KiB line, the same at 15,000 lines. About one in a hundred takes 4 ms, when SQLite moves its
  log into the main file.

SQLite is built in, so the version comes from `Cargo.lock` and not from the machine.

## Test

```sh
cargo test -p lazyrig-store
```
