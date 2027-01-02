# lazyrig-config

The user's lua settings, checked and typed, what they allowed for good, and the project's instructions for the model. It implements the `Settings`
port, so the agent reads provider records and a system prompt and never sees lua or a file.

Settings come from lua files, read once at start. A later one wins, and a missing one says nothing:

| File | Who writes it | Holds |
| --- | --- | --- |
| `$ROOT/config/lazyrig.lua` | lazyrig | every setting that is not at its default, one line each |
| `$ROOT/config/plugins.lua` | lazyrig | `providers` and `mcps` |
| `$ROOT/config/init.lua` | you | the same settings, with logic |
| `$ROOT/data/projects/<project>/project.lua` | lazyrig | `defaults.model`, `defaults.effort` and `mcps` for one project |

In `plugins.lua`:

```lua
providers["gemini"] = {
  dialect = "chat-completions",
  base_url = "https://generativelanguage.googleapis.com/v1beta/openai",
}
```

In `init.lua`, with logic when you like:

```lua
defaults.model = "gemini/gemini-3.1-flash-lite"
if os.getenv("SSH_TTY") then limits.idle_timeout = "5m" end
```

You can edit the files of lazyrig by hand too. Your settings stay there, your comments are lost at its next change, and
code in them is an error.

| Key | Rule |
| --- | --- |
| `providers.<name>` | name `[a-z0-9-]+`, 1-32 bytes; write `providers["my-name"]` when it holds a `-` |
| `.dialect` | a known dialect: `"chat-completions"` |
| `.base_url` | `https://`, or `http://` on localhost; no user, password, `?` or `#` |
| `defaults.model` | `"<provider>/<model id>"`, split at the first `/`; the provider must be declared |

Every other setting is a row of `SETTINGS` in [`src/settings.rs`](src/settings.rs), with its range and default. On and off
are `true` and `false`, a time is `"30s"`, `"10m"` or `"2h"`, and tokens are `"150K"` or `"1M"`. lazyrig acts on
`defaults.model`, `defaults.effort` and `limits` so far, without `parallel_tool_calls` and `max_sub_sessions`. `/config` shows
them with their source, and marks one of the others as "not used yet" when you set it.

An MCP server is one entry of `mcps`, in `plugins.lua` or `project.lua`:

```lua
mcps = {
  { name = "github", cmd = "npx -y some-server@1.2.3", env = { TOOLSETS = "issues" }, secrets = { "GITHUB_TOKEN" } },
}
```

- It runs with your rights, so read what you declare, and name an exact version.
- `cmd` is split at spaces, and no shell reads it, so quotes and `$NAME` do nothing.
- `secrets` holds names only. `lazyrig mcp key github GITHUB_TOKEN` asks for the value and saves it in the keyring.
- A server in a project folder is not read, because a cloned repository could bring its own.

lazyrig does not know a model's window yet. For one under 200k, set `limits.auto_compact_at` to about
three quarters of it.

Keys never go in this file.

## Your own rules

In `init.lua`, for every project. lazyrig never writes them:

```lua
permissions.allow = { shell = { "cargo *", "git status" }, call_mcp_tool = { "github:*" } }
permissions.deny = { shell = { "git push*" }, read_file = { "./secret/*" } }
```

- A rule is for one tool: `read_file`, `list_dir`, `search_files`, `edit_file`, `write_file`, `delete`, `shell`, `fetch_url` or
  `call_mcp_tool`. So a deny for `read_file` does not stop a `cat` in `shell`, which asks as always.
- It is matched with the command, the URL, `server:tool`, or the real path: `./` and the path in the project, or the whole one.
- A deny wins over everything, also over `--yes`. A dangerous call asks each time, also with an allow.
- In an allow a `*` is careful, as below. In a deny it takes everything, and each command in a line counts by itself too:
  `git push*` also forbids `cd a && git push; ls`.
- A deny is no sandbox: it cannot see what a script does. What you did not allow still asks.
- When a rule cannot be read, or `init.lua` has an error, no session starts: the lost rule could be a deny.

## Lasting permissions

An "always" adds one line to the `project.lua` of the project:

```lua
permissions.allow = {
  ["shell"] = {
    "make build",
  },
}
```

- The line covers exactly that call. You can widen it by hand: `cargo test *`. A `*` never stands for
  ``; & | ` $ ( ) < >`` or a line break, so `git *` does not allow `git log; rm x`. Write `\\*` in the file for a real star.
- A dangerous call asks each time, whatever the file says. [`tools`](../tools/README.md) decides which ones.
- Your edits count from the next start or the next "always". Comments other than the first ones are lost then.
- A file with a mistake is never overwritten. The new line then counts until you quit.
- Remove a line to be asked again.

## Instructions for the model

The system prompt is built once at start: `src/system.md`, the name of the project folder, and the project's
`AGENTS.md`, or its `CLAUDE.md` when there is none. lazyrig reads no personal instruction file of yours.

- The file can only be a link to one of those two names inside the project. Else a cloned repository could send
  another file of yours, such as a key, to the provider.
- A file over 64 KiB is not used, because half of the rules can say the opposite of all of them.
- An `@other.md` line is not followed.
- The model can write the file like any other. It counts from the next start.

After that come the kept facts: `$ROOT/data/memory/MEMORY.md`, yours for every project, then the one of the project. They are
read on each turn. [`tools`](../tools/README.md) says how the model saves one.

## Writing

lazyrig never changes `init.lua`. It changes one of its own files in one way: take a lock on the folder, read the file
again, change it and write it whole. So two lazyrigs at the same moment both keep their change. A file with anything in
it that lazyrig cannot read stays as it is, and the error names the line. A value at its default is not written
in `lazyrig.lua`.

`add_provider` puts the provider in `plugins.lua`. When no usable model is set, it puts the provider's own in `lazyrig.lua`.

`/config set` checks every pair first, and one bad pair writes nothing. A setting that `init.lua` or `project.lua` sets is
refused with the place, because the new value would not count.

`/config import` takes a `lazyrig.lua` from somewhere else, at most 64 KiB. It changes only `theme`, `chat`, `input` and
`plain`. What it does not name there goes back to its default, and everything else stays yours. The file of before goes to
`$ROOT/data/backups/config/lazyrig.lua`, in place of the one before it. Import that one to go back.

`lazyrig config schema` prints every setting with what passes and its default.

## When something is wrong

| Problem | Result |
| --- | --- |
| no file | the defaults, no warning |
| lua error | that file is dropped, the others count, one warning with the line; with one in `init.lua` no session starts |
| bad provider block | that block is skipped, one warning with the key path |
| `defaults.model` with no declared provider | the model of the file before counts, or none is set; one warning |
| bad setting | the value of the file before, or the default, counts; one warning with the line |
| `format` of a newer lazyrig | that file is dropped, one warning |
| bad server | that one is skipped, one warning without its values |
| unknown key | one warning |
| `init.lua` unreadable or not UTF-8 | `Config::load` fails; one of the others gives a warning |
| `project.lua` broken | it allows nothing, one warning; a bad line alone is skipped |
| `AGENTS.md` unreadable, too large or a wrong link | it is not used, one warning |

A warning names keys and types, never a value, because `os.getenv` can put a secret in any value.

## Sandbox

`init.lua` sees `string`, `table`, `math`, `os.time`, `os.date`, `os.getenv` and the basic functions, on an
allowlist. There is no `io`, `require`, `load` or `pcall`. The files of lazyrig are data: in them no
function exists at all. A run stops at 8 MiB or 10 million instructions.

## Test

```sh
cargo test -p lazyrig-config
```
