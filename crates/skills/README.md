# lazyrig-skills

The user's skills: folders that each hold a `SKILL.md`, the same ones that other agent tools use. This crate is the only
place that knows where they are and how such a file looks.

| Call | Does |
| --- | --- |
| `Skills::link_shared` | makes `$ROOT/data/skills` a link to `~/.agents/skills`, when that folder exists |
| `Skills::list` | every skill with its description |
| `Skills::load` | the instructions of one skill, and where its other files are |

## Install a skill

```sh
npx skills add <owner/repo> -g
```

That is the common installer, and it puts skills in `~/.agents/skills`. lazyrig has none of its own, and it finds a new
skill at once. A skill tells the model what to do, so read it before you install it.

## Rules

- A `$ROOT/data/skills` with something in it stays as it is, and is then the only place that is read.
- The name of a skill is the name of its folder, `a-z 0-9 _ -`. A command such as `/help` wins over a skill with that name.
- `disable-model-invocation: true` in the head means that only you can load it.
- A `SKILL.md` that is a link out of its folder is refused, because a skill from the network could name a key that way.
- A `SKILL.md` over 64 KiB is refused: each turn sends all of a loaded skill.
- Skills inside a project folder are not read, because a cloned repository could bring its own.

## Test

```sh
cargo test -p lazyrig-skills
```
