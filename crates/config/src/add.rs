//! Adds a provider block to `init.lua`. The block goes at the end; no line the user wrote changes.

use std::{fmt::Write, path::Path};

use lazyrig_core::provider::{Dialect, ProviderName, ProviderRecord};
use lazyrig_disk::write;
use mlua::Value;

use crate::{
    ConfigError, INIT_FILE,
    eval::{self, Power},
    files::{self, File, Said},
    init_path, read_init, sections,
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
    /// Bare model id, used when the file sets no `model`.
    pub default_model: &'a str,
}

/// Why a provider was not added. Nothing was written.
#[derive(Debug, thiserror::Error)]
pub enum AddError {
    /// The file could not be read.
    #[error(transparent)]
    Read(#[from] ConfigError),
    /// The file could not be written.
    #[error(transparent)]
    Write(#[from] lazyrig_disk::Error),
    /// The file has a block with this name.
    #[error("{0} is already declared in {INIT_FILE}")]
    Declared(ProviderName),
    /// A field of the new provider is not usable.
    #[error("{field} {why}")]
    Invalid {
        /// The field.
        field: &'static str,
        /// The rule it breaks.
        why: String,
    },
    /// The file has a lua error, or it would have one with the block added.
    #[error("fix this first: {0}")]
    Broken(String),
}

/// Declares `new` in `init.lua` under `home`, and sets `model` when the file has none.
/// The new text is run before it is written, so a bad result never reaches the disk.
///
/// # Errors
/// See [`AddError`].
pub fn add_provider(home: &Path, new: &NewProvider<'_>) -> Result<(), AddError> {
    let (path, text) = (init_path(home), read_init(home)?);
    let after = with_provider(text, new)?;
    Ok(write::atomic(&path, after.as_bytes())?)
}

/// `text` with the block of `new` at the end.
fn with_provider(mut text: String, new: &NewProvider<'_>) -> Result<String, AddError> {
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

    let before = run(&text, new.name)?;
    if before.is_declared {
        return Err(AddError::Declared(record.name));
    }

    if !text.is_empty() {
        text.push_str(if text.ends_with('\n') { "\n" } else { "\n\n" });
    }
    let block = format!(
        "providers[{}] = {{\n  dialect = {},\n  base_url = {},\n}}\n",
        lua_string(record.name.as_str()),
        lua_string(record.dialect.name()),
        lua_string(&record.base_url),
    );
    text.push_str(&block);
    if !before.has_model {
        let model = format!("{}/{}", record.name, new.default_model);
        let line = format!("model = {}\n", lua_string(&model));
        text.push_str(&line);
    }

    // The parser has the last word: the file must now say exactly what was asked.
    let after = run(&text, new.name)?;
    let wanted = format!("{}/{}", record.name, new.default_model);
    let model_ok = before.has_model || after.model() == Some(&wanted);
    if after.said.providers.contains(&record) && model_ok {
        Ok(text)
    } else {
        Err(AddError::Broken(format!(
            "{INIT_FILE} does not keep a block added at its end"
        )))
    }
}

/// What `init.lua` holds, as far as a new block needs it.
struct Before {
    said: Said,
    /// It holds a block with that name, good or bad.
    is_declared: bool,
    /// It sets a model, good or bad.
    has_model: bool,
}

impl Before {
    fn model(&self) -> Option<&str> {
        let model = settings::place("defaults.model");
        let mut all = self.said.settings.iter();
        all.find_map(|(place, value, _)| match value {
            SettingValue::Text(text) if Some(*place) == model => Some(&**text),
            _ => None,
        })
    }
}

/// Runs `text` as `init.lua`. Warnings are for `Config::load` to show.
fn run(text: &str, name: &ProviderName) -> Result<Before, AddError> {
    let file = File::Init;
    eval::run(INIT_FILE, text, Power::Logic, &file.groups(), |globals| {
        let is_set = |group: &str, name: &str| match globals.get(group)? {
            Value::Table(table) => Ok::<_, mlua::Error>(!table.raw_get::<Value>(name)?.is_nil()),
            _ => Ok(false),
        };
        Ok(Before {
            is_declared: is_set("providers", name.as_str())?,
            has_model: is_set("defaults", "model")? || !globals.get("model")?.is_nil(),
            said: files::said(file, globals, &mut Vec::new())?,
        })
    })
    .map_err(AddError::Broken)
}

/// `text` as a lua string literal. Lua is code, so nothing in `text` may end the string.
pub(crate) fn lua_string(text: &str) -> String {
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
    use super::*;

    fn add(text: &str, base_url: &str, default_model: &str) -> Result<String, AddError> {
        let new = NewProvider {
            name: &"my-p".parse().unwrap(),
            dialect: Dialect::ChatCompletions,
            base_url,
            default_model,
        };
        with_provider(text.to_owned(), &new)
    }

    #[test]
    fn a_block_goes_at_the_end_and_a_set_model_stays() {
        let url = "https://p.test/v1";
        let text = add("", url, "vendor/m").unwrap();
        assert!(text.ends_with("model = \"my-p/vendor/m\"\n"), "{text}");

        let mine = "-- mine\nmodel = 'other/m'";
        let text = add(mine, url, "m").unwrap();
        assert!(text.starts_with(mine), "{text}");
        assert_eq!(text.matches("model =").count(), 1, "{text}");

        // A block that fails its checks is still the user's block.
        for text in [&text, "providers['my-p'] = { dialect = 'typo' }"] {
            assert!(matches!(add(text, url, "m"), Err(AddError::Declared(_))));
        }
    }

    #[test]
    fn network_text_cannot_become_lua() {
        let text = add("", "https://p.test/\"x", "m\"..os.exit()..\"\\").unwrap();
        let after = run(&text, &"my-p".parse().unwrap()).unwrap();
        assert_eq!(after.model(), Some("my-p/m\"..os.exit()..\"\\"));

        for (url, model) in [("http://p.test", "m"), ("https://p.test", "m\nx = 1")] {
            assert!(matches!(add("", url, model), Err(AddError::Invalid { .. })));
        }
    }

    #[test]
    fn a_file_that_cannot_take_a_block_is_refused() {
        for text in ["model = = 1", "return { model = 'a/b' }", "do return end"] {
            let got = add(text, "https://p.test", "m");
            assert!(matches!(got, Err(AddError::Broken(_))), "{text}: {got:?}");
        }
    }
}
