# lazyrig-config

The user's lua settings, checked and typed, what they allowed for good, and the project's instructions for the model. It implements the `Settings`
port, so the agent reads provider records and a system prompt and never sees lua or a file.

The settings are in `$ROOT/config/init.lua`, read once at start:

```lua
providers.gemini = {
  dialect = "chat-completions",
  base_url = "https://generativelanguage.googleapis.com/v1beta/openai",
}

model = "gemini/gemini-3.1-flash-lite"
```

| Key | Rule |
| --- | --- |
| `providers.<name>` | name `[a-z0-9-]+`, 1-32 bytes; write `providers["my-name"]` when it holds a `-` |
| `.dialect` | a known dialect: `"chat-completions"` |
| `.base_url` | `https://`, or `http://` on localhost; no user, password, `?` or `#` |
| `model` | `"<provider>/<model id>"`, split at the first `/`; the provider must be declared |
| `limits.auto_compaction_limit` | tokens of talk before old turns drop to one line each, 10000 to 2000000; `150000` when not set |

An MCP server is one line in `mcps`:

```lua
mcps = {
  { name = "github", cmd = "npx -y some-server@1.2.3", env = { TOOLSETS = "issues" }, secrets = { "GITHUB_TOKEN" } },
}
```

- It runs with your rights, so read what you declare, and name an exact version.
- `cmd` is split at spaces, and no shell reads it, so quotes and `$NAME` do nothing.
- `secrets` holds names only. `lazyrig mcp key github GITHUB_TOKEN` asks for the value and saves it in the keyring.
- A server in a project folder is not read, because a cloned repository could bring its own.

lazyrig does not know a model's window yet. For one under 200k, set the limit to about three quarters of it.

Keys never go in this file.

## Lasting permissions

An "always" adds one line to `$ROOT/data/projects/<project>/lua/permissions.lua`:

```lua
return {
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

## Adding a provider

`add_provider` puts one block at the end of the file and changes no line of yours. It sets `model` only when
the file has none. It runs the new text before it writes, so a file with a lua error is refused and stays as
it was.

## When something is wrong

| Problem | Result |
| --- | --- |
| no file | empty settings, no warning |
| lua error | the whole file is dropped, one warning with the line |
| bad provider block | that block is skipped, one warning with the key path |
| bad `model` | no model is set, one warning |
| bad limit | the default counts, one warning |
| bad server | that one is skipped, one warning without its values |
| unknown key | one warning |
| `init.lua` unreadable or not UTF-8 | `Config::load` fails |
| `permissions.lua` broken | it allows nothing, one warning; a bad line alone is skipped |
| `AGENTS.md` unreadable, too large or a wrong link | it is not used, one warning |

A warning names keys and types, never a value, because `os.getenv` can put a secret in any value. The one
exception is a `model` with no declared provider.

## Sandbox

A file sees `string`, `table`, `math`, `os.time`, `os.date`, `os.getenv` and the basic functions, on an
allowlist. There is no `io`, `require`, `load` or `pcall`. A run stops at 8 MiB or 10 million instructions.

## Test

```sh
cargo test -p lazyrig-config
```
