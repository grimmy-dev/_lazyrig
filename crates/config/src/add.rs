//! Declares a provider in `plugins.lua`, and makes its model the default when there is none.

use std::path::Path;

use lazyrig_core::provider::{Dialect, ProviderName, ProviderRecord};

use crate::{
    Config, ConfigError, Defaults, PLUGINS_FILE,
    files::File,
    save::{self, SaveError},
    sections,
    settings::{self, SettingValue},
};

/// A provider to declare. `base_url` and `default_model` can come from the network: they are checked here.
#[derive(Clone, Copy, Debug)]
pub struct NewProvider<'a> {
    /// Its name.
    pub name: &'a ProviderName,
    /// Wire format it speaks.
    pub dialect: Dialect,
    /// API root URL.
    pub base_url: &'a str,
    /// Bare model id, used when no file sets a usable model.
    pub default_model: &'a str,
}

/// Why a provider was not added.
#[derive(Debug, thiserror::Error)]
pub enum AddError {
    /// The settings could not be read.
    #[error(transparent)]
    Read(#[from] ConfigError),
    /// A file could not be changed.
    #[error(transparent)]
    Save(#[from] SaveError),
    /// There is a provider with this name.
    #[error("{0} is already declared in {PLUGINS_FILE}")]
    Declared(ProviderName),
    /// A field of the new provider is not usable.
    #[error("{field} {why}")]
    Invalid {
        /// The field.
        field: &'static str,
        /// The rule it breaks.
        why: String,
    },
}

/// Declares `new` in `plugins.lua` under `home`. When no usable model is set it puts the one of `new` in
/// `lazyrig.lua`.
///
/// # Errors
/// See [`AddError`]. Nothing is written, except when the disk fails between the two files. The same call then
/// does the rest.
pub fn add_provider(home: &Path, new: &NewProvider<'_>) -> Result<(), AddError> {
    let invalid = |field, why: &str| AddError::Invalid {
        field,
        why: why.to_owned(),
    };
    let record = ProviderRecord {
        name: new.name.clone(),
        dialect: new.dialect,
        base_url: sections::base_url(new.base_url).map_err(|why| invalid("base_url", why))?,
    };
    sections::check_model_id(new.default_model).map_err(|why| invalid("default_model", &why))?;

    let needs_model = *Config::load(home, None)?.defaults() == Defaults::Unset;
    let settings = File::Lazyrig.in_config(home);
    if needs_model {
        // A broken one stops here, before the other file changes.
        save::read(File::Lazyrig, &settings)?;
    }
    save::change(File::Plugins, &File::Plugins.in_config(home), |said| {
        match said
            .providers
            .iter()
            .find(|known| known.name == record.name)
        {
            // An add that stopped before it set the model. This one ends it.
            Some(known) if needs_model && *known == record => {}
            Some(_) => return Err(AddError::Declared(record.name)),
            None => said.providers.push(record),
        }
        Ok(())
    })?;
    if needs_model {
        let model = format!("{}/{}", new.name, new.default_model);
        save::change::<SaveError>(File::Lazyrig, &settings, |said| {
            if let Some(place) = settings::place("defaults.model") {
                said.set(place, SettingValue::Text(model.into()));
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn add(home: &Path, name: &str, base_url: &str, default_model: &str) -> Result<(), AddError> {
        let new = NewProvider {
            name: &name.parse().unwrap(),
            dialect: Dialect::ChatCompletions,
            base_url,
            default_model,
        };
        add_provider(home, &new)
    }

    fn model(home: &Path) -> String {
        let config = Config::load(home, None).unwrap();
        assert!(config.warnings().is_empty(), "{:?}", config.warnings());
        let Defaults::Ready(params) = config.defaults() else {
            panic!("no model");
        };
        format!("{}/{}", params.provider, params.model)
    }

    #[test]
    fn the_first_provider_brings_its_model_and_the_next_one_does_not() {
        let home = tempfile::tempdir().unwrap();
        let (home, url) = (home.path(), "https://p.test/v1");
        // Text from the network stays text.
        let odd = "m\"..os.exit()..\"\\";
        add(home, "my-p", url, odd).unwrap();
        add(home, "other", url, "m").unwrap();
        assert_eq!(model(home), format!("my-p/{odd}"));

        assert!(matches!(
            add(home, "other", url, "m"),
            Err(AddError::Declared(_))
        ));
        // The disk failed before the model was written.
        fs::remove_file(File::Lazyrig.in_config(home)).unwrap();
        add(home, "other", url, "m").unwrap();
        assert_eq!(model(home), "other/m");

        for (url, model) in [("http://p.test", "m"), (url, "m\nx = 1")] {
            let got = add(home, "new", url, model);
            assert!(matches!(got, Err(AddError::Invalid { .. })), "{got:?}");
        }
    }

    #[test]
    fn a_broken_file_is_named_and_neither_one_changes() {
        for (file, other) in [
            (File::Plugins, File::Lazyrig),
            (File::Lazyrig, File::Plugins),
        ] {
            let home = tempfile::tempdir().unwrap();
            let path = file.in_config(home.path());
            fs::create_dir(path.parent().unwrap()).unwrap();
            for text in ["x = = 1", "typo = 1"] {
                fs::write(&path, text).unwrap();
                let got = add(home.path(), "p", "https://p.test", "m").unwrap_err();
                let want = format!("fix this first: {}:", file.name());
                assert!(got.to_string().starts_with(&want), "{got}");
                assert_eq!(fs::read_to_string(&path).unwrap(), text);
                assert!(!other.in_config(home.path()).exists());
            }
        }
    }
}
