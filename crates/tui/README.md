# lazyrig-tui

The screens of lazyrig. Today that is `plain`, the line frontend; the full-screen view comes later.

| Module | Holds |
| --- | --- |
| `protocol` | `Command`: what a frontend asks the binary to do |
| `plain` | `run` and `PlainEnd`: one stdin line per turn |

## Rules

- stdout carries model text only, so `lazyrig --plain > out.md` is a clean transcript. Prompts, footers and
  logs go to stderr.
- The `›` prompt shows only when stdin is a terminal.
- Ctrl-C during a turn stops it; Ctrl-C at the prompt ends the session.
- It names `core` only, never the agent: intent goes out as a `Command`, results come in as `Event`s.
