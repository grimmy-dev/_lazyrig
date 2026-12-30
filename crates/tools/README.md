# lazyrig-tools

The tools a model can use. It implements the `ToolRunner` port, so the agent runs a call and never learns
what a tool does.

| Tool | Arguments | Gives |
| --- | --- | --- |
| `read_file` | `path`, `offset?`, `limit?` | numbered lines, and how to continue when there are more |
| `list_dir` | `path?`, `depth?`, `hidden?` | the names in a folder as an indented tree, two levels unless asked |
| `search_files` | `pattern`, `path?`, `glob?`, `hidden?` | the lines that match a regex, by file, and how many there are |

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
