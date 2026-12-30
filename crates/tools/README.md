# lazyrig-tools

The tools a model can use. It implements the `ToolRunner` port, so the agent runs a call and never learns
what a tool does.

| Tool | Arguments | Gives |
| --- | --- | --- |
| `read_file` | `path`, `offset?`, `limit?` | numbered lines, and how to continue when there are more |
| `list_dir` | `path?`, `depth?` | the names in a folder as an indented tree, two levels unless asked |
| `search_files` | `pattern`, `path?`, `glob?` | the lines that match a regex, by file, and how many there are |

## Rules

- Everything in a call comes from the model, so each tool checks its own input. A bad call gives an error text
  back to the model, and the turn goes on.
- A tool opens files of the current project only. Links are followed before the check, so a link cannot lead
  out.
- Hidden files, such as `.env` and everything in `.git`, and files that look like keys or passwords are
  refused. lazyrig cannot ask you for permission yet, so the answer is no. The check goes by name: a password
  in a normal file can be read and is then sent to your provider.
- `search_files` refuses the same files as `read_file`, whatever the glob says. `list_dir` can show the name of
  a secret file, never its text.
- A list and a search leave out gitignored files. A call that names one by its path still gets it.
- A search says how many files it could not read to the end, so its count is never taken as complete.
- When a turn stops, its running tool stops too.
- A tool bounds its own output.

| Bound | Value |
| --- | --- |
| text per call | 32 KiB, up to a whole line |
| chars per line | 2,000 |
| `read_file` lines | 2,000 |
| `read_file` file size | 64 MiB |
| `list_dir` entries | 500; with more, the deepest levels go first |
| `search_files` matching lines | 200; the rest are counted |

## Test

```sh
cargo test -p lazyrig-tools
```
