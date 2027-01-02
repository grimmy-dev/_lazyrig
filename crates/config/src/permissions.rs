//! What the user allowed for good in one project. Each "always" adds one line to its `project.lua`.

use std::{collections::BTreeMap, path::PathBuf};

use lazyrig_core::event::ALWAYS_MAX;
use lazyrig_ports::NotSaved;
use mlua::{Table, Value};
use parking_lot::RwLock;

use crate::{
    files::File,
    save::{self, SaveError},
    sections::{shown, text},
};

/// Most patterns of one tool.
const PATTERNS_MAX: usize = 256;
/// What a `*` in an allow never stands for. They join, nest or redirect commands, so `git *` must not allow
/// `git log; rm x`.
const STOP: [char; 10] = [';', '&', '|', '`', '$', '(', ')', '<', '>', '\n'];

/// The patterns of each tool, as the file has them.
pub(crate) type Rules = BTreeMap<String, Vec<String>>;

/// The user's own rules, for every project.
#[derive(Clone, PartialEq, Debug, Default)]
pub(crate) struct Policy {
    pub allow: Rules,
    /// Wins over every allow.
    pub deny: Rules,
}

/// The lasting permissions of one project.
pub(crate) struct Permissions {
    file: PathBuf,
    known: RwLock<Known>,
}

/// What is allowed in this run.
struct Known {
    /// The file, as last read or written.
    saved: Rules,
    /// What the file could not take.
    unsaved: Rules,
}

impl Permissions {
    /// The ones that the `project.lua` at `file` holds: `saved`.
    pub(crate) fn new(file: PathBuf, saved: Rules) -> Self {
        let unsaved = Rules::new();
        Self {
            file,
            known: RwLock::new(Known { saved, unsaved }),
        }
    }

    /// Whether a pattern of `tool` covers the whole `arg`.
    pub(crate) fn allow(&self, tool: &str, arg: &str) -> bool {
        let known = self.known.read();
        covers(&known.saved, tool, arg) || covers(&known.unsaved, tool, arg)
    }

    /// Allows exactly `arg` from now on. When the file cannot take it, it counts for this run only. Blocking.
    pub(crate) fn remember(&self, tool: &str, arg: &str) -> Result<(), NotSaved> {
        // Held for the whole save, so an older state never replaces a newer one.
        let mut known = self.known.write();
        match self.save(tool, arg) {
            Ok(saved) => {
                known.saved = saved;
                Ok(())
            }
            Err(why) => {
                let patterns = known.unsaved.entry(tool.to_owned()).or_default();
                patterns.push(escape(arg));
                Err(NotSaved(why.to_string().into()))
            }
        }
    }

    /// Adds `arg` to the file as it is on disk now.
    fn save(&self, tool: &str, arg: &str) -> Result<Rules, SaveError> {
        let said = save::change(File::Project, &self.file, |said| {
            if covers(&said.allowed, tool, arg) {
                return Ok(());
            }
            let patterns = said.allowed.entry(tool.to_owned()).or_default();
            if patterns.len() >= PATTERNS_MAX {
                let why = format!("{tool} has {PATTERNS_MAX} lines already");
                return Err(SaveError::Full(why));
            }
            patterns.push(escape(arg));
            Ok(())
        })?;
        Ok(said.allowed)
    }
}

/// Whether a pattern of `tool` in `rules` covers the whole `arg`, for a yes. A star is careful: it ends where another
/// command could start.
pub(crate) fn covers(rules: &Rules, tool: &str, arg: &str) -> bool {
    any_matches(rules, tool, arg, &STOP)
}

/// Whether a pattern of `tool` in `rules` forbids `subject`. Here a star takes everything, and in `shell` each command
/// of a line counts by itself too, so `git push*` also finds `cd a && git push; ls`.
pub(crate) fn forbids(rules: &Rules, tool: &str, subject: &str) -> bool {
    let mut parts = subject.split(STOP).map(str::trim);
    any_matches(rules, tool, subject, &[])
        || tool == "shell" && parts.any(|part| any_matches(rules, tool, part, &[]))
}

fn any_matches(rules: &Rules, tool: &str, arg: &str, stop: &[char]) -> bool {
    let mut patterns = rules.get(tool).into_iter().flatten();
    patterns.any(|pattern| parse(pattern).is_ok_and(|glob| matches(&glob, arg, stop)))
}

/// The `permissions` table. A bad entry is left out with a warning that never quotes it. Only with `has_deny` it can
/// forbid something.
pub(crate) fn read(
    value: Value,
    has_deny: bool,
    warn: &mut impl FnMut(String),
) -> mlua::Result<Policy> {
    let mut policy = Policy::default();
    let Value::Table(table) = value else {
        if !value.is_nil() {
            warn("permissions: expected a table".to_owned());
        }
        return Ok(policy);
    };
    for pair in table.pairs::<Value, Value>() {
        let (key, tools) = pair?;
        let path = format!("permissions.{}", shown(&key));
        let rules = match text(&key).as_deref() {
            Ok("allow") => &mut policy.allow,
            Ok("deny") if has_deny => &mut policy.deny,
            _ => {
                warn(format!("{path}: unknown key"));
                continue;
            }
        };
        let Value::Table(tools) = tools else {
            warn(format!("{path}: expected a table"));
            continue;
        };
        for entry in tools.pairs::<Value, Value>() {
            let (tool, list) = entry?;
            let path = format!("{path}.{}", shown(&tool));
            let (Ok(tool), Value::Table(list)) = (text(&tool), list) else {
                warn(format!("{path}: expected `tool = {{ \"pattern\", ... }}`"));
                continue;
            };
            rules.insert(tool, patterns(&list, &path, warn)?);
        }
    }
    Ok(policy)
}

/// The patterns of one tool, which stands at `path`.
fn patterns(list: &Table, path: &str, warn: &mut impl FnMut(String)) -> mlua::Result<Vec<String>> {
    let mut patterns = Vec::new();
    for entry in list.pairs::<Value, Value>() {
        let Ok(pattern) = text(&entry?.1) else {
            warn(format!("{path}: expected only strings"));
            continue;
        };
        match parse(&pattern) {
            Err(why) => warn(format!("{path}: {why}")),
            Ok(_) if patterns.len() == PATTERNS_MAX => {
                warn(format!("{path}: only {PATTERNS_MAX} lines count"));
                break;
            }
            Ok(_) => patterns.push(pattern),
        }
    }
    Ok(patterns)
}

/// One step of a pattern.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Tok {
    Char(char),
    Star,
}

/// The pattern that covers `arg` and nothing else.
fn escape(arg: &str) -> String {
    arg.replace('\\', "\\\\").replace('*', "\\*")
}

fn parse(pattern: &str) -> Result<Vec<Tok>, &'static str> {
    let mut glob = Vec::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        glob.push(match c {
            '*' => Tok::Star,
            '\\' => match chars.next() {
                Some(c @ ('*' | '\\')) => Tok::Char(c),
                _ => return Err("a \\ stands only before a * or a \\"),
            },
            c => Tok::Char(c),
        });
    }
    if glob.len() > ALWAYS_MAX {
        return Err("a pattern is too long");
    }
    Ok(glob)
}

/// Whether `glob` covers all of `arg`. A star takes no char of `stop`.
fn matches(glob: &[Tok], arg: &str, stop: &[char]) -> bool {
    let arg: Vec<char> = arg.chars().collect();
    let (mut at, mut read) = (0, 0);
    // The last star, and where the text after it starts.
    let mut star = None;
    loop {
        match (glob.get(at), arg.get(read)) {
            (Some(Tok::Star), _) => {
                at += 1;
                star = Some((at, read));
            }
            (Some(Tok::Char(want)), Some(got)) if want == got => {
                at += 1;
                read += 1;
            }
            (None, None) => return true,
            // The star takes one more, when it may.
            _ => match star {
                Some((after, end)) if arg.get(end).is_some_and(|c| !stop.contains(c)) => {
                    star = Some((after, end + 1));
                    (at, read) = (after, end + 1);
                }
                _ => return false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::*;
    use crate::files::{self, Said};

    /// What a start in the project of `file` finds.
    fn load(file: &Path) -> (Permissions, Vec<String>) {
        let mut warnings = Vec::new();
        let text = fs::read_to_string(file).unwrap_or_default();
        let said = files::read(File::Project, &text, &mut warnings);
        let said = said.unwrap_or_else(|why| {
            warnings.push(why);
            Said::default()
        });
        (Permissions::new(file.to_path_buf(), said.allowed), warnings)
    }

    #[test]
    fn a_star_stays_inside_one_command() {
        for (pattern, arg, want) in [
            ("git *", "git status", true),
            ("git *", "git log; rm -rf ~", false),
            ("git *", "git $(x)", false),
            ("git *", "git a\nb", false),
            ("cargo * -p *x", "cargo test -p axx", true),
            ("cargo * -p *x", "cargo test -p axy", false),
            ("a\\*b", "a*b", true),
            ("a\\*b", "axb", false),
            ("*", "ls | wc", false),
            // A pattern may name what a star never takes.
            ("* | wc", "ls | wc", true),
            ("make", "make x", false),
            ("", "", true),
            ("", "x", false),
        ] {
            let got = matches(&parse(pattern).unwrap(), arg, &STOP);
            assert_eq!(got, want, "{pattern:?} {arg:?}");
        }
    }

    #[test]
    fn a_deny_finds_its_command_anywhere_in_the_line() {
        let rules = Rules::from([("shell".to_owned(), vec!["git push*".to_owned()])]);
        for (subject, want) in [
            ("git push", true),
            ("git push origin main; ls", true),
            ("cd a && git push", true),
            ("ls\ngit push", true),
            ("echo $(git push)", true),
            ("git pull", false),
            ("", false),
        ] {
            assert_eq!(forbids(&rules, "shell", subject), want, "{subject:?}");
            assert!(!forbids(&rules, "fetch_url", subject));
        }
    }

    #[test]
    fn an_always_covers_that_call_only_and_is_there_at_the_next_start() {
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join("project.lua");
        let (first, _) = load(&file);
        // A second lazyrig in the same project.
        let (second, _) = load(&file);
        let odd = "echo '\\*' \"]]\" \t\r\u{1}2 -- é\nls *";
        first.remember("shell", odd).unwrap();
        second.remember("shell", "make build").unwrap();
        second.remember("read_file", "./.env").unwrap();
        second.remember("shell", "make build").unwrap();

        let (next, warnings) = load(&file);
        assert!(warnings.is_empty(), "{warnings:?}");
        for (tool, arg, want) in [
            ("shell", odd, true),
            ("shell", "make build", true),
            ("shell", "make build x", false),
            ("read_file", "./.env", true),
            ("edit_file", "./.env", false),
        ] {
            assert_eq!(next.allow(tool, arg), want, "{tool} {arg:?}");
        }
        assert_eq!(next.known.read().saved["shell"].len(), 2);
    }

    #[test]
    fn a_file_with_a_mistake_is_never_overwritten() {
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join("project.lua");
        for (text, good_line_counts) in [
            ("permissions.allow = { shell = { 'ls *' }", false),
            ("return { shell = { 'ls *' } }", false),
            ("permissions.allow = { shell = { 'ls *', 7 } }", true),
            ("permissions.allow = { shell = { 'ls *', 'a\\\\b' } }", true),
            ("permissions.allow = { shell = { 'ls *' }, 'x' }", true),
            (
                "permissions = { allow = { shell = { 'ls *' } }, deny = {} }",
                true,
            ),
            (
                "permissions.allow = { shell = { 'ls *' } } limits.max_steps = 5",
                true,
            ),
        ] {
            fs::write(&file, text).unwrap();
            let (permissions, warnings) = load(&file);
            let [warning] = &warnings[..] else {
                panic!("{text}: {warnings:?}");
            };
            assert!(warning.starts_with("project.lua:"), "{warning}");
            assert_eq!(warning.lines().count(), 1, "{warning}");
            assert_eq!(permissions.allow("shell", "ls x"), good_line_counts);

            permissions.remember("shell", "make").unwrap_err();
            assert!(permissions.allow("shell", "make"), "not for this run");
            assert_eq!(fs::read_to_string(&file).unwrap(), text);

            // The user mends the file by taking the line out. The next save works and forgets nothing.
            fs::write(&file, "").unwrap();
            permissions.remember("shell", "true").unwrap();
            for (arg, want) in [("make", true), ("true", true), ("ls x", false)] {
                assert_eq!(permissions.allow("shell", arg), want, "{text}: {arg}");
            }
        }
    }
}
