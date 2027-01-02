# lazyrig-agent

The turn engine. It takes a user line, runs the turn and writes the ledger, and it talks to the world only
through ports: the dependency list holds `core` and `ports`, nothing that does I/O.

One `Worker` task per scope owns that scope's state, so the turn needs no lock. The binary holds an `Agent`
handle and talks to the worker through its inbox.

| Call | What it does |
| --- | --- |
| `Rig::new` | shares the ports and the event channel across a session's agents |
| `Agent::start_session` | spawns the worker under a child of the root token |
| `send` | queues a user line, never waits; a full inbox gives the text back |
| `answer` | gives the answer to one question: yes, always, no, or nobody is there; one that is closed already stays closed |
| `set_params` | the model and its knobs from the next turn on |
| `running`, `stop_task` | the background commands and subagents, and the end of one; the model hears of it |
| `stop_turn` | cancels the running turn, the agent stays up |
| `close` | stops the worker and waits; `Crashed` if it panicked |

Dropping an `Agent` without `close` aborts its worker. `close` is the main path.

A turn records the user line, streams the model's reply to the frontend as it arrives, and records the
reply with its digest and how long the turn ran. Stop, a model error or a dropped stream still end with one assistant line that says why, and one
`TurnEnd`.

The turn first reads what the line names with `@path`, at most 8 paths, so the model starts with them. A private
file or one outside the project asks first, because a pasted text can name it too; after a no the turn goes on without
it. Each read shows and is recorded like a call of the model. Its text lives for that turn only.

A very long session has a long list of old turns. Before the first model call the turn then lets the model sum up the
oldest half, at most three times, between a `CondenseStart` and a `CondenseEnd`. With no summary the line only counts the
turns, and the turn goes on. `--usage` does not count these calls.

When the model calls tools, the turn runs them in order, records each in the ledger, gives the results back and
calls the model again. It ends when a step has no calls, or after `limits.max_steps` of them. A tool that fails is an answer to
the model, not the end of the turn.

A call that a rule of the user forbids does not run, and nobody is asked. The model reads why, and the turn goes on. This
comes first, so no yes, no "always" and no `--yes` opens it.

A call that needs permission waits: the turn sends an `Approval` event, and the call runs only after a yes. An
"always" also goes to `Settings::remember`, and the same call then runs with no question. A no
does not touch the other calls of the same step: each still runs or gets its own question. After them the turn
ends, unless one of those questions got a yes. With nobody there to answer, as in a pipe, the turn goes on and the
model does without that call. A stop closes the question, so a late yes allows nothing.
A background command belongs to the agent, not to its turn, so a stop leaves it running. When it ends, the model reads
`[landed] <id> …` before its next step. With no turn running, the end starts one, at most ten in a row without a line from
you. `stop_task` is the agent's own tool, because the agent holds that work. `close` stops all of it and waits up to 4 s.

## Subagents

`start_subagent` gives one task to a subagent: one turn of the same engine, in a task of its own, at most
`limits.max_subagents` at once. It gets
its ledger, context and tools from the `Children` port. Its own rig has no `Children`, so it cannot start another one.

- It runs in the background like a command: a stop of the turn leaves it, `close` and `stop_task` end it, and its end is a
  `[landed]` line. That line holds the digest only, and `SubagentEnd` has the whole reply for the user.
- Its events carry its own scope, so a frontend can tell them from those of the session.
- Each agent has at most one open question, so many can wait in a session. Each has an id, and an answer reaches only
  the question that it names.
- `send_message` reaches it before its next step. One that comes in its last step is not read.
- It ends after an hour, or after `limits.max_steps`.

## Stop

A running tool gets the stop signal and ends by itself. The turn waits for it, so what it did is always reported.

## Test

```sh
cargo test -p lazyrig-agent
```

The tests run on in-memory fake ports, with no network, disk or clock.
