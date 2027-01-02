# lazyrig-tools

The tools a model can use. It implements the `ToolRunner` port, so the agent runs a call and never learns
what a tool does.

| Tool | Arguments | Gives |
| --- | --- | --- |
| `read_file` | `path`, `offset?`, `limit?` | numbered lines, and how to continue when there are more |
| `list_dir` | `path?`, `depth?`, `hidden?` | the names in a folder as an indented tree, two levels unless asked |
| `search_files` | `pattern`, `path?`, `glob?`, `hidden?` | the lines that match a regex, by file, and how many there are |
| `edit_file` | `path`, `old`, `new`, `all?` | an exact piece of a file replaced, and the changed lines |
| `write_file` | `path`, `content` | a new file, or the whole new content of an old one |
| `delete` | `path` | a file or a folder moved to the OS trash |
| `recall` | `id`, `offset?` | an old turn of this session, all that a subagent did, the whole output of a `shell` or `fetch_url` call, or a kept fact |
| `shell` | `cmd`, `timeout?`, `background?` | the output of a command, errors in place, and how it ended |
| `fetch_url` | `url` | a web page as markdown, or a text file, and how to read on |
| `write_todos` | `items` | the plan for the work: done steps stay, the rest is replaced |
| `save_memory` | `title`, `digest`, `body` | a fact kept for later sessions of this project |
| `complete_todos` | `ids` | the plan with those steps done |
| `list_plugins` | `what` | your skills and what each is for, without those that only you can load, or your MCP servers |
| `get_mcp_schema` | `server`, `tools?` | what the tools of an MCP server do and which arguments they take |
| `call_mcp_tool` | `target`, `args` | the answer of one of them |
| `load_skill` | `name` | the instructions of a skill, which then stay for the session |

The two MCP tools are there only when you declared a server. A call shows its arguments and asks; "always" covers that tool of
that server, whatever the arguments. The answer is masked, cut and kept like the output of a command.

`Tools::for_subagent` leaves out `write_todos`, `complete_todos` and `save_memory`. Its `recall` gives outputs and facts, but
not the talk, and a skill that it loads does not stay in the session. What it has read counts for it alone.

## Rules

- Everything in a call comes from the model, so each tool checks its own input. A bad call gives an error text
  back to the model, and the turn goes on.
- A plain file of the current project opens at once. The user is asked first for anything outside the project, for
  hidden files, such as `.env` and everything in `.git`, and for files that look like keys or passwords. The check
  goes by name: a password in a normal file is read without a question and is then sent to your provider.
- Links are followed before the check. The question names the real file, and that same file is opened after a yes,
  even if the link moves in between.
- A list and a search leave out hidden and gitignored files, and a search leaves out secret ones, whatever the glob
  says. `hidden` brings them back: a list then shows their names, a search asks first because it shows their text.
- A yes to a folder does not cover the private files in it.
- Each call on a path, a command, a URL or an MCP tool also names it for the rules of the user, when it needs no yes too.
- An "always" covers one path for one tool. `delete` and a search with `hidden` never offer it.
- A write follows the same rule: a plain project file changes at once and the user sees the lines after. When it
  asks, the question shows the lines first. `delete` always asks, and takes a link, never its target.
- A file is changed only when the model has read it and nobody changed it since. The check compares time and size.
- A write is whole or not at all, and a started one finishes even when the turn stops, so every change is shown.
- A search says how many files it could not read to the end, so its count is never taken as complete.
- The plan has at most 20 steps and is saved with the session. When every step is done, the next one starts a new plan.
- When a turn stops, a running read, list or search stops too.
- A tool bounds its own output.

## `shell`

- A command asks first, and the question shows all of it and why it asks. There is no sandbox: after a yes it can do
  what you can.
- An "always" covers that exact command, and not what it runs: after one for `make build`, the model can change the
  `Makefile` and run it with no question.
- A command that deletes, publishes, stops or takes over something never offers it, such as `rm`, `git push`, `sudo`
  or `curl … | sh`. The list is in `danger.rs`. It is no guard against a script with an `rm` in it.
- Plain reads run without a question: `cat`, `du`, `echo`, `find`, `grep`, `head`, `ls`, `pwd`, `sort`, `tail`, `uniq`,
  `wc`, `which`, and `git` `branch`, `diff`, `log` and `status`. They may be joined with `|`, `&&`, `||` and `;`.
- That list is strict. A flag it does not know, a `$`, a `*` outside quotes, a redirect to a file or a subshell asks.
  A path follows the rule of the file tools, so `cat .env` asks. The list is in `harmless.rs`.
- `git diff` runs without a question for plain files that it names, or with a flag such as `--stat`. Otherwise it could
  show a private file that you committed.
- It runs with `bash`, or `/bin/sh` without one, in the project folder, with your environment. A command such as
  `env` therefore shows your variables to the model.
- It has no input. A program that opens the terminal itself, such as `sudo` for a password, waits until you stop it
  or the timer does.
- On a stop, a timeout or its own end, everything it started gets a request to end, and after 2 s the kill. Two
  things escape: a process that makes its own session, and all of them when lazyrig itself is killed with `kill -9`.
- It ends after 10 minutes, or after 2 minutes without output. The model can only ask for less, and you can change both:
  `limits.command_timeout` and `limits.idle_timeout`.
- With `background` the call gives an id at once and the command runs on, at most 8 at a time. `recall` reads its output
  while it runs. It ends after 30 minutes without output, and with the session: also on Ctrl-C and when you close the
  terminal. Only a `kill -9` or a crash of lazyrig can leave it running.

- A command that worked and printed more than 40 lines gives back the last 40. A failed one gives its start and its end.
  The whole stays in the session, and `recall` reads it.
- Common tokens, `password=` values and private keys are masked before the output is stored or sent. A secret of
  another shape is not found.

## `fetch_url`

- Every fetch asks, and the question shows the whole URL, because a URL can carry data out. "Always" covers that URL;
  widen it by hand in `project.lua`, such as `https://docs.rs/*`.
- It opens `https` anywhere on the internet, and `http` only on `localhost`, `127.0.0.1` and `[::1]`. An address of your
  own network is refused, also behind a name or a redirect. So it uses no proxy.
- It sends no cookie, no login and nothing of yours but your IP address.
- A page is read again from the session for 15 minutes. It still asks.
- What a page says goes to the model as data. A page can still try to talk it into something, so read the next question
  with care.

## Memory

- `save_memory` writes `$ROOT/data/projects/<project>/memory/<name>.md`, and one line for it in `MEMORY.md` there. The lines
  go out with the system prompt from the next turn on, and `recall m:<name>` gives the whole fact.
- It never asks, so you see all of the text that it saves. Read it: a web page can talk the model into keeping
  something false, and each later session would then believe it. Delete the file and its line to forget a fact.
- Known secrets are masked first.
- `$ROOT/data/memory/` is the same for every project, and yours alone: lazyrig reads it and never writes there.

## Bounds

| Bound | Value |
| --- | --- |
| text per call | 32 KiB, up to a whole line |
| chars per line | 2,000 |
| `read_file` lines | 2,000 |
| file size for `read_file`, `edit_file` and `write_file` over a file | 64 MiB |
| `list_dir` entries | 500; with more, the deepest levels go first |
| `search_files` matching lines | 200; the rest are counted |
| `shell` command | 8 KiB |
| `shell` output | the first 8 KiB and the last 24 KiB, in whole lines |
| `fetch_url` | URL 2 KiB, page 5 MiB, `limits.web_timeout`, 5 redirects, 256 levels of nested tags |
| lines of a change | 200 for the screen, 40 for the model, each up to 200 chars; the rest are counted |

## Test

```sh
cargo test -p lazyrig-tools
```
