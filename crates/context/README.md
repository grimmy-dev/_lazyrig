# lazyrig-context

What the model sees of a session. It implements the `Context` port over the store, so the agent asks for
messages and never reads the database.

| Call | Does |
| --- | --- |
| `build` | at turn start, adds the lines stored since the last turn and drops that turn's steps |
| `step` | adds a finished model step of the running turn |
| `messages` | the list to send |

- A turn reads only the new lines, so its cost does not grow with the session.
- A stored line with no text is left out: some providers refuse an empty message, and it would then fail every
  later turn.
- The whole session is sent each turn. There is no token budget and no compaction yet, so a very long chat ends
  at the model's limit.

## Test

```sh
cargo test -p lazyrig-context
```
