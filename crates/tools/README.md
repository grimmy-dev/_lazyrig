# lazyrig-tools

The tools a model can use. It implements the `ToolRunner` port, so the agent runs a call and never learns
what a tool does.

| Tool | Arguments | Gives |
| --- | --- | --- |
| `read_file` | `path`, `offset?`, `limit?` | numbered lines, and how to continue when there are more |

## Rules

- Everything in a call comes from the model, so each tool checks its own input. A bad call gives an error text
  back to the model, and the turn goes on.
- A tool opens files of the current project only. Links are followed before the check, so a link cannot lead
  out.
- Hidden files, such as `.env` and everything in `.git`, and files that look like keys or passwords are
  refused. lazyrig cannot ask you for permission yet, so the answer is no. The check goes by name: a password
  in a normal file can be read and is then sent to your provider.
- A tool bounds its own output.

| `read_file` bound | Value |
| --- | --- |
| lines per call | 2,000 |
| chars per line | 2,000 |
| text per call | 32 KiB, up to a whole line |
| file size | 64 MiB |

## Test

```sh
cargo test -p lazyrig-tools
```
