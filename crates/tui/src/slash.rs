//! Runs a command for a line frontend: asks the binary, and turns the answer into lines.

use std::time::SystemTime;

use lazyrig_core::provider::{Effort, UnknownEffort};
use tokio::sync::{mpsc, oneshot};

use crate::{
    compose::{COMMANDS, Parsed, Slash, SlashDef, parse},
    panels,
    protocol::{Ask, Command, Opened, Reply, UsageOf},
};

/// What a command leads to.
pub(crate) enum Outcome {
    /// Lines for the user.
    Show(Vec<String>),
    /// Lines for the user, then a message for the model.
    Send(Vec<String>, String),
    /// Another session is open now.
    Opened(Opened),
    /// The user wants to end.
    Exit,
    /// The binary does not answer any more.
    Gone,
}

/// Why a command shows no answer.
enum Failed {
    /// For the user.
    Refused(Box<str>),
    Gone,
}

/// What a typed line leads to. Runs it when it is a command.
pub(crate) async fn read(line: &str, commands: &mpsc::Sender<Command>) -> Outcome {
    match parse(line) {
        Parsed::Empty => Outcome::Show(Vec::new()),
        Parsed::Text(text) => Outcome::Send(Vec::new(), text.to_owned()),
        Parsed::Slash(slash, rest) => run(slash, rest, commands).await,
        Parsed::Skill(name, rest) => load_skill(name, rest, line, commands).await,
    }
}

/// Runs `slash` with what the user typed after it.
async fn run(slash: Slash, rest: &str, commands: &mpsc::Sender<Command>) -> Outcome {
    match answer(slash, rest, commands).await {
        Ok(outcome) => outcome,
        Err(Failed::Refused(why)) => Outcome::Show(vec![why.into()]),
        Err(Failed::Gone) => Outcome::Gone,
    }
}

/// Loads the skill `name` and sends what stands after it. With no such skill the whole `line` is the message.
async fn load_skill(
    name: &str,
    rest: &str,
    line: &str,
    commands: &mpsc::Sender<Command>,
) -> Outcome {
    match ask(commands, |reply| Ask::LoadSkill(name.into(), reply)).await {
        Ok(false) => Outcome::Send(Vec::new(), line.to_owned()),
        Ok(true) => {
            let loaded = vec![format!("skill {name} loaded")];
            match rest {
                "" => Outcome::Show(loaded),
                rest => Outcome::Send(loaded, rest.to_owned()),
            }
        }
        Err(Failed::Refused(why)) => Outcome::Show(vec![format!("skill {name}: {why}")]),
        Err(Failed::Gone) => Outcome::Gone,
    }
}

async fn answer(
    slash: Slash,
    rest: &str,
    commands: &mpsc::Sender<Command>,
) -> Result<Outcome, Failed> {
    let lines = match slash {
        Slash::Exit => return Ok(Outcome::Exit),
        Slash::Help => help(),
        Slash::Clear => {
            let opened = request(commands, |reply| Command::Open(None, reply)).await?;
            return Ok(Outcome::Opened(opened));
        }
        Slash::Resume if !rest.is_empty() => {
            let opened = request(commands, |reply| Command::Open(Some(rest.into()), reply)).await?;
            return Ok(Outcome::Opened(opened));
        }
        // With no id the user needs the list to pick from.
        Slash::Sessions | Slash::Resume => {
            let rows = ask(commands, Ask::Sessions).await?;
            let mut lines = panels::sessions(&rows, SystemTime::now());
            if slash == Slash::Resume {
                lines.push(usage_line(slash));
            }
            lines
        }
        Slash::Rename if rest.is_empty() => vec![usage_line(slash)],
        Slash::Rename => {
            let name = ask(commands, |reply| Ask::Rename(rest.into(), reply)).await?;
            vec![format!("this session is now: {name}")]
        }
        Slash::Usage => {
            let of = match rest {
                "" | "session" => UsageOf::Session,
                "project" => UsageOf::Project,
                _ => return Ok(Outcome::Show(vec![usage_line(slash)])),
            };
            panels::usage(&ask(commands, |reply| Ask::Usage(of, reply)).await?)
        }
        Slash::Stop if !rest.is_empty() => {
            ask(commands, |reply| Ask::StopTask(rest.into(), reply)).await?;
            vec![format!("{rest} is stopping")]
        }
        Slash::Tasks | Slash::Stop => {
            let mut lines = panels::tasks(&ask(commands, Ask::Tasks).await?);
            if slash == Slash::Stop {
                lines.push(usage_line(slash));
            }
            lines
        }
        Slash::Model => {
            let mut words = rest.split_whitespace();
            let Some(model) = words.next() else {
                let mut lines = panels::model(&ask(commands, Ask::Model).await?);
                lines.push(usage_line(slash));
                return Ok(Outcome::Show(lines));
            };
            let effort = words.next().map(str::parse::<Effort>).transpose();
            let effort =
                effort.map_err(|e: UnknownEffort| Failed::Refused(e.to_string().into()))?;
            if words.next().is_some() {
                return Ok(Outcome::Show(vec![usage_line(slash)]));
            }
            let set = |reply| Ask::SetModel(model.into(), effort, reply);
            panels::model(&ask(commands, set).await?)
        }
        Slash::Skills => panels::skills(&ask(commands, Ask::Skills).await?),
        Slash::Mcp => panels::mcp(&ask(commands, Ask::Mcp).await?),
        Slash::Config => config(rest, commands).await?,
    };
    Ok(Outcome::Show(lines))
}

/// How to change the settings.
const CONFIG_USAGE: [&str; 3] = [
    "usage: /config <group>                such as defaults, limits, input or plain",
    "       /config set <key> <value> [<key> <value> ...]",
    "       /config import <file>          shows what would change, then: /config import write <file>",
];

/// `/config`, and what can stand after it.
async fn config(rest: &str, commands: &mpsc::Sender<Command>) -> Result<Vec<String>, Failed> {
    let (verb, rest) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let rest = rest.trim();
    let change = match verb {
        "" => return Ok(panels::config(&ask(commands, Ask::Config).await?)),
        group if !matches!(group, "set" | "import") => {
            let mut rows = ask(commands, Ask::Config).await?;
            rows.retain(|(key, _)| key.split('.').next() == Some(group));
            return Ok(if rows.is_empty() {
                CONFIG_USAGE.map(str::to_owned).into()
            } else {
                panels::config(&rows)
            });
        }
        "set" => {
            let words: Vec<_> = rest.split_whitespace().collect();
            let (pairs, left) = words.as_chunks::<2>();
            if pairs.is_empty() || !left.is_empty() {
                return Ok(CONFIG_USAGE.map(str::to_owned).into());
            }
            let pairs = pairs
                .iter()
                .map(|[key, value]| ((*key).into(), (*value).into()));
            let pairs = pairs.collect();
            ask(commands, |reply| Ask::SetConfig(pairs, reply)).await?
        }
        "import" if !rest.is_empty() => {
            let write = rest.strip_prefix("write ").map(str::trim);
            let (file, is_dry) = (write.unwrap_or(rest).into(), write.is_none());
            let import = |reply| Ask::ImportConfig {
                file,
                is_dry,
                reply,
            };
            let change = ask(commands, import).await?;
            let mut lines = panels::config_change(&change);
            if is_dry && !change.rows.is_empty() {
                lines.push(format!(
                    "nothing is written yet. To write it: /config import write {rest}"
                ));
            }
            return Ok(lines);
        }
        _ => return Ok(CONFIG_USAGE.map(str::to_owned).into()),
    };
    Ok(panels::config_change(&change))
}

/// Asks one question and waits for its answer.
async fn ask<T>(
    commands: &mpsc::Sender<Command>,
    question: impl FnOnce(Reply<T>) -> Ask,
) -> Result<T, Failed> {
    request(commands, |reply| Command::Ask(question(reply))).await
}

/// Sends one command and waits for its answer.
async fn request<T>(
    commands: &mpsc::Sender<Command>,
    command: impl FnOnce(Reply<T>) -> Command,
) -> Result<T, Failed> {
    let (reply, answer) = oneshot::channel();
    let sent = commands.send(command(reply)).await;
    sent.map_err(|_| Failed::Gone)?;
    match answer.await {
        Ok(answer) => answer.map_err(Failed::Refused),
        Err(_) => Err(Failed::Gone),
    }
}

/// How to type a command.
fn typed(def: &SlashDef) -> String {
    format!("/{} {}", def.name, def.args).trim_end().to_owned()
}

/// The line that says what a command needs.
fn usage_line(slash: Slash) -> String {
    let def = COMMANDS.iter().find(|def| def.slash == slash);
    format!("usage: {}", def.map(typed).unwrap_or_default())
}

/// The commands, then what a line can hold.
fn help() -> Vec<String> {
    let at = [
        ("/<skill> [message]", "load a skill for this session"),
        ("@path", "show a file or folder to the model"),
        ("@\"my notes.md\"", "the same, for a path with a space"),
    ];
    let mut rows: Vec<(String, &str)> = COMMANDS.iter().map(|d| (typed(d), d.about)).collect();
    rows.extend(at.map(|(what, about)| (what.to_owned(), about)));
    let widest = rows.iter().map(|(what, _)| what.len()).max().unwrap_or(0);
    let line = |(what, about): &(String, &str)| format!("{what:<widest$}  {about}");
    rows.iter().map(line).collect()
}
