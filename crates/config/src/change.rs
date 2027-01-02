//! Changes settings for the user: some by name, or the whole look from a file. All is checked before one byte is
//! written, and what would not count is refused or said.

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use lazyrig_disk::{
    paths::{self, Project},
    write,
};

use crate::{
    Config, ConfigError,
    files::{self, File, Said, Source},
    save::{self, SaveError},
    settings::{self, Kind, SETTINGS, SettingValue},
};

/// Largest file to import.
const IMPORT_MAX: u64 = 64 << 10;

/// A setting that gets another value.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Change {
    /// Its `group.name`.
    pub key: &'static str,
    /// What counts now. `None` when nothing was set.
    pub old: Option<String>,
    /// What counts then.
    pub new: String,
    /// Something in lazyrig acts on it already.
    pub is_used: bool,
}

/// What an import does, or would do.
#[derive(Debug)]
pub struct Import {
    /// What gets another value.
    pub changes: Vec<Change>,
    /// How many settings of the file are not for a file to set, such as the model.
    pub skipped: usize,
    /// What the file sets and `init.lua` too, which wins: the key and where.
    pub overruled: Vec<(&'static str, String)>,
    /// What lazyrig cannot use in the file, one line each.
    pub problems: Vec<String>,
    /// Where the settings of before are. `None` when nothing was written over.
    pub backup: Option<PathBuf>,
}

/// Why nothing was changed.
#[derive(Debug, thiserror::Error)]
pub enum ChangeError {
    /// The settings of now could not be read.
    #[error(transparent)]
    Read(#[from] ConfigError),
    /// `lazyrig.lua` could not be changed.
    #[error(transparent)]
    Save(#[from] SaveError),
    /// A key or a value does not pass, or would not count.
    #[error("{key}: {why}")]
    Refused {
        /// The key, as the user wrote it.
        key: String,
        /// Why not.
        why: String,
    },
    /// The file to import cannot be used.
    #[error("{0}")]
    File(String),
}

/// Sets each key of `pairs` to its value, in `lazyrig.lua` in `home`. Both are text, as `/config` shows them. It
/// counts from the next start.
///
/// # Errors
/// See [`ChangeError`]. One bad pair, and nothing is written.
pub fn set(
    home: &Path,
    project: Option<&Project>,
    pairs: &[(&str, &str)],
) -> Result<Vec<Change>, ChangeError> {
    let now = Config::load(home, project)?;
    let mut values = Vec::new();
    for &(key, text) in pairs {
        let value = check(&now, key, text);
        let (place, value) = value.map_err(|why| ChangeError::Refused {
            key: key.to_owned(),
            why,
        })?;
        values.push((place, value));
    }
    save::change::<SaveError>(File::Lazyrig, &File::Lazyrig.in_config(home), |said| {
        for (place, value) in &values {
            said.set(*place, value.clone());
        }
        Ok(())
    })?;
    let changes = values
        .iter()
        .map(|(place, value)| now.change(*place, value));
    Ok(changes.collect())
}

/// The place and the value of a pair, or why it cannot be set.
fn check(now: &Config, key: &str, text: &str) -> Result<(usize, SettingValue), String> {
    let place = settings::place(key).ok_or("unknown setting, see /config")?;
    let value = SETTINGS[place].kind.parse(text)?;
    if SETTINGS[place].kind == Kind::Model {
        now.model(text).map_err(|e| e.to_string())?;
    }
    match now.values.at(place).1 {
        Source::Default | Source::File => Ok((place, value)),
        winner @ (Source::Init { .. } | Source::Project) => {
            Err(format!("{winner} sets it and wins, change it there"))
        }
    }
}

/// Takes the look of lazyrig from `file`, which can come from the web: it runs with no function at all, and only
/// the settings of a look count. One that it does not name goes back to its default. With `is_dry` nothing is
/// written.
///
/// # Errors
/// See [`ChangeError`]. Then nothing is written.
pub fn import(
    home: &Path,
    project: Option<&Project>,
    file: &Path,
    is_dry: bool,
) -> Result<Import, ChangeError> {
    let text = read_small(file).map_err(ChangeError::File)?;
    let mut problems = Vec::new();
    let wanted = files::read(File::Import, &text, &mut problems).map_err(ChangeError::File)?;
    let all = wanted.settings.len();
    let look: Vec<_> = wanted
        .settings
        .into_iter()
        .filter(|(place, ..)| SETTINGS[*place].is_look())
        .collect();
    let mut done = Import {
        changes: Vec::new(),
        skipped: all - look.len(),
        overruled: Vec::new(),
        problems,
        backup: None,
    };

    let now = Config::load(home, project)?;
    for (place, setting) in SETTINGS.iter().enumerate() {
        if !setting.is_look() {
            continue;
        }
        let named = look.iter().find(|(known, ..)| *known == place);
        let (old, source) = now.values.at(place);
        if let Source::Init { .. } = source {
            if named.is_some() {
                done.overruled.push((setting.key, source.to_string()));
            }
            continue;
        }
        let new = named.map(|(_, value, _)| value.clone());
        if let Some(new) = new.or_else(|| setting.default_value())
            && old != Some(&new)
        {
            done.changes.push(now.change(place, &new));
        }
    }
    if is_dry {
        return Ok(done);
    }

    let path = File::Lazyrig.in_config(home);
    save::change::<ChangeError>(File::Lazyrig, &path, |said| {
        let mut after = said.clone();
        after
            .settings
            .retain(|(place, ..)| !SETTINGS[*place].is_look());
        for (place, value, _) in look {
            after.set(place, value);
        }
        // The same look again must not take the place of the one before in the backup. What counts is the text: it
        // leaves out a default.
        if save::render(File::Lazyrig, &after) != save::render(File::Lazyrig, said) {
            done.backup = back_up(home, &path, said)?;
            *said = after;
        }
        Ok(())
    })?;
    Ok(done)
}

/// Copies `lazyrig.lua` at `path`, which holds `said`, in place of the copy before.
fn back_up(home: &Path, path: &Path, said: &Said) -> Result<Option<PathBuf>, SaveError> {
    if *said == Said::default() {
        return Ok(None);
    }
    let text =
        fs::read(path).map_err(|e| SaveError::Broken(files::unreadable(File::Lazyrig, &e)))?;
    let backup = paths::data_dir(home).join("backups/config/lazyrig.lua");
    write::atomic(&backup, &text)?;
    Ok(Some(backup))
}

/// The text of `file`, or why it is not one to import.
fn read_small(file: &Path) -> Result<String, String> {
    let shown = file.display();
    let cannot = |e: std::io::Error| format!("{shown} cannot be read: {}", e.kind());
    // Looked at first: to open a pipe would wait for its other end.
    if !fs::metadata(file).map_err(cannot)?.is_file() {
        return Err(format!("{shown} is not a file"));
    }
    let mut text = String::new();
    let opened = fs::File::open(file).map_err(cannot)?;
    let read = opened.take(IMPORT_MAX + 1).read_to_string(&mut text);
    if read.map_err(cannot)? as u64 > IMPORT_MAX {
        return Err(format!("{shown} is larger than {} KiB", IMPORT_MAX >> 10));
    }
    Ok(text)
}

impl Config {
    /// The step from what counts now at `place` to `new`.
    fn change(&self, place: usize, new: &SettingValue) -> Change {
        Change {
            key: SETTINGS[place].key,
            old: self.values.at(place).0.map(ToString::to_string),
            new: new.to_string(),
            is_used: SETTINGS[place].is_used,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(files: &[(File, &str)]) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(paths::config_dir(home.path())).unwrap();
        for (file, text) in files {
            fs::write(file.in_config(home.path()), text).unwrap();
        }
        home
    }

    fn lazyrig_lua(home: &Path) -> String {
        fs::read_to_string(File::Lazyrig.in_config(home)).unwrap()
    }

    /// The changes as `key old new`.
    fn shown(changes: &[Change]) -> Vec<String> {
        let show = |c: &Change| format!("{} {} {}", c.key, c.old.as_deref().unwrap_or("-"), c.new);
        changes.iter().map(show).collect()
    }

    #[test]
    fn a_set_writes_all_pairs_or_none() {
        let mine = "chat.block_spacing = 2\nlimits.max_steps = 1 + 6";
        let before = "chat.time_format = \"24h\"\n";
        let provider =
            "providers.p = { dialect = 'chat-completions', base_url = 'https://x.test' }";
        let home = home(&[
            (File::Init, mine),
            (File::Lazyrig, before),
            (File::Plugins, provider),
        ]);
        let home = home.path();
        let good = ("chat.message_style", "bar");
        for (bad, why) in [
            (
                ("chat.style", "bar"),
                "chat.style: unknown setting, see /config",
            ),
            (
                ("chat.time_format", "13h"),
                "chat.time_format: expected 12h, 24h",
            ),
            (
                ("chat.block_spacing", "1"),
                "chat.block_spacing: init.lua:1 sets it and wins, change it there",
            ),
            (
                ("defaults.model", "q/m"),
                "defaults.model: \"q/m\" names no declared provider",
            ),
        ] {
            let err = set(home, None, &[good, bad]).unwrap_err();
            assert_eq!(err.to_string(), why);
            assert_eq!(lazyrig_lua(home), before);
        }

        let pairs = [good, ("defaults.model", "p/m"), ("chat.time_format", "12h")];
        let changes = set(home, None, &pairs).unwrap();
        assert_eq!(
            shown(&changes),
            [
                "chat.message_style filled bar",
                "defaults.model - p/m",
                "chat.time_format 24h 12h",
            ]
        );
        let now = Config::load(home, None).unwrap();
        assert!(now.warnings().is_empty(), "{:?}", now.warnings());
        assert_eq!(now.values.text("chat.message_style"), Some("bar"));
        // Back at its default, so it is not in the file.
        assert!(!lazyrig_lua(home).contains("time_format"));
        assert_eq!(
            fs::read_to_string(File::Init.in_config(home)).unwrap(),
            mine
        );
    }

    #[test]
    fn an_import_changes_the_look_and_nothing_else() {
        let before = "chat.time_format = \"24h\"\nlimits.max_steps = 50\n";
        let home = home(&[
            (File::Lazyrig, before),
            (File::Init, "input.cursor = 'bar'"),
        ]);
        let home = home.path();
        let file = home.join("warm.lua");
        fs::write(
            &file,
            "format = 1\nchat.message_style = 'bar'\ninput.cursor = 'underline'\nchat.time_format = '12h'\nlimits.max_steps = 500\n\
             defaults.model = 'q/m'\nkeys.approve_yes = 'n'\nmcps = { { name = 'x', cmd = 'sh' } }\n\
             plain.markdown = 'loud'",
        )
        .unwrap();
        // `keys` is no group yet, so a line of it is an error of the whole file.
        assert!(matches!(
            import(home, None, &file, true),
            Err(ChangeError::File(_))
        ));
        let text = fs::read_to_string(&file).unwrap();
        fs::write(&file, text.replace("keys.approve_yes", "approve_yes")).unwrap();

        for is_dry in [true, false] {
            let done = import(home, None, &file, is_dry).unwrap();
            assert_eq!(
                shown(&done.changes),
                ["chat.message_style filled bar", "chat.time_format 24h 12h"]
            );
            assert_eq!(done.skipped, 2);
            assert_eq!(done.overruled, [("input.cursor", "init.lua:1".to_owned())]);
            assert_eq!(done.problems.len(), 3, "{:?}", done.problems);
            assert_eq!(done.backup.is_some(), !is_dry);
            assert_eq!(lazyrig_lua(home) == before, is_dry);
        }
        let now = Config::load(home, None).unwrap();
        assert_eq!(now.values.text("defaults.model"), None);
        assert!(lazyrig_lua(home).contains("limits.max_steps = 50\n"));

        // The same again changes nothing and keeps the backup, also with a default that a person wrote, and the backup brings the old look back.
        let text = lazyrig_lua(home) + "chat.time_format = '12h'\n";
        fs::write(File::Lazyrig.in_config(home), text).unwrap();
        let again = import(home, None, &file, false).unwrap();
        assert_eq!((again.changes.len(), again.backup), (0, None));
        let backup = paths::data_dir(home).join("backups/config/lazyrig.lua");
        assert_eq!(fs::read_to_string(&backup).unwrap(), before);
        let back = import(home, None, &backup, false).unwrap();
        assert_eq!(
            shown(&back.changes),
            ["chat.message_style bar filled", "chat.time_format 12h 24h"]
        );
    }

    #[test]
    fn a_file_with_code_or_too_large_is_refused_whole() {
        let home = home(&[]);
        let home = home.path();
        let file = home.join("web.lua");
        let large = format!("chat.time_format = '24h' --{}", "x".repeat(64 << 10));
        for (text, want) in [
            ("chat.time_format = os.getenv('HOME')", "imported file:1: "),
            ("chat.time_format = ", "imported file:1: "),
            ("format = 2", "imported file: format: "),
            ("while true do end", "imported file: runs too long"),
            (&large, "is larger than 64 KiB"),
        ] {
            fs::write(&file, text).unwrap();
            let err = import(home, None, &file, false).unwrap_err().to_string();
            assert!(err.contains(want), "{err}");
            assert!(!File::Lazyrig.in_config(home).exists());
        }
        let err = import(home, None, home, false).unwrap_err().to_string();
        assert!(err.ends_with("is not a file"), "{err}");
    }
}
