# lazyrig-store

Session data on disk. One SQLite file per project, and one locked folder per open session. SQL and paths stay
inside; a caller sees typed values only.

It can open the data and start or end a session. It does not write messages yet, so the binary does not use it.

```
$ROOT/projects/<project key>/
├── sessions.db             sessions and messages, mode 0600
└── sessions/<session id>/
    └── .lock               held while the session is open; its text is the holder's pid
```

| Call | Does |
| --- | --- |
| `Store::open` | opens the project's data, creates it on first use |
| `Store::new_session` | makes the folder, takes the lock, writes the row |
| `Session::close` | marks the session closed; one with no message leaves nothing on disk |

## Rules

- A session belongs to one process. The kernel holds the lock and frees it however the process ends, so no
  lock goes stale.
- One process at a time opens a project's file, for a few milliseconds. Without that, two first starts at the
  same moment fail with "database is locked".
- The schema only grows. `user_version` counts the steps a file has. A file from a newer lazyrig is refused
  and not changed.
- A crash of lazyrig loses no saved message. A power cut can lose the last seconds, never the file.
- The calls block. A caller on the runtime wraps `Store::open` in `spawn_blocking`.

SQLite is built in, so the version comes from `Cargo.lock` and not from the machine.

## Test

```sh
cargo test -p lazyrig-store
```
