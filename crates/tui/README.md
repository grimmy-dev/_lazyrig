# lazyrig-tui

The screens of lazyrig: `tui` has the whole terminal, `plain` reads and writes lines. Both send a `Command` and read
`Event`s, so the binary treats them the same.

| Module | Holds |
| --- | --- |
| `compose` | `parse`: what a typed line means, the same for every frontend |
| `panels` | the rows of each panel as text, the same for every frontend |
| `allowed` | what the user answered with "always" in this run |
| `bells` | when the terminal rings |
| `calls` | what tool calls do in words, one line for each kind |
| `live` | the line that says what runs now |
| `markdown` | the light style, piece by piece while the text comes in |
| `protocol` | `Command`: what a frontend asks the binary to do, each question with its own type of answer |
| `clock` | the time of day, as `chat.time_format` says |
| `tui` | `run`: the full-screen chat |
| `plain` | `run`: one stdin line per turn; `run_on` does the same on any input and output |

## Full screen

| Module in `tui` | Holds |
| --- | --- |
| `mod` | the loop, the meaning of each key, and the terminal: taken once, given back on every way out |
| `model` | everything the screen shows, and the only place where it changes; it reads no clock and touches no terminal |
| `talk` | the blocks of the conversation and their rows; new text reads only the last line again |
| `background` | what goes on in the background, and how the keys reach it |
| `change` | the changed lines of a file as rows |
| `input` | the text field |
| `text` | what may reach the screen, how wide it is, and where a row ends |
| `view` | paints the model, with the places of the mock |
| `theme` | the colors, also for a terminal with 256 and for `NO_COLOR` |

| Key | Does |
| --- | --- |
| `⏎` | sends |
| `ctrl-j`, `shift-⏎` | a new line |
| `esc` | stops the turn, says no to all questions, or goes back to the end |
| `pageup`, `pagedown`, `ctrl-u`, `ctrl-d`, `ctrl-end` | scroll |
| `↓` in the last row of the input | marks a count; `←` `→` move, `⏎` opens its list, `esc` goes back |
| `x` in a list | stops the marked subagent or command |
| `⏎` on a command in the list | shows the end of its output, read once a second while it is open |
| `ctrl-c` | empties the input; in an empty one, twice quits |
| `y`, `n`, `a`, or `↑` `↓` and `⏎` | answer a question |

- A key answers a question only after half a second with no key. Other letters go to the input, so typing never says yes.
  The mark starts on Yes, so a quick `⏎` never makes a lasting rule.
- When many questions wait, one shows and the others are counted. An "always" also answers those that it covers.
- Quitting asks first when a turn, a command or a subagent would stop, and the mark starts on No. `ctrl-c` once more quits.
- The terminal rings for a question (`notify.approval_bell`) and at the end of a long turn (`notify.completion_bell`). In
  plain too, never in a pipe.
- All of a question can be read: what does not fit scrolls. Of a change over 200 lines it says how many are missing. Below 40 × 17 cells nothing is shown and no yes counts.
- While a turn runs you can write, and `⏎` keeps the text in the input. Commands work, but not `/clear` or `/resume <id>`.
- It draws only after a change, at most 60 times a second. At rest that is once a minute, for the clock, and once a
  second while something runs in the background.
- Calls with no text between them are one block, with one line for each kind: `Reading 3 files`, then `Read 3 files`. A call
  that did not run says why: `Run make · your rule forbids it`.
- A change of a file shows its lines. Changes of the same file with nothing between them are one block with one total.
- The status line shows the git branch, with a `*` when a file changed, then how many subagents, commands and MCP servers
  run. On a narrow screen the folder goes first, then the branch. A count never goes.
- When the marked row of a list ends by itself, `x` does nothing for half a second, so it never stops the next one.
- The plan of the model is one line above the activity: `plan 2/4 · Run the parser tests`.
- No control character of a model, a file or a paste reaches the terminal.
- A change of a setting counts from the next start.

## Plain

- stdout carries model text only, so `lazyrig --plain > out.md` is a clean transcript. Prompts, footers and
  logs go to stderr.
- On a terminal the model's text is shown in a light style: bold, headings, lists and code. Its control characters are
  left out there, also with `plain.markdown raw`. In a pipe or a file the text is exact.
- `plain.spacing` and `input.cursor` set the empty lines and the cursor. `NO_COLOR` turns every color off.
- The `›` prompt shows only when stdin is a terminal.
- `/help` lists the commands. A command is the first word of a line and prints on stderr. An unknown one, or one with a
  space in front, goes to the model as typed.
- `/<skill>` loads one of your skills for the session, and what stands after it goes to the model. With no such skill
  the whole line goes to the model.
- A command that needs an argument and has none shows what there is to pick from and how to type it. It never asks.
- `/clear` and `/resume` refuse while a command runs in the background, because it would end.
- `@src/main.rs` in a line shows that file to the model, `@src` lists a folder, and `@"my notes.md"` takes a path with a
  space. A private file or one outside the project asks first.
- While work runs, one line says what: `⠹ Running cargo test · 8s · plan 1/2`. It changes in place and then goes. It is
  there only when you type, never in a pipe. `plain.live_status` turns it off.
- With `-v` the calls of a step share one line on stderr: `  Read 3 files · Searched is_empty`. `plain.tool_activity steps`
  does that for good, and `calls` gives each call its own line with its time.
- A change of a file always shows, at most `chat.diff_preview` lines: `  Edited src/main.rs · +1 -1 · 0.0s`, then the numbered lines.
  When it needs permission, the question shows them instead.
- A tool call that needs permission shows what it really wants, a command whole, and asks `y yes  n no  a always`. Only
  `y`, `yes`, `a` or `always` allows it. `always` is left out for a call that must ask each time. A no ends the turn
  after the other calls of that step.
- A piped stdin never answers. The question then goes to the terminal that started lazyrig. With no terminal, as in
  CI, the call is refused and the turn goes on.
- A subagent shows when it starts, when it asks and when it ends, with its reply. Its steps are not shown.
- When the input ends while a subagent runs, the session waits for it, so a script gets the result.
- `--yes` allows every call, dangerous ones too, and still shows each question. It remembers nothing.
- Each turn ends with a footer: `* Done in 3.2s · 10:42 AM`, or why it failed. `Options::usage` adds its tokens, with
  cached ones apart: `* Done in 3.2s · 24 in, 7 out, 5 cached · 10:42 AM`.
- Ctrl-C ends the session, and stops the turn first when one runs. A closed terminal and `kill` do the same.
- When a background command ends, a turn can start while you type. Your line stays and is read after it.
- It names `core` only, never the agent: intent goes out as a `Command`, results come in as `Event`s.
