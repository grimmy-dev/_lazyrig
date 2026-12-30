# lazyrig-config

The user's lua settings, checked and typed, and the project's instructions for the model. It implements the `Settings`
port, so the agent reads provider records and a system prompt and never sees lua or a file.

The settings are one file, `$ROOT/init.lua`, read once at start:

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

lazyrig does not know a model's window yet. For one under 200k, set the limit to about three quarters of it.
| `limits.auto_compaction_limit` | tokens of talk before its old turns are summed up, 1000 to 2000000; `100000` when not set |

lazyrig does not know the window of a model yet. For one under 128k, set the limit to about three quarters of it.

Keys never go in this file.

## Instructions for the model

The system prompt is built once at start: `src/system.md`, the name of the project folder, and the project's
`AGENTS.md`, or its `CLAUDE.md` when there is none. lazyrig reads no personal instruction file of yours.

- The file can only be a link to one of those two names inside the project. Else a cloned repository could send
  another file of yours, such as a key, to the provider.
- A file over 64 KiB is not used, because half of the rules can say the opposite of all of them.
- An `@other.md` line is not followed.
- The model can write the file like any other. It counts from the next start.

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
| bad limit | the default counts, one warning |
| unknown key | one warning |
| `init.lua` unreadable or not UTF-8 | `Config::load` fails |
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
