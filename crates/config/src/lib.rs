//! The user's lua settings, checked and typed, what they allowed for good, and the project's instructions for the
//! model. A bad value costs one warning and that value, never the session.

mod add;
mod change;
mod eval;
mod files;
mod instructions;
mod permissions;
mod save;
mod sections;
mod settings;

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use lazyrig_core::{
    mcp::McpServer,
    provider::{Effort, EntityParams, ProviderRecord},
    time::{Budget, Timeouts},
};
use lazyrig_disk::paths::Project;
use lazyrig_ports::{Limits, NotSaved, Settings};

pub use add::{AddError, NewProvider, add_provider};
pub use change::{Change, ChangeError, Import, import, set};
use files::{File, Layers, Source};
use permissions::{Permissions, Policy, Rules, covers, forbids};
pub use save::SaveError;
use settings::Values;
pub use settings::schema;

/// The name of the user's own settings file. Lua errors name it too.
pub const INIT_FILE: &str = "init.lua";
/// The name of the file with the providers and the MCP servers.
pub const PLUGINS_FILE: &str = "plugins.lua";

/// Where the user's own settings file is in `home`. It may not exist.
#[must_use]
pub fn init_path(home: &Path) -> PathBuf {
    File::Init.in_config(home)
}

/// Where the file with the providers and the MCP servers is in `home`. It may not exist.
#[must_use]
pub fn plugins_path(home: &Path) -> PathBuf {
    File::Plugins.in_config(home)
}

/// `init.lua` could not be read.
#[derive(Debug, thiserror::Error)]
#[error("cannot read {}", .path.display())]
pub struct ConfigError {
    /// The file.
    pub path: PathBuf,
    /// The OS error.
    pub source: io::Error,
}

/// Text that names no usable model. Says what is wrong with it.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct BadModel(String);

/// What a new session runs on.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum Defaults {
    /// `defaults.model` names a declared provider.
    Ready(EntityParams),
    /// No usable model.
    #[default]
    Unset,
}

/// The settings of one run.
pub struct Config {
    providers: Arc<[ProviderRecord]>,
    defaults: Defaults,
    values: Values,
    servers: Vec<McpServer>,
    system: Arc<str>,
    /// The folders of kept facts. `None` without a project.
    memory: Option<[PathBuf; 2]>,
    /// `None` without a project.
    permissions: Option<Permissions>,
    policy: Policy,
    misses_rules: bool,
    warnings: Vec<String>,
}

impl Config {
    /// Reads the files in `home`, and the ones of `project` when there is one. A missing file says nothing, and a
    /// later one wins: `lazyrig.lua`, `init.lua`, `project.lua`. Without a project the instructions for the model
    /// and the lasting permissions are empty.
    ///
    /// # Errors
    /// [`ConfigError`] when `init.lua` exists but cannot be read as UTF-8 text.
    pub fn load(home: &Path, project: Option<&Project>) -> Result<Self, ConfigError> {
        let mut warnings = Vec::new();
        let mut texts = Vec::new();
        for file in [File::Lazyrig, File::Plugins, File::Init, File::Project] {
            let Some(path) = file.path(home, project) else {
                continue;
            };
            match fs::read_to_string(&path) {
                Ok(text) => texts.push((file, text)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(source) if file == File::Init => return Err(ConfigError { path, source }),
                // lazyrig wrote it, so the defaults can stand in for it.
                Err(e) => warnings.push(files::unreadable(file, &e)),
            }
        }
        let texts = texts.iter().map(|(file, text)| (*file, &**text));
        let (mut config, allowed) = Self::from_texts(texts, warnings);
        if let Some(project) = project {
            config.system = instructions::system(&project.dir, &mut config.warnings).into();
            config.memory = Some(project.memory());
            config.permissions = File::Project
                .path(home, Some(project))
                .map(|file| Permissions::new(file, allowed));
        }
        Ok(config)
    }

    /// Settings from the text of each file, the last one on top, and the calls that the project allows.
    fn from_texts<'a>(
        texts: impl Iterator<Item = (File, &'a str)>,
        mut warnings: Vec<String>,
    ) -> (Self, Rules) {
        let (mut said, mut misses_rules) = (Vec::new(), false);
        for (file, text) in texts {
            match files::read(file, text, &mut warnings) {
                Ok(file) => said.push(file),
                Err(warning) => {
                    misses_rules |= file == File::Init;
                    warnings.push(warning);
                }
            }
        }
        let Layers {
            values,
            providers,
            servers,
            allowed,
            policy,
        } = Layers::of(said, &mut warnings);
        let mut config = Self {
            providers: providers.into(),
            defaults: Defaults::Unset,
            values,
            servers,
            system: Arc::default(),
            memory: None,
            permissions: None,
            policy,
            misses_rules,
            warnings,
        };
        let model = config.values.text("defaults.model");
        if let Some(Ok(params)) = model.map(|model| config.model(model)) {
            config.defaults = Defaults::Ready(params);
        }
        (config, allowed)
    }

    #[cfg(test)]
    fn of(texts: &[(File, &str)]) -> Self {
        Self::from_texts(texts.iter().copied(), Vec::new()).0
    }

    /// What a new session runs on.
    #[must_use]
    pub fn defaults(&self) -> &Defaults {
        &self.defaults
    }

    /// Tokens of talk before its old turns become one line each.
    #[must_use]
    pub fn auto_compact_at(&self) -> u32 {
        self.values.tokens("limits.auto_compact_at")
    }

    /// How long each kind of work may run and stay quiet.
    #[must_use]
    pub fn timeouts(&self) -> Timeouts {
        Timeouts {
            shell: Budget {
                timeout: Some(self.values.time("limits.command_timeout")),
                idle_timeout: self.values.time("limits.idle_timeout"),
            },
            ..Timeouts::default()
        }
    }

    /// Whether the switch `key` is on, such as `plain.spacing`.
    ///
    /// # Panics
    /// When `key` is no switch.
    #[must_use]
    pub fn is_on(&self, key: &str) -> bool {
        self.values.is_on(key)
    }

    /// The word chosen for `key`, such as `input.cursor`. `None` when nothing is.
    ///
    /// # Panics
    /// When `key` holds something else than a word.
    #[must_use]
    pub fn word(&self, key: &str) -> Option<&str> {
        self.values.text(key)
    }

    /// The number set for `key`, such as `chat.diff_preview`.
    ///
    /// # Panics
    /// When `key` holds something else than a number.
    #[must_use]
    pub fn number(&self, key: &str) -> usize {
        usize::try_from(self.values.number(key)).unwrap_or(usize::MAX)
    }

    /// The time set for `key`, such as `notify.completion_bell`. `None` when it is off.
    ///
    /// # Panics
    /// When `key` holds something else than a time or off.
    #[must_use]
    pub fn time_or_off(&self, key: &str) -> Option<Duration> {
        self.values.time_or_off(key)
    }

    /// How long a web page may take.
    #[must_use]
    pub fn web_timeout(&self) -> Duration {
        self.values.time("limits.web_timeout")
    }

    /// Whether the user's own rules could not be read. One that forbids something can be among them.
    #[must_use]
    pub fn misses_rules(&self) -> bool {
        self.misses_rules
    }

    /// The tools that the user's own rules name.
    pub fn ruled_tools(&self) -> impl Iterator<Item = &str> {
        let Policy { allow, deny } = &self.policy;
        allow.keys().chain(deny.keys()).map(String::as_str)
    }

    /// The declared MCP servers.
    #[must_use]
    pub fn servers(&self) -> &[McpServer] {
        &self.servers
    }

    /// The model that `text` names, as `provider/model-id`, with the effort that the user set.
    ///
    /// # Errors
    /// [`BadModel`] when `text` has another form, or names no declared provider.
    pub fn model(&self, text: &str) -> Result<EntityParams, BadModel> {
        let mut params = sections::model(text, &self.providers).map_err(BadModel)?;
        let effort = self.values.text("defaults.effort");
        if let Some(Ok(effort)) = effort.map(str::parse::<Effort>) {
            params.generation.effort = effort;
        }
        Ok(params)
    }

    /// The settings of this run as their keys and values, with what would pass and who set it. One that nothing acts
    /// on yet is there only when somebody set it, and says so.
    #[must_use]
    pub fn rows(&self) -> Vec<(String, String)> {
        let mut rows = Vec::new();
        for (setting, value, source) in self.values.iter() {
            if !setting.is_used && source == Source::Default {
                continue;
            }
            let Some(value) = value else { continue };
            let by = match source {
                Source::Init { .. } | Source::Project => format!("  {source}"),
                // Where a value normally is.
                Source::Default | Source::File => String::new(),
            };
            let note = if setting.is_used {
                ""
            } else {
                "  not used yet"
            };
            let row = format!("{value}  ({}){by}{note}", setting.kind);
            rows.push((setting.key.to_owned(), row));
        }
        rows.extend(self.providers.iter().map(|record| {
            let value = format!("{}  {}", record.dialect, record.base_url);
            (format!("providers.{}", record.name), value)
        }));
        // Only the program: an argument can be a secret by mistake.
        let program = |server: &McpServer| {
            let key = format!("mcps {}", server.name);
            (key, server.cmd[0].to_string())
        };
        rows.extend(self.servers.iter().map(program));
        rows
    }

    /// What was wrong in the files, one line each. Names keys, never values.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }
}

impl Settings for Config {
    fn providers(&self) -> Arc<[ProviderRecord]> {
        Arc::clone(&self.providers)
    }

    fn system(&self) -> Arc<str> {
        // Read each time, so a fact counts from the turn after its save.
        let memory = self.memory.as_ref().and_then(instructions::memory);
        match memory {
            Some(memory) => format!("{}{memory}", self.system).into(),
            None => Arc::clone(&self.system),
        }
    }

    fn limits(&self) -> Limits {
        Limits {
            steps: self.number("limits.max_steps"),
            subagents: self.number("limits.max_subagents"),
        }
    }

    fn is_denied(&self, tool: &str, subject: &str) -> bool {
        forbids(&self.policy.deny, tool, subject)
    }

    fn is_allowed(&self, tool: &str, arg: &str) -> bool {
        let permissions = self.permissions.as_ref();
        covers(&self.policy.allow, tool, arg)
            || permissions.is_some_and(|permissions| permissions.allow(tool, arg))
    }

    fn remember(&self, tool: &str, arg: &str) -> Result<(), NotSaved> {
        match &self.permissions {
            Some(permissions) => permissions.remember(tool, arg),
            None => Err(NotSaved("there is no project".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "providers.p = { dialect = 'chat-completions', base_url = 'https://x.test' }\n";

    fn plugins(text: &str) -> Config {
        Config::of(&[(File::Plugins, text)])
    }

    /// The row of `key`, as `/config` shows it.
    fn row(config: &Config, key: &str) -> Option<String> {
        let mut rows = config.rows().into_iter();
        rows.find(|(known, _)| known == key).map(|(_, value)| value)
    }

    #[test]
    fn a_later_file_wins_and_each_value_says_where_it_is_from() {
        let config = Config::of(&[
            (
                File::Lazyrig,
                "format = 1\ndefaults.effort = 'low'\nlimits.auto_compact_at = '60K'\nlimits.idle_timeout = '30s'\n\
                 chat.time_format = '24h'",
            ),
            (File::Plugins, P),
            (
                File::Init,
                "if true then\n  limits.auto_compact_at = '70K'\nend\ndefaults.model = 'p/a'",
            ),
            (
                File::Project,
                "defaults.model = 'p/b'\nlimits.idle_timeout = '40s'",
            ),
        ]);

        let Defaults::Ready(params) = config.defaults() else {
            panic!("{:?}", config.warnings());
        };
        assert_eq!(
            (&*params.model, params.generation.effort),
            ("b", Effort::Low)
        );
        assert_eq!(config.auto_compact_at(), 70_000);
        let shell = config.timeouts().shell;
        assert_eq!(shell.timeout.unwrap().as_secs(), 600);
        assert_eq!(shell.idle_timeout.as_secs(), 30);
        for (key, want) in [
            (
                "defaults.model",
                Some("p/b  (provider/model-id)  project.lua"),
            ),
            (
                "limits.auto_compact_at",
                Some("70K  (50K to 1M)  init.lua:2"),
            ),
            ("limits.command_timeout", Some("10m  (10s to 2h)")),
            ("limits.idle_timeout", Some("30s  (10s to 1h)")),
            ("chat.time_format", Some("24h  (12h, 24h)")),
            ("chat.collapse_after", None),
        ] {
            assert_eq!(row(&config, key).as_deref(), want, "{key}");
        }
        assert_eq!(
            config.warnings(),
            ["project.lua:2: limits.idle_timeout: cannot be set for one project"]
        );
    }

    #[test]
    fn a_broken_file_of_lazyrig_counts_for_nothing_and_the_others_stay() {
        let good = "limits.auto_compact_at = '60K'\n";
        for (bad, want) in [
            ("limits.idle_timeout = = 1", "lazyrig.lua:2: "),
            ("limits.idle_timeout = os.getenv('X')", "lazyrig.lua:2: "),
            ("format = 2", "lazyrig.lua: format: "),
        ] {
            let text = format!("{good}{bad}");
            let config = Config::of(&[(File::Lazyrig, &text), (File::Plugins, P)]);
            assert_eq!(config.auto_compact_at(), 150_000, "{bad}");
            assert_eq!(config.providers().len(), 1, "{bad}");
            let [warning] = config.warnings() else {
                panic!("{bad}: {:?}", config.warnings());
            };
            assert!(warning.starts_with(want), "{bad}: {warning}");
        }
    }

    #[test]
    fn a_bad_value_keeps_the_one_before_and_is_never_shown() {
        for (bad, want) in [
            (
                "limits = 5",
                "init.lua: limits: expected a table, got integer",
            ),
            ("limits.auto = 5", "init.lua:1: limits.auto: unknown key"),
            (
                "limits.auto_compact_at = 'k-4417'",
                "init.lua:1: limits.auto_compact_at: expected 50K to 1M",
            ),
            (
                "limits.auto_compact_at = 70000",
                "init.lua:1: limits.auto_compact_at: expected a string: 50K to 1M",
            ),
            (
                "defaults = { update_check = 'on' }",
                "init.lua:1: defaults.update_check: expected true or false",
            ),
        ] {
            let config = Config::of(&[
                (File::Lazyrig, "limits.auto_compact_at = '60K'"),
                (File::Init, bad),
            ]);
            assert_eq!(config.auto_compact_at(), 60_000, "{bad}");
            assert_eq!(config.warnings(), [want], "{bad}");
        }
    }

    #[test]
    fn a_model_of_a_gone_provider_gives_way_to_the_one_before() {
        let config = Config::of(&[
            (File::Lazyrig, "defaults.model = 'p/a'"),
            (File::Plugins, P),
            (File::Init, "\ndefaults.model = 'gone/k-4417'"),
        ]);
        assert!(matches!(config.defaults(), Defaults::Ready(params) if *params.model == *"a"));
        assert_eq!(
            config.warnings(),
            ["init.lua:2: defaults.model: names no declared provider"]
        );
    }

    #[test]
    fn a_server_of_a_project_replaces_the_one_with_its_name() {
        let config = Config::of(&[
            (
                File::Plugins,
                "mcps = { { name = 'a', cmd = 'one' }, { name = 'b', cmd = 'two' } }",
            ),
            (File::Project, "mcps = { { name = 'a', cmd = 'three' } }"),
        ]);
        let servers = config.servers().iter().map(|s| (&*s.name, &*s.cmd[0]));
        assert!(servers.eq([("a", "three"), ("b", "two")]));
        assert!(config.warnings().is_empty(), "{:?}", config.warnings());
    }

    #[test]
    fn the_rules_of_init_count_in_every_project() {
        let config = Config::of(&[(
            File::Init,
            "permissions.allow = { shell = { 'cargo *' } }
             permissions.deny = { shell = { 'cargo publish*' }, read_file = { './secret/*' } }",
        )]);
        for (tool, arg, is_allowed, is_denied) in [
            ("shell", "cargo test", true, false),
            ("shell", "cargo publish", true, true),
            ("read_file", "./secret/a", false, true),
            ("edit_file", "./secret/a", false, false),
            // One file with an odd name, not two commands.
            ("read_file", "./b;./secret/a", false, false),
        ] {
            assert_eq!(config.is_allowed(tool, arg), is_allowed, "{tool} {arg}");
            assert_eq!(config.is_denied(tool, arg), is_denied, "{tool} {arg}");
        }
        assert!(config.warnings().is_empty(), "{:?}", config.warnings());

        for (text, misses) in [
            ("permissions.deny = { shell = { 'rm*' } }", false),
            ("limits.max_steps = 0", false),
            ("permissions.deny = { shell = 'rm*' }", true),
            ("permissions.deny = { shell = { 'rm*', 7 } }", true),
            ("permissions.denny = { shell = { 'rm*' } }", true),
            ("permissions = 1", true),
            ("x = = 1", true),
        ] {
            let config = Config::of(&[(File::Init, text)]);
            assert_eq!(config.misses_rules(), misses, "{text}");
        }

        // lazyrig writes this file, and it never forbids.
        let config = Config::of(&[(File::Project, "permissions.deny = { shell = { '*' } }")]);
        assert!(!config.is_denied("shell", "ls"));
        assert_eq!(
            config.warnings(),
            ["project.lua: permissions.deny: unknown key"]
        );
    }

    #[test]
    fn a_missing_file_is_empty_and_a_binary_one_fails() {
        let home = tempfile::tempdir().unwrap();
        let config = Config::load(home.path(), None).unwrap();
        assert!(config.providers().is_empty());
        assert_eq!(*config.defaults(), Defaults::Unset);
        assert!(config.warnings().is_empty(), "{:?}", config.warnings());

        let init = init_path(home.path());
        fs::create_dir(init.parent().unwrap()).unwrap();
        fs::write(init, b"\xff\xfe").unwrap();
        assert!(Config::load(home.path(), None).is_err());
    }

    #[test]
    fn a_model_is_picked_from_the_declared_providers() {
        let config = plugins(P);
        let picked = config.model("p/vendor/b").unwrap();
        assert_eq!(
            (picked.provider.as_str(), &*picked.model),
            ("p", "vendor/b")
        );
        for bad in ["", "p", "p/", "q/a", "p/a b"] {
            assert!(config.model(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_bad_server_is_skipped_whole_and_no_value_is_shown() {
        let config = plugins(
            "mcps = {
               { name = 'git', cmd = 'npx  -y pkg@1.2.3', env = { B = '2', A = '1' }, secrets = { 'TOKEN' } },
               { name = 'git', cmd = 'x' },
               { name = 'Bad Name', cmd = 'x' },
               { name = 'empty', cmd = ' ' },
               { name = 'env', cmd = 'x', env = { ['A B'] = 'k-4417' } },
               { name = 'secret', cmd = 'x', secrets = { 'k-4417' } },
               { name = 'keys', cmd = 'x', secrets = { TOKEN = true } },
             }",
        );
        let want = McpServer {
            name: "git".into(),
            cmd: ["npx", "-y", "pkg@1.2.3"].map(Into::into).into(),
            env: vec![("A".into(), "1".into()), ("B".into(), "2".into())],
            secrets: vec!["TOKEN".into()],
        };
        assert_eq!(config.servers(), [want]);
        let warnings = config.warnings();
        assert_eq!(warnings.len(), 6, "{warnings:?}");
        assert!(!warnings.concat().contains("k-4417"), "{warnings:?}");
        let config = plugins("mcps = { git = { name = 'git', cmd = 'x' } }");
        assert_eq!((config.servers().len(), config.warnings().len()), (0, 1));
    }

    #[test]
    fn a_lua_error_drops_the_file_and_names_the_line() {
        let good = "limits.auto_compact_at = '60K'\n";
        for (bad, want) in [
            ("x = = 1", "init.lua:2: "),
            ("x = nope.x", "init.lua:2: "),
            ("while true do end", "init.lua: runs too long"),
            (
                "local s = ('x'):rep(1 << 30)",
                "init.lua: not enough memory",
            ),
        ] {
            let config = Config::of(&[(File::Init, &format!("{good}{bad}"))]);
            assert_eq!(config.auto_compact_at(), 150_000, "{bad}");
            let [warning] = config.warnings() else {
                panic!("{bad}: {:?}", config.warnings());
            };
            assert!(warning.starts_with(want), "{bad}: {warning}");
            assert_eq!(warning.lines().count(), 1, "{warning}");
        }
    }
}
