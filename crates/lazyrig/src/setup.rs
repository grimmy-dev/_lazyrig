//! First start: asks for a provider, its model and its key, so nobody has to write a file first.

use std::{
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
};

use anyhow::{Context, bail};
use lazyrig_config::{AddError, Config, NewProvider, PLUGINS_FILE, add_provider};
use lazyrig_core::provider::{Dialect, ProviderName};
use lazyrig_ports::Settings;

use crate::keys;

/// The one provider that needs no typing: its key is free.
const GEMINI: (&str, &str, &str) = (
    "gemini",
    "https://generativelanguage.googleapis.com/v1beta/openai",
    "gemini-3.1-flash-lite",
);
/// How often the key is asked for, because a paste goes wrong easily.
const KEY_TRIES: u8 = 3;

/// Whether `config` names no provider at all. One with a mistake in it is for the user to fix.
pub(crate) fn is_needed(config: &Config) -> bool {
    config.providers().is_empty() && config.warnings().is_empty()
}

/// Asks on the terminal, never on stdin: a piped script waits there for its session. Writes the
/// files in `home` and saves the key.
///
/// # Errors
/// Fails without a terminal, when the user ends the input, or when no key is accepted.
pub(crate) async fn run(home: &Path) -> anyhow::Result<()> {
    let terminal = File::open("/dev/tty")
        .context("no provider is set up. Run `lazyrig --plain` once in a terminal")?;
    let name = declare(home, &mut BufReader::new(terminal))?;
    keys::set(home, &name, KEY_TRIES, keys::typed)
        .await
        .with_context(|| format!("{name} has no key yet, run `lazyrig key set {name}`"))
}

/// Asks which provider, and declares it.
fn declare(home: &Path, input: &mut impl BufRead) -> anyhow::Result<ProviderName> {
    eprintln!(
        "No provider is set up yet.\n\n  \
         1  gemini, with a free key from https://aistudio.google.com/apikey\n  \
         2  another one that speaks the OpenAI chat completions format\n"
    );
    let (name, mut base_url, mut model) = loop {
        match &*ask(input, "which one? [1] ")? {
            "" | "1" => {
                let (name, base_url, model) = GEMINI;
                break (name.parse()?, base_url.to_owned(), model.to_owned());
            }
            "2" => {
                break (
                    ask_name(input)?,
                    ask(input, "base URL, such as https://api.example.com/v1: ")?,
                    ask(input, "model id: ")?,
                );
            }
            _ => eprintln!("  type 1 or 2"),
        }
    };
    loop {
        let new = NewProvider {
            name: &name,
            dialect: Dialect::ChatCompletions,
            base_url: &base_url,
            default_model: &model,
        };
        match add_provider(home, &new) {
            Ok(()) => break,
            Err(e @ AddError::Invalid { field, .. }) => {
                eprintln!("  {e}");
                match field {
                    "base_url" => base_url = ask(input, "base URL: ")?,
                    _ => model = ask(input, "model id: ")?,
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    // Shown before the key prompt: this is where the key will go.
    eprintln!("{name} added to {PLUGINS_FILE}: {base_url}, model {model}");
    Ok(name)
}

fn ask_name(input: &mut impl BufRead) -> anyhow::Result<ProviderName> {
    loop {
        match ask(input, "name for it, such as openrouter: ")?.parse() {
            Ok(name) => return Ok(name),
            Err(e) => eprintln!("  {e}"),
        }
    }
}

/// One answer, without the spaces around it.
fn ask(input: &mut impl BufRead, question: &str) -> anyhow::Result<String> {
    eprint!("{question}");
    let mut line = String::new();
    if input
        .read_line(&mut line)
        .context("cannot read the answer")?
        == 0
    {
        eprintln!();
        bail!("the setup was not finished");
    }
    Ok(line.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use lazyrig_config::{Defaults, plugins_path};

    use super::*;

    #[test]
    fn the_answers_become_a_config_that_works() {
        for (typed, model, url) in [
            ("\n", "gemini-3.1-flash-lite", GEMINI.1),
            ("x\n1\n", "gemini-3.1-flash-lite", GEMINI.1),
            // Each wrong answer is asked again, and only that one.
            (
                "2\nMy P\nmy-p\nhttp://p.test/v1\nm 1\nhttps://p.test/v1\nvendor/m1\n",
                "vendor/m1",
                "https://p.test/v1",
            ),
        ] {
            let home = tempfile::tempdir().unwrap();
            assert!(is_needed(&Config::load(home.path(), None).unwrap()));

            let name = declare(home.path(), &mut typed.as_bytes()).unwrap();

            let config = Config::load(home.path(), None).unwrap();
            assert!(!is_needed(&config));
            assert!(config.warnings().is_empty(), "{:?}", config.warnings());
            assert_eq!(&*config.providers()[0].base_url, url);
            let Defaults::Ready(params) = config.defaults() else {
                panic!("{typed:?}");
            };
            assert_eq!((&params.provider, &*params.model), (&name, model));
        }
    }

    #[test]
    fn an_early_end_and_a_broken_file_change_nothing() {
        let home = tempfile::tempdir().unwrap();
        assert!(declare(home.path(), &mut &b"2\np\n"[..]).is_err());
        let plugins = plugins_path(home.path());
        assert!(!plugins.exists());

        std::fs::create_dir(plugins.parent().unwrap()).unwrap();
        std::fs::write(&plugins, "providers = = 1").unwrap();
        assert!(!is_needed(&Config::load(home.path(), None).unwrap()));
    }
}
