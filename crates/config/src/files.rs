//! The four files that hold settings: who writes each one, what may be in it, and which one wins.

use std::{
    fmt, io,
    path::{Path, PathBuf},
};

use lazyrig_core::{mcp::McpServer, provider::ProviderRecord};
use lazyrig_disk::paths::{self, Project};
use mlua::{Error, Value};

use crate::{
    INIT_FILE, PLUGINS_FILE,
    eval::{self, Globals, Power},
    permissions::{self, Policy, Rules},
    sections::{self, shown, text},
    settings::{self, Kind, SETTINGS, Setting, SettingValue, Values},
};

/// The form of the files that lazyrig writes. They name it in `format`.
pub(crate) const FORMAT: i64 = 1;
/// What a project can set for itself.
const OF_A_PROJECT: [&str; 2] = ["defaults.model", "defaults.effort"];

/// A file, in the order they are read: a later one wins.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum File {
    /// Every setting that is not at its default. lazyrig writes it.
    Lazyrig,
    /// The providers and the MCP servers. lazyrig writes it.
    Plugins,
    /// The user's own, with logic.
    Init,
    /// What counts for one project only. lazyrig writes it.
    Project,
    /// A `lazyrig.lua` from somewhere else, such as the web. It is read once and is never a layer.
    Import,
}

/// Who set a value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Source {
    Default,
    /// `lazyrig.lua`.
    File,
    /// `init.lua`, with the line when lua knows it.
    Init {
        line: Option<u32>,
    },
    Project,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("default"),
            Self::File => f.write_str(File::Lazyrig.name()),
            Self::Init { line: None } => f.write_str(INIT_FILE),
            Self::Init { line: Some(line) } => write!(f, "{INIT_FILE}:{line}"),
            Self::Project => f.write_str(File::Project.name()),
        }
    }
}

impl File {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Lazyrig => "lazyrig.lua",
            Self::Plugins => PLUGINS_FILE,
            Self::Init => INIT_FILE,
            Self::Project => "project.lua",
            Self::Import => "imported file",
        }
    }

    /// Where it is. `None` for the one of a project when there is no project.
    pub(crate) fn path(self, home: &Path, project: Option<&Project>) -> Option<PathBuf> {
        match self {
            Self::Project => Some(project?.data().join(self.name())),
            _ => Some(self.in_config(home)),
        }
    }

    /// Where it is, for one that counts in every project.
    pub(crate) fn in_config(self, home: &Path) -> PathBuf {
        paths::config_dir(home).join(self.name())
    }

    fn power(self) -> Power {
        match self {
            Self::Init => Power::Logic,
            _ => Power::Data,
        }
    }

    /// Who set a value that stands in this file, at `line`.
    fn source(self, line: Option<u32>) -> Source {
        match self {
            Self::Init => Source::Init { line },
            Self::Project => Source::Project,
            Self::Lazyrig | Self::Plugins | Self::Import => Source::File,
        }
    }

    fn has_settings(self) -> bool {
        self != Self::Plugins
    }

    // Providers and servers name addresses and programs, so they stand only where no import reaches.
    fn has_servers(self) -> bool {
        matches!(self, Self::Plugins | Self::Project)
    }

    /// The tables that are there before the file runs.
    fn groups(self) -> Vec<&'static str> {
        let settings = settings::groups().filter(|_| self.has_settings());
        settings
            .chain((self == Self::Plugins).then_some("providers"))
            .chain(matches!(self, Self::Init | Self::Project).then_some("permissions"))
            .collect()
    }

    /// Whether `name` means something at the top of the file.
    fn takes(self, name: &str) -> bool {
        match name {
            "format" => self.power() == Power::Data,
            "mcps" => self.has_servers(),
            _ => self.groups().contains(&name),
        }
    }
}

/// What one file says, checked.
#[derive(Clone, PartialEq, Debug, Default)]
pub(crate) struct Said {
    /// Places in [`SETTINGS`] with their values.
    pub settings: Vec<(usize, SettingValue, Source)>,
    pub providers: Vec<ProviderRecord>,
    pub servers: Vec<McpServer>,
    /// The calls that the user allowed for good in this project.
    pub allowed: Rules,
    /// The user's own rules.
    pub policy: Policy,
}

impl Said {
    /// Puts `value` in place of the one at `place` in [`SETTINGS`].
    pub(crate) fn set(&mut self, place: usize, value: SettingValue) {
        self.settings.retain(|(known, ..)| *known != place);
        self.settings.push((place, value, Source::File));
        self.settings.sort_unstable_by_key(|(place, ..)| *place);
    }
}

/// What to tell the user about a file that the OS does not give.
pub(crate) fn unreadable(file: File, err: &io::Error) -> String {
    format!("{}: cannot be read: {}", file.name(), err.kind())
}

/// Runs `text` as `file`. The error is one line: then nothing in the file counts, because half a file is worse
/// than none. A bad entry alone is skipped with one warning.
pub(crate) fn read(file: File, text: &str, warnings: &mut Vec<String>) -> Result<Said, String> {
    let (name, power) = (file.name(), file.power());
    eval::run(name, text, power, &file.groups(), |globals| {
        said(file, globals, warnings)
    })
}

/// Checks what `file` set.
fn said(file: File, globals: &Globals, warnings: &mut Vec<String>) -> mlua::Result<Said> {
    if file.power() == Power::Data {
        check_format(&globals.get("format")?)?;
    }
    let mut warn = |text: String| warnings.push(format!("{}: {text}", file.name()));
    for name in globals.names()? {
        let is_known = text(&name).is_ok_and(|name| file.takes(&name));
        // A function is a helper of the file.
        if !is_known && !is_helper(globals, &name)? {
            warn(format!("{}: unknown key", shown(&name)));
        }
    }

    let mut said = Said::default();
    if file == File::Plugins {
        said.providers = sections::providers(globals.get("providers")?, &mut warn)?;
    }
    if file.has_servers() {
        said.servers = sections::servers(globals.get("mcps")?, &mut warn)?;
    }
    match file {
        File::Project => {
            said.allowed = permissions::read(globals.get("permissions")?, false, &mut warn)?.allow;
        }
        File::Init => {
            let mut problem = None;
            let mut note = |text| _ = problem.get_or_insert(text);
            said.policy = permissions::read(globals.get("permissions")?, true, &mut note)?;
            // A lost rule can be a deny, so nothing in the file counts then.
            if let Some(problem) = problem {
                return Err(Error::runtime(problem));
            }
        }
        _ => {}
    }
    if file.has_settings() {
        said.settings = read_settings(file, globals, warnings)?;
    }
    Ok(said)
}

fn is_helper(globals: &Globals, name: &Value) -> mlua::Result<bool> {
    match text(name) {
        Ok(name) => Ok(globals.get(&name)?.is_function()),
        Err(_) => Ok(false),
    }
}

/// A file of a newer lazyrig can mean something else, so none of it counts.
fn check_format(format: &Value) -> mlua::Result<()> {
    match format {
        Value::Nil | Value::Integer(FORMAT) => Ok(()),
        _ => Err(Error::runtime(format!(
            "format: this lazyrig reads format {FORMAT} only"
        ))),
    }
}

fn read_settings(
    file: File,
    globals: &Globals,
    warnings: &mut Vec<String>,
) -> mlua::Result<Vec<(usize, SettingValue, Source)>> {
    let (mut found, mut problems) = (Vec::new(), Vec::new());
    for group in settings::groups() {
        let table = match globals.get(group)? {
            Value::Nil => continue,
            Value::Table(table) => table,
            other => {
                let why = format!("{group}: expected a table, got {}", other.type_name());
                problems.push((None, why));
                continue;
            }
        };
        for pair in table.pairs::<Value, Value>() {
            let (name, value) = pair?;
            let key = format!("{group}.{}", shown(&name));
            let line = globals.line(&key);
            match check(file, &key, &value) {
                Ok((place, value)) => found.push((place, value, file.source(line))),
                Err(why) => problems.push((line, format!("{key}: {why}"))),
            }
        }
    }
    // Lua gives a table in no fixed order.
    found.sort_unstable_by_key(|(place, ..)| *place);
    problems.sort_unstable();
    warnings.extend(problems.into_iter().map(|(line, why)| match line {
        Some(line) => format!("{}:{line}: {why}", file.name()),
        None => format!("{}: {why}", file.name()),
    }));
    Ok(found)
}

/// The place of `key` and its checked value, or why `file` cannot set it.
fn check(file: File, key: &str, value: &Value) -> Result<(usize, SettingValue), String> {
    let place = settings::place(key).ok_or("unknown key")?;
    if file == File::Project && !OF_A_PROJECT.contains(&key) {
        return Err("cannot be set for one project".to_owned());
    }
    Ok((place, SETTINGS[place].kind.read(value)?))
}

/// What all files say together.
#[derive(Default)]
pub(crate) struct Layers {
    pub values: Values,
    /// Sorted by name.
    pub providers: Vec<ProviderRecord>,
    pub servers: Vec<McpServer>,
    pub allowed: Rules,
    pub policy: Policy,
}

impl Layers {
    /// Puts the files on each other, the last one on top. A model that names no declared provider is a bad value
    /// too, and only here is every provider known.
    pub(crate) fn of(files: Vec<Said>, warnings: &mut Vec<String>) -> Self {
        let mut layers = Self::default();
        let mut settings = Vec::new();
        for said in files {
            put(&mut layers.providers, said.providers, |a, b| {
                a.name == b.name
            });
            put(&mut layers.servers, said.servers, |a, b| a.name == b.name);
            settings.extend(said.settings);
            layers.allowed.extend(said.allowed);
            // Only `init.lua` has one.
            if said.policy != Policy::default() {
                layers.policy = said.policy;
            }
        }
        let by_name = |a: &ProviderRecord, b: &ProviderRecord| a.name.as_str().cmp(b.name.as_str());
        layers.providers.sort_unstable_by(by_name);

        for (place, value, source) in settings {
            let Setting { key, kind, .. } = SETTINGS[place];
            if let (Kind::Model, SettingValue::Text(model)) = (kind, &value)
                && sections::model(model, &layers.providers).is_err()
            {
                warnings.push(format!("{source}: {key}: names no declared provider"));
                continue;
            }
            layers.values.set(place, value, source);
        }
        layers
    }
}

/// Adds each of `new`, in the place of the same one when there is one.
fn put<T>(known: &mut Vec<T>, new: Vec<T>, is_same: impl Fn(&T, &T) -> bool) {
    for new in new {
        match known.iter_mut().find(|known| is_same(known, &new)) {
            Some(known) => *known = new,
            None => known.push(new),
        }
    }
}
