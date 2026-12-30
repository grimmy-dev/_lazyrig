//! What the user allowed for good in one project: a lua file that each "always" adds one line to.

use std::{
    collections::BTreeMap,
    fmt::Write,
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use lazyrig_core::event::ALWAYS_MAX;
use lazyrig_disk::write;
use lazyrig_ports::NotSaved;
use mlua::{Error, Value};
use parking_lot::RwLock;

use crate::{add::lua_string, eval, sections::shown};

/// The file, also the name in its warnings.
const FILE: &str = "permissions.lua";
/// Most patterns of one tool.
const PATTERNS_MAX: usize = 256;
/// What a `*` never stands for. They join, nest or redirect commands, so `git *` must not allow `git log; rm x`.
const STOP: [char; 10] = [';', '&', '|', '`', '$', '(', ')', '<', '>', '\n'];
/// How often a save tries to get its turn, and the pause between two tries: 1 s in all.
const LOCK_TRIES: u32 = 50;
const LOCK_PAUSE: Duration = Duration::from_millis(20);
const HEADER: &str = "\
-- What runs in this project without a question. lazyrig adds a line when you answer \"always\".
-- Edit it freely, but other comments are lost at the next one. A * stands for any text without
-- ; & | ` $ ( ) < > or a line break. Write \\\\* for a real star.
";

/// The patterns of each tool, as the file has them.
type Rules = BTreeMap<String, Vec<String>>;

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
    /// Reads the file under `data`, the project's data folder. A broken one allows nothing.
    pub(crate) fn load(data: &Path, warnings: &mut Vec<String>) -> Self {
        let file = data.join("lua").join(FILE);
        let saved = read(&file, warnings).unwrap_or_else(|why| {
            warnings.push(why);
            Rules::new()
        });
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
                Err(NotSaved(why.into()))
            }
        }
    }

    /// Adds `arg` to the file as it is on disk now, so an edit or another lazyrig loses nothing.
    fn save(&self, tool: &str, arg: &str) -> Result<Rules, String> {
        let failed = |e: io::Error| format!("{FILE}: {}", e.kind());
        let dir = self.file.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir).map_err(failed)?;
        // One writer at a time, across processes. Freed when this function returns.
        let turn = File::open(dir).map_err(failed)?;
        wait_for(&turn).map_err(failed)?;

        let mut problems = Vec::new();
        let mut rules = read(&self.file, &mut problems)?;
        // A rewrite would drop what could not be read.
        if let Some(problem) = problems.pop() {
            return Err(format!("fix this first: {problem}"));
        }
        if covers(&rules, tool, arg) {
            return Ok(rules);
        }
        let patterns = rules.entry(tool.to_owned()).or_default();
        if patterns.len() >= PATTERNS_MAX {
            return Err(format!("{FILE}: {tool} has {PATTERNS_MAX} lines already"));
        }
        patterns.push(escape(arg));
        write::atomic(&self.file, render(&rules).as_bytes()).map_err(|e| e.to_string())?;
        Ok(rules)
    }
}

/// Locks `turn`. Another lazyrig holds it for one small write, so a long wait means that it hangs.
fn wait_for(turn: &File) -> io::Result<()> {
    for _ in 0..LOCK_TRIES {
        match turn.try_lock() {
            Err(TryLockError::WouldBlock) => thread::sleep(LOCK_PAUSE),
            Err(TryLockError::Error(e)) => return Err(e),
            Ok(()) => return Ok(()),
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

fn covers(rules: &Rules, tool: &str, arg: &str) -> bool {
    let mut patterns = rules.get(tool).into_iter().flatten();
    patterns.any(|pattern| parse(pattern).is_ok_and(|glob| matches(&glob, arg)))
}

/// The rules in `file`. No file is no rules. A bad entry is left out with a warning that never quotes it.
fn read(file: &Path, warnings: &mut Vec<String>) -> Result<Rules, String> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Rules::new()),
        Err(e) => return Err(format!("{FILE}: {}", e.kind())),
    };
    eval::returned(FILE, &text, |value| {
        let Value::Table(tools) = value else {
            return Err(Error::runtime("does not return a table"));
        };
        let mut rules = Rules::new();
        for entry in tools.pairs() {
            let (key, list): (Value, Value) = entry?;
            let (Value::String(tool), Value::Table(list)) = (&key, list) else {
                warnings.push(format!(
                    "{FILE}: expected `tool = {{ \"pattern\", ... }}` in each entry"
                ));
                continue;
            };
            let tool = tool.to_str()?.to_owned();
            let mut patterns = Vec::new();
            for entry in list.pairs() {
                let (_, value): (Value, Value) = entry?;
                let Value::String(pattern) = value else {
                    warnings.push(format!("{FILE}: {}: expected only strings", shown(&key)));
                    continue;
                };
                let pattern = pattern.to_str()?.to_owned();
                match parse(&pattern) {
                    Err(why) => warnings.push(format!("{FILE}: {}: {why}", shown(&key))),
                    Ok(_) if patterns.len() == PATTERNS_MAX => {
                        warnings.push(format!(
                            "{FILE}: {}: only {PATTERNS_MAX} lines count",
                            shown(&key)
                        ));
                        break;
                    }
                    Ok(_) => patterns.push(pattern),
                }
            }
            rules.insert(tool, patterns);
        }
        Ok(rules)
    })
}

/// The whole file for `rules`.
fn render(rules: &Rules) -> String {
    let mut text = format!("{HEADER}return {{\n");
    for (tool, patterns) in rules {
        let _ = writeln!(text, "  [{}] = {{", lua_string(tool));
        for pattern in patterns {
            let _ = writeln!(text, "    {},", lua_string(pattern));
        }
        text.push_str("  },\n");
    }
    text.push_str("}\n");
    text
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

/// Whether `glob` covers all of `arg`.
fn matches(glob: &[Tok], arg: &str) -> bool {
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
                Some((after, end)) if arg.get(end).is_some_and(|c| !STOP.contains(c)) => {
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
    use super::*;

    fn load(data: &Path) -> (Permissions, Vec<String>) {
        let mut warnings = Vec::new();
        let permissions = Permissions::load(data, &mut warnings);
        (permissions, warnings)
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
            let got = matches(&parse(pattern).unwrap(), arg);
            assert_eq!(got, want, "{pattern:?} {arg:?}");
        }
    }

    #[test]
    fn an_always_covers_that_call_only_and_is_there_at_the_next_start() {
        let data = tempfile::tempdir().unwrap();
        let (first, _) = load(data.path());
        // A second lazyrig in the same project.
        let (second, _) = load(data.path());
        let odd = "echo '\\*' \"]]\" \t\r\u{1}2 -- é\nls *";
        first.remember("shell", odd).unwrap();
        second.remember("shell", "make build").unwrap();
        second.remember("read_file", "./.env").unwrap();
        second.remember("shell", "make build").unwrap();

        let (next, warnings) = load(data.path());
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
        let file = data.path().join("lua").join(FILE);
        fs::create_dir(file.parent().unwrap()).unwrap();
        for (text, good_line_counts) in [
            ("return { shell = { 'ls *' }", false),
            ("shell = { 'ls *' }", false),
            ("return { shell = { 'ls *', 7 } }", true),
            ("return { shell = { 'ls *', 'a\\\\b' } }", true),
            ("return { shell = { 'ls *' }, 'x' }", true),
            ("return { shell = { 'ls *' }, ['a\\nb'] = { 7 } }", true),
        ] {
            fs::write(&file, text).unwrap();
            let (permissions, warnings) = load(data.path());
            let [warning] = &warnings[..] else {
                panic!("{text}: {warnings:?}");
            };
            assert!(warning.starts_with(FILE), "{warning}");
            assert_eq!(warning.lines().count(), 1, "{warning}");
            assert_eq!(permissions.allow("shell", "ls x"), good_line_counts);

            permissions.remember("shell", "make").unwrap_err();
            assert!(permissions.allow("shell", "make"), "not for this run");
            assert_eq!(fs::read_to_string(&file).unwrap(), text);

            // The user mends the file by taking the line out. The next save works and forgets nothing.
            fs::write(&file, "return {}").unwrap();
            permissions.remember("shell", "true").unwrap();
            for (arg, want) in [("make", true), ("true", true), ("ls x", false)] {
                assert_eq!(permissions.allow("shell", arg), want, "{text}: {arg}");
            }
        }
    }
}
