//! Which commands run without a question. Default deny: a command is harmless only when every part of it is
//! understood and on the list, so a mistake here costs a question and not a file.

use std::{env, ffi::OsStr, path::Path};

use crate::{project, text::shown};

/// A command that only reads.
struct Rule {
    /// The program, and the subcommand when it has some.
    name: &'static str,
    /// Allowed letters after one dash. Digits are always fine.
    short: &'static str,
    /// Allowed flags by their full name.
    long: &'static [&'static str],
    /// What the words that are no flags may be.
    words: Words,
}

#[derive(PartialEq)]
enum Words {
    /// None at all: one would write or make something.
    None,
    /// Files, or text that is checked as if it were a file.
    Paths,
    /// Plain files that exist, at least one, because without them it shows private files too. With one of these
    /// flags it shows no content, so then it is as [`Words::Paths`].
    FilesUnless(&'static [&'static str]),
    /// Anything, flags too: it is only printed.
    Any,
}

/// Before you add one, look for a flag or a word that writes, runs a program, reads a folder with the private
/// files in it, or never ends.
#[rustfmt::skip]
const RULES: [Rule; 17] = [
    Rule { name: "cat", short: "nbsAETv", long: &[], words: Words::Paths },
    Rule { name: "du", short: "shacdk", long: &["--max-depth"], words: Words::Paths },
    Rule { name: "echo", short: "", long: &[], words: Words::Any },
    Rule { name: "find", short: "", long: &[
        "-name", "-iname", "-path", "-type", "-size", "-mtime", "-maxdepth", "-mindepth", "-empty", "-not",
        "-a", "-o", "-print",
    ], words: Words::Paths },
    Rule { name: "git branch", short: "avr", long: &["--show-current", "--all", "--remotes"], words: Words::None },
    // No `-U`: it shows content even with `--stat`.
    Rule { name: "git diff", short: "wb", long: &[
        "--stat", "--numstat", "--shortstat", "--name-only", "--name-status", "--cached", "--staged",
    ], words: Words::FilesUnless(&["--stat", "--numstat", "--shortstat", "--name-only", "--name-status"]) },
    Rule { name: "git log", short: "n", long: &[
        "--oneline", "--stat", "--shortstat", "--name-only", "--name-status", "--graph", "--all", "--decorate",
        "--no-merges", "--reverse", "--max-count", "--since", "--until", "--author", "--grep", "--format",
        "--pretty",
    ], words: Words::Paths },
    Rule { name: "git status", short: "sb", long: &["--short", "--branch", "--porcelain"], words: Words::Paths },
    // No `-r` and no `-f`: they read files that nobody named.
    Rule { name: "grep", short: "niEFPvcwxlLohHqsmABCe", long: &["--color"], words: Words::Paths },
    Rule { name: "head", short: "ncqv", long: &[], words: Words::Paths },
    Rule { name: "ls", short: "laAhRtrS1dFisp", long: &["--color", "--all"], words: Words::Paths },
    Rule { name: "pwd", short: "LP", long: &[], words: Words::None },
    Rule { name: "sort", short: "nrukthVfbg", long: &[], words: Words::Paths },
    Rule { name: "tail", short: "ncqv", long: &[], words: Words::Paths },
    // A second file is where it writes.
    Rule { name: "uniq", short: "cdui", long: &[], words: Words::None },
    Rule { name: "wc", short: "lwcmL", long: &[], words: Words::Paths },
    Rule { name: "which", short: "a", long: &[], words: Words::Paths },
];

/// Why the user must allow `cmd`, or `None` when it is harmless in the project at `root`.
pub(crate) fn reason_to_ask(cmd: &str, root: &Path) -> Option<String> {
    let programs = env::var_os("PATH").unwrap_or_default();
    check(cmd, root, &programs).err()
}

/// `programs` is the `PATH` the command will run with.
fn check(cmd: &str, root: &Path, programs: &OsStr) -> Result<(), String> {
    let commands = split(cmd)?;
    // It runs the line, so it must be the user's own too.
    if is_from_project("bash", root, programs) {
        return Err("\"bash\" is a file of the project".to_owned());
    }
    for words in commands {
        check_command(&words, root, programs)?;
    }
    Ok(())
}

/// Splits a line into its commands, and each command into words as bash does. Fails on everything that bash
/// would expand, redirect or run in another way.
fn split(cmd: &str) -> Result<Vec<Vec<String>>, String> {
    let unclear = |c: char| Err(format!("{:?} in it can do anything", c.to_string()));
    let mut commands = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut rest = cmd;
    while let Some(c) = rest.chars().next() {
        if word.is_none()
            && let Some(after) = skip_error_redirect(rest)
        {
            rest = after;
            continue;
        }
        rest = &rest[c.len_utf8()..];
        match c {
            ' ' | '\t' | '\n' | ';' | '|' | '&' => {
                commands
                    .last_mut()
                    .into_iter()
                    .for_each(|words| words.extend(word.take()));
                match (c, rest.chars().next()) {
                    (' ' | '\t', _) => continue,
                    ('|', Some('|')) | ('&', Some('&')) => rest = &rest[1..],
                    ('&', _) => return unclear('&'),
                    _ => {}
                }
                commands.push(Vec::new());
            }
            '\'' => {
                let Some((text, after)) = rest.split_once('\'') else {
                    return unclear('\'');
                };
                word.get_or_insert_default().push_str(text);
                rest = after;
            }
            '"' => {
                let Some((text, after)) = rest.split_once('"') else {
                    return unclear('"');
                };
                // A backslash is itself here, unless it stands before one of these.
                let escapes = ["\\\\", "\\$", "\\`", "\\\n"]
                    .iter()
                    .any(|e| text.contains(e));
                if let Some(c) = text.chars().find(|c| matches!(c, '$' | '`')) {
                    return unclear(c);
                }
                if escapes || text.ends_with('\\') {
                    return unclear('\\');
                }
                word.get_or_insert_default().push_str(text);
                rest = after;
            }
            // `HEAD~2`. At the start of a word it is a home folder.
            '~' if word
                .as_ref()
                .is_some_and(|w| w.ends_with(char::is_alphanumeric)) =>
            {
                word.get_or_insert_default().push(c);
            }
            c if c.is_alphanumeric() || "-_./:=,@%+^".contains(c) => {
                word.get_or_insert_default().push(c);
            }
            c => return unclear(c),
        }
    }
    commands
        .last_mut()
        .into_iter()
        .for_each(|words| words.extend(word.take()));
    commands.retain(|words| !words.is_empty());
    if commands.is_empty() {
        return Err("it is empty".to_owned());
    }
    Ok(commands)
}

/// The text after a redirect of errors that writes no file.
fn skip_error_redirect(text: &str) -> Option<&str> {
    ["2>&1", "2>/dev/null"].iter().find_map(|redirect| {
        let after = text.strip_prefix(redirect)?;
        after
            .chars()
            .next()
            .is_none_or(|c| " \t\n;|".contains(c))
            .then_some(after)
    })
}

/// Checks one command: its name, each flag and each path.
fn check_command(words: &[String], root: &Path, programs: &OsStr) -> Result<(), String> {
    let mut rules = RULES.iter();
    let rule = rules.find(|rule| {
        let name: Vec<_> = rule.name.split(' ').collect();
        words.len() >= name.len() && words[..name.len()] == name[..]
    });
    let program = &words[0];
    let Some(rule) = rule else {
        let name = words[..words.len().min(if program == "git" { 2 } else { 1 })].join(" ");
        return Err(format!("{} can change anything you can", quoted(&name)));
    };
    if is_from_project(program, root, programs) {
        return Err(format!("{} is a file of the project", quoted(program)));
    }
    // Without its own `.git`, git also takes a folder that only looks like a repository, with any config in it.
    if program == "git" && !root.join(".git").exists() {
        return Err("the project is not a git repository".to_owned());
    }
    if rule.words == Words::Any {
        return Ok(());
    }

    let words = &words[rule.name.split(' ').count()..];
    for word in words {
        let path = if word.len() > 1 && word.starts_with('-') {
            let (flag, value) = word.split_once('=').unwrap_or((word, ""));
            // Also after `--`: a flag before it can take the `--` as its value.
            let is_short = !word.starts_with("--")
                && word[1..]
                    .chars()
                    .all(|c| c.is_ascii_digit() || rule.short.contains(c));
            if word != "--" && !is_short && !rule.long.contains(&flag) {
                return Err(format!(
                    "{} {} is not known as harmless",
                    rule.name,
                    quoted(flag)
                ));
            }
            value
        } else if rule.words == Words::None {
            return Err(format!(
                "{} {} can change something",
                rule.name,
                quoted(word)
            ));
        } else {
            word
        };
        check_path(path, root)?;
        // `HEAD:.env` and `name=.env` hold a path too.
        for part in path.split([':', '=']) {
            check_path(part, root)?;
        }
    }
    if let Words::FilesUnless(flags) = rule.words
        && !words.iter().any(|word| flags.contains(&&**word))
        && !names_only_files(words, root)
    {
        return Err(format!("{} can show private files", rule.name));
    }
    Ok(())
}

/// Whether the words limit a git command to files: at least one file, and nothing else but `HEAD~2` and flags.
fn names_only_files(words: &[String], root: &Path) -> bool {
    let is_head = |word: &str| {
        let steps = word.strip_prefix("HEAD");
        steps.is_some_and(|steps| {
            steps
                .chars()
                .all(|c| c.is_ascii_digit() || "~^".contains(c))
        })
    };
    let mut names = words
        .iter()
        .filter(|word| !word.starts_with('-') && !is_head(word))
        .peekable();
    // Git reads these as a pattern, even when a file has that name.
    let is_pattern = |name: &str| name.starts_with(':') || name.contains(['*', '?', '[', '\\']);
    names.peek().is_some() && names.all(|name| !is_pattern(name) && root.join(name).is_file())
}

/// Holds a word to the rule of the file tools. Text that is no path passes as a new project file would.
fn check_path(word: &str, root: &Path) -> Result<(), String> {
    match project::find_new(root, word) {
        Ok(place) => match place.why {
            None => Ok(()),
            Some(why) => Err(format!("{} is {why}", quoted(word))),
        },
        Err(_) => Err(format!("{} cannot be checked", quoted(word))),
    }
}

/// Whether `PATH` leads to a file of the project, which the model could have written.
fn is_from_project(program: &str, root: &Path, programs: &OsStr) -> bool {
    env::split_paths(programs)
        // A relative entry counts from the project, where the command runs.
        .map(|dir| root.join(dir).join(program))
        .find(|file| file.is_file())
        .and_then(|file| file.canonicalize().ok())
        .is_some_and(|file| file.starts_with(root))
}

/// Text from the model inside a reason: escaped and short.
fn quoted(text: &str) -> String {
    const MAX: usize = 60;
    match text.char_indices().nth(MAX) {
        None => format!("\"{}\"", shown(text).replace('\n', "\\n")),
        Some((end, _)) => format!("\"{}…\"", shown(&text[..end]).replace('\n', "\\n")),
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::symlink, path::PathBuf};

    use tempfile::TempDir;

    use super::*;

    /// A git project with a plain file, private ones and links.
    fn project() -> (TempDir, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap().join("proj");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        for file in [
            "a.txt",
            "src/b.rs",
            ".env",
            "server.pem",
            "s*",
            "../outside",
        ] {
            fs::write(root.join(file), "x").unwrap();
        }
        symlink(root.join(".env"), root.join("notes")).unwrap();
        (home, root)
    }

    fn ask(cmd: &str, root: &Path) -> Option<String> {
        check(cmd, root, OsStr::new("/usr/bin:/bin")).err()
    }

    #[test]
    fn plain_reads_need_no_question() {
        let (_home, root) = project();
        for cmd in [
            "ls",
            "ls -la src",
            "cat a.txt src/b.rs",
            "head -n 5 a.txt; tail -20 a.txt",
            "cat a.txt | grep -in 'fn .*(x|y)$' | sort -rn | uniq -c | wc -l",
            "grep -n \"a\\.b\" a.txt 2>/dev/null || echo 'no $match'",
            "find . -name '*.rs' -not -path './target/*' 2>&1 | head",
            "git status --short && git diff --stat HEAD~2 -- src",
            "git log --oneline -5 --format='%h %s'\ngit branch -a",
            "echo --anything /etc",
            "git diff HEAD~1 a.txt src/b.rs; git diff --cached -w -- a.txt",
            "du -sh src",
            "pwd;",
        ] {
            assert_eq!(ask(cmd, &root), None, "{cmd}");
        }
    }

    #[test]
    fn everything_else_asks_and_says_why() {
        let (_home, root) = project();
        for (cmd, why) in [
            // Not on the list, wherever it stands.
            ("cargo test", "\"cargo\" can change anything you can"),
            ("ls && rm -rf src", "\"rm\" can change"),
            ("ls\nrm a.txt", "\"rm\" can change"),
            ("cat a.txt | sh", "\"sh\" can change"),
            ("X=1 ls", "\"X=1\" can change"),
            ("/tmp/ls", "\"/tmp/ls\" can change"),
            ("git push", "\"git push\" can change"),
            ("git -C src status", "\"git -C\" can change"),
            ("git show HEAD", "\"git show\" can change"),
            // Syntax that bash expands or redirects.
            ("echo $HOME", "\"$\" in it"),
            ("echo \"$(id)\"", "\"$\" in it"),
            ("echo \"`id`\"", "\"`\" in it"),
            ("ls > a.txt", "\">\" in it"),
            ("ls 2>a.txt", "\">\" in it"),
            ("ls 2>/dev/null/../x", "\">\" in it"),
            ("cat < a.txt", "\"<\" in it"),
            ("ls & rm x", "\"&\" in it"),
            ("ls |& sh", "\"&\" in it"),
            ("(ls)", "\"(\" in it"),
            ("cat *", "\"*\" in it"),
            ("cat {a,b}", "\"{\" in it"),
            ("cat ~/x", "\"~\" in it"),
            ("c\\at x", "\"\\\\\" in it"),
            ("ls # x", "\"#\" in it"),
            ("echo 'open", "\"'\" in it"),
            ("echo \"a\\\"; rm x; echo \\\"b\"", "\"\\\\\" in it"),
            ("ls\u{a0}x", "in it"),
            ("", "empty"),
            // Flags that write, run or read more than what was named.
            ("sort -o a.txt a.txt", "sort \"-o\" is not known"),
            ("sort '-ro' a.txt", "sort \"-ro\" is not known"),
            ("sort -k -- -o a.txt", "sort \"-o\" is not known"),
            ("sort --outp=a.txt a.txt", "sort \"--outp\" is not known"),
            ("find . -name x -delete", "find \"-delete\" is not known"),
            ("find . -exec rm x", "find \"-exec\" is not known"),
            ("grep -rn x .", "grep \"-rn\" is not known"),
            ("tail -f a.txt", "tail \"-f\" is not known"),
            (
                "git diff --output=a.txt",
                "git diff \"--output\" is not known",
            ),
            (
                "git diff --no-index a b",
                "git diff \"--no-index\" is not known",
            ),
            ("git log -p", "git log \"-p\" is not known"),
            // A diff that could show a private file.
            ("git diff", "git diff can show private files"),
            ("git diff HEAD~5", "git diff can show"),
            ("git diff -- src", "git diff can show"),
            ("git diff -- a.txt '*'", "git diff can show"),
            ("git diff -- a.txt gone", "git diff can show"),
            // A file with this name exists, but git reads it as a pattern.
            ("git diff -- 's*'", "git diff can show"),
            ("git diff -- ':/'", "is outside"),
            ("git diff --stat -U3", "git diff \"-U3\" is not known"),
            // Words that write.
            ("uniq a.txt src/b.rs", "uniq \"a.txt\" can change"),
            ("git branch new", "git branch \"new\" can change"),
            // Private and outside files, by any road.
            ("cat .env", "\".env\" is hidden or secret"),
            ("cat 'no''tes'", "\"notes\" is hidden or secret"),
            ("cat server.pem", "\"server.pem\" is hidden or secret"),
            ("cat src/../.env", "\"src/../.env\" is hidden or secret"),
            ("head ../outside", "\"../outside\" is outside the project"),
            ("ls /etc", "\"/etc\" is outside the project"),
            (
                "git diff HEAD:.env HEAD:a.txt",
                "\".env\" is hidden or secret",
            ),
            ("git log --format=/etc/passwd", "\"/etc/passwd\" is outside"),
            ("cat new/../a.txt", "\"new/../a.txt\" cannot be checked"),
        ] {
            let got = ask(cmd, &root).unwrap_or_else(|| panic!("no question: {cmd}"));
            assert!(got.contains(why), "{cmd}: {got}");
        }
    }

    #[test]
    fn a_program_or_a_repository_made_by_the_model_asks() {
        let (_home, root) = project();
        fs::create_dir(root.join("bin")).unwrap();
        fs::write(root.join("bin/ls"), "").unwrap();
        for programs in ["bin:/usr/bin", root.join("bin").to_str().unwrap()] {
            let got = check("ls", &root, OsStr::new(programs)).unwrap_err();
            assert_eq!(got, "\"ls\" is a file of the project");
        }
        assert_eq!(check("ls", &root, OsStr::new("/usr/bin:bin")), Ok(()));
        fs::rename(root.join("bin/ls"), root.join("bin/bash")).unwrap();
        let got = check("ls", &root, OsStr::new("bin:/usr/bin")).unwrap_err();
        assert_eq!(got, "\"bash\" is a file of the project");

        fs::remove_dir(root.join(".git")).unwrap();
        fs::write(root.join("HEAD"), "").unwrap();
        let got = ask("git status", &root).unwrap();
        assert!(got.contains("not a git repository"), "{got}");
    }
}
