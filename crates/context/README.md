# lazyrig-context

What the model sees of a session. It implements the `Context` port over the store, so the agent asks for
messages and never reads the database.

| Call | Does |
| --- | --- |
| `build` | at turn start, adds the lines stored since the last turn, drops that turn's steps and archives old turns |
| `step` | adds a finished model step of the running turn |
| `feed` | adds the results of that step's tool calls, and trims old ones when the turn gets too long |
| `messages` | the list to send |

- A turn reads only the new lines, so its cost does not grow with the session.
- Tool calls and results live for one turn. The next turn sees only the reply that came out of them.
- A stored line with no text is left out: some providers refuse an empty message, and it would then fail every
  later turn.
- The first message is the format: how to read the archive, and that a reply ends with `¤asked → done¤`.
- Over the limit, old turns drop to one line each, `<id> <digest>`, until the talk takes half of it. A turn with no
  digest shows the start of the user's line. The last finished turn always stays in full.
- The archive lives in memory. A new process makes it again from the stored lines; `recall` gives a full turn back.
- In a running turn over the limit, the oldest tool results lose their text, down to three quarters, never the
  newest. The provider's own count decides, or 4 bytes for a token when it gives none.
- The archive itself has no limit yet: thousands of turns in one session would still fill the window.

## Test

```sh
cargo test -p lazyrig-context
```
