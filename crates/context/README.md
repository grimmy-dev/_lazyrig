# lazyrig-context

What the model sees of a session. It implements the `Context` port over the store, so the agent asks for
messages and never reads the database.

| Call | Does |
| --- | --- |
| `build` | at turn start, adds the lines stored since the last turn, drops that turn's steps and archives old turns; `HeadTooBig` asks for a fold first |
| `step` | adds a finished model step of the running turn |
| `feed` | adds the results of that step's tool calls, and trims old ones when the turn gets too long |
| `messages` | the list to send |

- A turn reads only the new lines, so its cost does not grow with the session.
- Tool calls and results live for one turn. The next turn sees only the reply that came out of them.
- A stored line with no text is left out: some providers refuse an empty message, and it would then fail every
  later turn.
- A message of yours over a quarter of the limit is sent as its start and its end, with the `recall` call that reads the
  rest. The store keeps all of it.
- The first message ends with the loaded skills, under `## SKILLS`. They are never cut, and they count in the size.
- The first message is the format: how to read the archive, and that a reply ends with `¤asked → done¤`.
- Over the limit, old turns drop to one line each, `<id> <digest>`, until the talk takes half of it. A turn with no
  digest shows the start of the user's line. The last finished turn always stays in full.
- The archive lives in memory. A new process makes it again from the stored lines; `recall` gives a full turn back.
- The running turn's user message ends with the files that it names, each under `## @<path>` and at most half
  of the limit together, then what runs in the
  background, under `## LIVE`, and with the plan while it has
  open steps, under `## TODO`.
- In a running turn over the limit, the oldest tool results lose their text, down to three quarters, never the
  newest. The provider's own count decides, or 4 bytes for a token when it gives none.
- When the archive takes more than half of the limit, `build` asks for a fold. The agent lets the model sum up the
  oldest half and saves that, and one line `<first id>…<last id> <summary>` stands for those turns from then on. The turns
  stay in the store, so `recall` still finds each one.

`TaskContext` is the one of a subagent: its task and its own steps, and nothing of the talk. It has one turn, so there is
nothing to archive; only old tool results are dropped.

## Test

```sh
cargo test -p lazyrig-context
```
