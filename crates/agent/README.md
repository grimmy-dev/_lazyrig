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
| `stop_turn` | cancels the running turn, the agent stays up |
| `close` | stops the worker and waits; `Crashed` if it panicked |

Dropping an `Agent` without `close` aborts its worker. `close` is the main path.

A turn records the user line, streams the model's reply to the frontend as it arrives, and records the
reply with how long the turn ran. Stop, a model error or a dropped stream still end with one assistant line that says why, and one
`TurnEnd`.

When the model calls tools, the turn runs them in order, records each in the ledger, gives the results back and
calls the model again. It ends when a step has no calls, or after 50 steps. A tool that fails is an answer to
the model, not the end of the turn.

## Test

```sh
cargo test -p lazyrig-agent
```

The tests run on in-memory fake ports, with no network, disk or clock.
