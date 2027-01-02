//! The user's lua settings, checked and typed, what they allowed for good, and the project's instructions for the
//! model. A bad value costs one warning and that value, never the session.

mod add;
mod eval;
mod instructions;
mod permissions;
mod sections;

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use lazyrig_core::{
    mcp::McpServer,
    provider::{EntityParams, ProviderRecord},
};
use lazyrig_disk::paths::{self, Project};
use lazyrig_ports::{NotSaved, Settings};

pub use add::{AddError, NewProvider, add_provider};
use permissions::Permissions;
use sections::Sections;
pub use sections::{Defaults, Limits};

/// The name of the settings file. Lua errors name it too.
pub const INIT_FILE: &str = "init.lua";

/// Where the settings file is in `home`. It may not exist.
#[must_use]
pub fn init_path(home: &Path) -> PathBuf {
    paths::config_dir(home).join(INIT_FILE)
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

/// The settings of one run.
pub struct Config {
    providers: Arc<[ProviderRecord]>,
    defaults: Defaults,
    limits: Limits,
    servers: Vec<McpServer>,
    system: Arc<str>,
    /// The folders of kept facts. `None` without a project.
    memory: Option<[PathBuf; 2]>,
    /// `None` without a project.
    permissions: Option<Permissions>,
    warnings: Vec<String>,
}

impl Config {
    /// Reads `init.lua` in `home`. A missing file gives empty settings. With a `project` it also
    /// reads the instructions for the model and the lasting permissions; without one both are empty.
    ///
    /// # Errors
    /// [`ConfigError`] when `init.lua` exists but cannot be read as UTF-8 text.
    pub fn load(home: &Path, project: Option<&Project>) -> Result<Self, ConfigError> {
        let mut config = Self::parse(&read_init(home)?);
        if let Some(project) = project {
            config.system = instructions::system(&project.dir, &mut config.warnings).into();
            config.memory = Some(project.memory());
            config.permissions = Some(Permissions::load(&project.data(), &mut config.warnings));
        }
        Ok(config)
    }

    /// Settings from lua text. A lua error drops the whole file: half a config is worse than none.
    fn parse(text: &str) -> Self {
        let mut warnings = Vec::new();
        let sections = match eval::run(text, |env| sections::read(env, &mut warnings)) {
            Ok(sections) => sections,
            Err(warning) => {
                warnings.push(warning);
                Sections::default()
            }
        };
        Self {
            providers: sections.providers.into(),
            defaults: sections.defaults,
            limits: sections.limits,
            servers: sections.servers,
            system: Arc::default(),
            memory: None,
            permissions: None,
            warnings,
        }
    }

    /// What a new session runs on.
    #[must_use]
    pub fn defaults(&self) -> &Defaults {
        &self.defaults
    }

    /// How much a session may use.
    #[must_use]
    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// The declared MCP servers.
    #[must_use]
    pub fn servers(&self) -> &[McpServer] {
        &self.servers
    }

    /// The model that `text` names, as `provider/model-id`, with the default knobs.
    ///
    /// # Errors
    /// [`BadModel`] when `text` has another form, or names no declared provider.
    pub fn model(&self, text: &str) -> Result<EntityParams, BadModel> {
        sections::model(text, &self.providers).map_err(BadModel)
    }

    /// Every setting that counts in this run, as its key in `init.lua` and its value.
    #[must_use]
    pub fn rows(&self) -> Vec<(String, String)> {
        let mut rows = Vec::new();
        if let Defaults::Ready(params) = &self.defaults {
            let model = format!("{}/{}", params.provider, params.model);
            rows.push(("model".to_owned(), model));
        }
        let limit = self.limits.auto_compaction_limit;
        let (least, most) = (
            sections::COMPACTION_RANGE.start(),
            sections::COMPACTION_RANGE.end(),
        );
        rows.push((
            "limits.auto_compaction_limit".to_owned(),
            format!("{limit}  ({least} to {most})"),
        ));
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

    /// What was wrong in the files, one line each. Names keys, never values, except a bad `model`.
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

    fn is_allowed(&self, tool: &str, arg: &str) -> bool {
        let permissions = self.permissions.as_ref();
        permissions.is_some_and(|permissions| permissions.allow(tool, arg))
    }

    fn remember(&self, tool: &str, arg: &str) -> Result<(), NotSaved> {
        match &self.permissions {
            Some(permissions) => permissions.remember(tool, arg),
            None => Err(NotSaved("there is no project".into())),
        }
    }
}

/// The text of `init.lua` in `home`, empty when there is no file.
fn read_init(home: &Path) -> Result<String, ConfigError> {
    let path = init_path(home);
    match fs::read_to_string(&path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(source) => Err(ConfigError { path, source }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let config = Config::parse(
            "providers.p = { dialect = 'chat-completions', base_url = 'https://x.test' }\nmodel = 'p/a'",
        );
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
        let config = Config::parse(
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
        let config = Config::parse("mcps = { git = { name = 'git', cmd = 'x' } }");
        assert_eq!((config.servers().len(), config.warnings().len()), (0, 1));
    }

    #[test]
    fn a_lua_error_drops_the_file_and_names_the_line() {
        let good = "providers.p = { dialect = 'chat-completions', base_url = 'https://x.test' }\n";
        for (bad, want) in [
            ("model = = 1", "init.lua:2: "),
            ("model = nope.x", "init.lua:2: "),
            ("while true do end", "init.lua: runs too long"),
            (
                "local s = ('x'):rep(1 << 30)",
                "init.lua: not enough memory",
            ),
        ] {
            let config = Config::parse(&format!("{good}{bad}"));
            assert!(config.providers().is_empty(), "{bad}");
            let [warning] = config.warnings() else {
                panic!("{bad}: {:?}", config.warnings());
            };
            assert!(warning.starts_with(want), "{bad}: {warning}");
            assert_eq!(warning.lines().count(), 1, "{warning}");
        }
    }
}
