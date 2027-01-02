//! Changes a file that lazyrig owns. It is read again under a lock, changed and written whole, so two lazyrigs at
//! the same moment lose nothing. What a person wrote in it stays when it is a setting, never as a comment.

use std::{fmt::Write, fs, io, path::Path};

use lazyrig_core::{mcp::McpServer, provider::ProviderRecord};
use lazyrig_disk::{lock, write};

use crate::{
    files::{self, FORMAT, File, Said},
    settings::{SETTINGS, SettingValue},
};

const HEADER: &str =
    "-- written by lazyrig, other comments are lost. Your own code goes in init.lua\n";
const ABOUT_PATTERNS: &str = "\
-- permissions.allow: what runs in this project without a question. A * stands for any text without
-- ; & | ` $ ( ) < > or a line break. Write \\\\* for a real star.
";

/// Why a file was not changed. It is as it was.
#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    /// The lock or the write failed.
    #[error(transparent)]
    Disk(#[from] lazyrig_disk::Error),
    /// The file holds something that lazyrig cannot read, and a rewrite would drop it.
    #[error("fix this first: {0}")]
    Broken(String),
    /// There is no room for one more.
    #[error("{0}")]
    Full(String),
}

/// What `file` at `path` says now. No file says nothing.
///
/// # Errors
/// [`SaveError::Broken`] when any part of it cannot be used.
pub(crate) fn read(file: File, path: &Path) -> Result<Said, SaveError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Said::default()),
        Err(e) => return Err(SaveError::Broken(files::unreadable(file, &e))),
    };
    let mut problems = Vec::new();
    let said = files::read(file, &text, &mut problems).map_err(SaveError::Broken)?;
    match problems.into_iter().next() {
        Some(problem) => Err(SaveError::Broken(problem)),
        None => Ok(said),
    }
}

/// Lets `change` work on what `file` at `path` says now, and writes the result. Gives back what it says then.
/// Blocking: it can wait for another lazyrig.
///
/// # Errors
/// [`SaveError`], or what `change` fails with. Then nothing is written.
pub(crate) fn change<E: From<SaveError>>(
    file: File,
    path: &Path,
    change: impl FnOnce(&mut Said) -> Result<(), E>,
) -> Result<Said, E> {
    // Freed when this function returns.
    let _turn = lock::folder(path.parent().unwrap_or(Path::new("."))).map_err(SaveError::from)?;
    let before = read(file, path)?;
    let mut after = before.clone();
    change(&mut after)?;
    if after != before {
        write::atomic(path, render(file, &after).as_bytes()).map_err(SaveError::from)?;
    }
    Ok(after)
}

/// The whole text of `file` for `said`.
pub(crate) fn render(file: File, said: &Said) -> String {
    let mut text = HEADER.to_owned();
    if file == File::Project {
        text.push_str(ABOUT_PATTERNS);
    }
    let _ = writeln!(text, "format = {FORMAT}");

    let mut settings: Vec<_> = said
        .settings
        .iter()
        .map(|(place, value, _)| (&SETTINGS[*place], value))
        // A default is not written, so a better one of a new version counts. In a project it stays: there it can
        // stand against another value of `lazyrig.lua`.
        .filter(|(setting, value)| {
            file == File::Project || setting.default != Some(&*value.to_string())
        })
        .map(|(setting, value)| (setting.key, value))
        .collect();
    settings.sort_unstable_by_key(|(key, _)| *key);
    if !settings.is_empty() {
        text.push('\n');
    }
    for (key, value) in settings {
        let _ = writeln!(text, "{key} = {}", literal(value));
    }

    for provider in &said.providers {
        text.push_str(&provider_block(provider));
    }
    if !said.allowed.is_empty() {
        text.push_str("\npermissions.allow = {\n");
        for (tool, patterns) in &said.allowed {
            let _ = writeln!(text, "  [{}] = {{", lua_string(tool));
            for pattern in patterns {
                let _ = writeln!(text, "    {},", lua_string(pattern));
            }
            text.push_str("  },\n");
        }
        text.push_str("}\n");
    }
    if !said.servers.is_empty() {
        text.push_str("\nmcps = {\n");
        for server in &said.servers {
            text.push_str(&server_block(server));
        }
        text.push_str("}\n");
    }
    text
}

fn provider_block(record: &ProviderRecord) -> String {
    format!(
        "\nproviders[{}] = {{\n  dialect = {},\n  base_url = {},\n}}\n",
        lua_string(record.name.as_str()),
        lua_string(record.dialect.name()),
        lua_string(&record.base_url),
    )
}

fn server_block(server: &McpServer) -> String {
    let mut text = format!(
        "  {{\n    name = {},\n    cmd = {},\n",
        lua_string(&server.name),
        lua_string(&server.cmd.join(" "))
    );
    if !server.env.is_empty() {
        text.push_str("    env = {\n");
        for (name, value) in &server.env {
            let _ = writeln!(
                text,
                "      [{}] = {},",
                lua_string(name),
                lua_string(value)
            );
        }
        text.push_str("    },\n");
    }
    if !server.secrets.is_empty() {
        let names: Vec<_> = server.secrets.iter().map(|name| lua_string(name)).collect();
        let _ = writeln!(text, "    secrets = {{ {} }},", names.join(", "));
    }
    text.push_str("  },\n");
    text
}

/// `value` as it stands in a lua file.
fn literal(value: &SettingValue) -> String {
    match value {
        SettingValue::Switch(on) => on.to_string(),
        SettingValue::Number(n) => n.to_string(),
        SettingValue::Tokens(_) | SettingValue::Time(_) | SettingValue::Text(_) => {
            lua_string(&value.to_string())
        }
    }
}

/// `text` as a lua string literal. Lua is code, so nothing in `text` may end the string.
fn lua_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '\\' | '"' => out.extend(['\\', c]),
            // Three digits, so a digit after it is not taken in.
            c if c.is_ascii_control() => {
                let _ = write!(out, "\\{:03}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    /// Writes what `text` says to a new file and gives the text of it.
    fn rewritten(file: File, text: &str) -> String {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(file.name());
        let wanted = files::read(file, text, &mut Vec::new()).unwrap();
        let wrote = change::<SaveError>(file, &path, |said| {
            *said = wanted.clone();
            Ok(())
        });
        assert_eq!(wrote.unwrap(), wanted);
        assert_eq!(read(file, &path).unwrap(), wanted, "{text}");
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_file_says_the_same_after_a_rewrite() {
        let text = rewritten(
            File::Lazyrig,
            "plain.live_status = false\nlimits.max_steps = 200\nchat.time_format = '24h'\n\
             notify.completion_bell = false\nlimits.idle_timeout = '90s'\n\
             defaults.model = 'p/a\"..x\\\\' limits.web_timeout = '5m'",
        );
        let lines: Vec<_> = text.lines().skip(1).collect();
        assert_eq!(
            lines,
            [
                "format = 1",
                "",
                "chat.time_format = \"24h\"",
                "defaults.model = \"p/a\\\"..x\\\\\"",
                "limits.idle_timeout = \"90s\"",
                "limits.max_steps = 200",
                "limits.web_timeout = \"5m\"",
                "notify.completion_bell = false",
                "plain.live_status = false",
            ]
        );
        rewritten(
            File::Plugins,
            "providers.p = { dialect = 'chat-completions', base_url = 'https://x.test/\"]]' }
             providers['my-p'] = { dialect = 'chat-completions', base_url = 'https://y.test' }
             mcps = {
               { name = 'a', cmd = 'npx -y \"x\"@1', env = { ['end'] = 'a\\nb', B = '\\\\' }, secrets = { 'T', 'U' } },
               { name = 'b', cmd = 'y' },
             }",
        );
        rewritten(
            File::Project,
            "defaults.model = 'p/b' defaults.effort = 'medium'
             permissions.allow = { shell = { 'echo \"\\\\*\" \\t\\1272 é', 'ls *' }, ['a b'] = { '' } }
             mcps = { { name = 'a', cmd = 'x' } }",
        );
    }

    #[test]
    fn a_default_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lazyrig.lua");
        fs::write(&path, "limits.max_steps = 100\nlimits.idle_timeout = '30s'").unwrap();
        change::<SaveError>(File::Lazyrig, &path, |said| {
            said.set(0, SettingValue::Text("p/a".into()));
            Ok(())
        })
        .unwrap();
        let text = fs::read_to_string(path).unwrap();
        assert!(!text.contains("max_steps"), "{text}");
        assert!(text.contains("defaults.model = \"p/a\"\n"), "{text}");
        assert!(text.contains("idle_timeout"), "{text}");
    }

    #[test]
    fn writers_at_the_same_moment_keep_each_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project.lua");
        thread::scope(|scope| {
            for n in 0..4 {
                let path = &path;
                scope.spawn(move || {
                    change::<SaveError>(File::Project, path, |said| {
                        let calls = said.allowed.entry("shell".to_owned()).or_default();
                        calls.push(format!("make {n}"));
                        Ok(())
                    })
                });
            }
        });
        assert_eq!(
            read(File::Project, &path).unwrap().allowed["shell"].len(),
            4
        );
    }
}
