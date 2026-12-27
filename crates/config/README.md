# lazyrig-config

The user's lua settings, checked and typed. It implements the `Settings` port, so the agent reads provider
records and never sees lua.

It reads one file, `$ROOT/init.lua`, once at start:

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

Keys never go in this file.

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
| unknown key | one warning |
| file unreadable or not UTF-8 | `Config::load` fails |

A warning names keys and types, never a value, because `os.getenv` can put a secret in any value. The one
exception is a `model` with no declared provider.

## Sandbox

A file sees `string`, `table`, `math`, `os.time`, `os.date`, `os.getenv` and the basic functions, on an
allowlist. There is no `io`, `require`, `load` or `pcall`. A run stops at 8 MiB or 10 million instructions.

## Test

```sh
cargo test -p lazyrig-config
```
