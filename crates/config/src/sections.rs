//! What each key means and which values pass. Reads the lua tables; keeps none of them.

use std::ops::RangeInclusive;

use lazyrig_core::{
    mcp::{McpServer, is_server_name},
    provider::{Dialect, EntityParams, Generation, ProviderName, ProviderRecord},
};
use mlua::{Table, Value};
use url::{Host, Url};

use crate::INIT_FILE;

/// Longest model id, in bytes.
const MODEL_ID_MAX: usize = 128;
/// Longest key or model shown in a warning, in chars.
const SHOWN_MAX: usize = 64;
/// Keys of the file.
const KEYS: [&str; 4] = ["limits", "mcps", "model", "providers"];
/// Keys of one MCP server.
const SERVER_KEYS: [&str; 4] = ["cmd", "env", "name", "secrets"];
/// Keys of one provider block.
const PROVIDER_KEYS: [&str; 2] = ["base_url", "dialect"];

/// Keys of `limits`.
const LIMIT_KEYS: [&str; 1] = ["auto_compaction_limit"];
/// Allowed values of `auto_compaction_limit`.
pub(crate) const COMPACTION_RANGE: RangeInclusive<u32> = 10_000..=2_000_000;

/// How much a session may use.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limits {
    /// Tokens of talk before its old turns become one line each.
    pub auto_compaction_limit: u32,
}

impl Default for Limits {
    /// Needs a model with a window of about 200k. For a smaller one the user sets less.
    fn default() -> Self {
        Self {
            auto_compaction_limit: 150_000,
        }
    }
}

/// What a new session runs on.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum Defaults {
    /// `model` names a declared provider.
    Ready(EntityParams),
    /// No usable `model`.
    #[default]
    Unset,
}

/// Everything read from the file.
#[derive(Default)]
pub(crate) struct Sections {
    pub providers: Vec<ProviderRecord>,
    pub defaults: Defaults,
    pub limits: Limits,
    pub servers: Vec<McpServer>,
    /// The file sets `model`, good or bad.
    pub has_model: bool,
}

/// Reads every section from the globals the file set. A bad entry is skipped with one warning.
pub(crate) fn read(env: &Table, warnings: &mut Vec<String>) -> mlua::Result<Sections> {
    let mut warn = |text: String| warnings.push(format!("{INIT_FILE}: {text}"));
    unknown_keys(env, "", &KEYS, &mut warn)?;
    let providers = providers(env, &mut warn)?;
    let model_value: Value = env.raw_get("model")?;
    let has_model = !model_value.is_nil();
    let defaults = match model_value {
        Value::Nil => Defaults::Unset,
        value => match text(&value).and_then(|text| model(&text, &providers)) {
            Ok(params) => Defaults::Ready(params),
            Err(why) => {
                warn(format!("model: {why}"));
                Defaults::Unset
            }
        },
    };
    let limits = limits(env, &mut warn)?;
    let servers = servers(env, &mut warn)?;
    Ok(Sections {
        providers,
        defaults,
        limits,
        servers,
        has_model,
    })
}

/// The `limits` table. A bad value keeps the default.
fn limits(env: &Table, warn: &mut impl FnMut(String)) -> mlua::Result<Limits> {
    let mut limits = Limits::default();
    let table = match env.raw_get("limits")? {
        Value::Nil => return Ok(limits),
        Value::Table(table) => table,
        other => {
            warn(format!(
                "limits: expected a table, got {}",
                other.type_name()
            ));
            return Ok(limits);
        }
    };
    unknown_keys(&table, "limits.", &LIMIT_KEYS, warn)?;
    match table.raw_get("auto_compaction_limit")? {
        Value::Nil => {}
        Value::Integer(n) if u32::try_from(n).is_ok_and(|n| COMPACTION_RANGE.contains(&n)) => {
            limits.auto_compaction_limit = u32::try_from(n).unwrap_or(u32::MAX);
        }
        _ => warn(format!(
            "limits.auto_compaction_limit: expected a whole number from {} to {}",
            COMPACTION_RANGE.start(),
            COMPACTION_RANGE.end()
        )),
    }
    Ok(limits)
}

/// The `providers` blocks, sorted by name: lua gives them in no fixed order.
fn providers(env: &Table, warn: &mut impl FnMut(String)) -> mlua::Result<Vec<ProviderRecord>> {
    let blocks = match env.raw_get("providers")? {
        Value::Nil => return Ok(Vec::new()),
        Value::Table(blocks) => blocks,
        other => {
            warn(format!(
                "providers: expected a table, got {}",
                other.type_name()
            ));
            return Ok(Vec::new());
        }
    };
    let mut records = Vec::new();
    for pair in blocks.pairs::<Value, Value>() {
        let (key, block) = pair?;
        let path = format!("providers.{}", shown(&key));
        let Value::Table(block) = block else {
            warn(format!(
                "{path}: expected a table, got {}",
                block.type_name()
            ));
            continue;
        };
        unknown_keys(&block, &format!("{path}."), &PROVIDER_KEYS, warn)?;
        match record(&key, &block) {
            Ok(record) => records.push(record),
            Err(why) => warn(format!("{path}{why}")),
        }
    }
    records.sort_unstable_by(|a, b| a.name.as_str().cmp(b.name.as_str()));
    Ok(records)
}

/// One provider block. The error continues the block's key path.
fn record(key: &Value, block: &Table) -> Result<ProviderRecord, String> {
    let name = text(key)
        .and_then(|name| name.parse::<ProviderName>().map_err(|e| e.to_string()))
        .map_err(|why| format!(": {why}"))?;
    let field = |name: &str| {
        let value = block.raw_get(name).unwrap_or(Value::Nil);
        text(&value).map_err(|why| format!(".{name}: {why}"))
    };
    let dialect = field("dialect")?.parse::<Dialect>().map_err(|_| {
        let known = Dialect::ALL.map(Dialect::name).join(", ");
        format!(".dialect: expected one of: {known}")
    })?;
    let base_url = base_url(&field("base_url")?).map_err(|why| format!(".base_url: {why}"))?;
    Ok(ProviderRecord {
        name,
        dialect,
        base_url,
    })
}

/// The `mcps` list, in the order of the user. A bad entry is skipped whole: half a server would run something else.
fn servers(env: &Table, warn: &mut impl FnMut(String)) -> mlua::Result<Vec<McpServer>> {
    let list = match env.raw_get("mcps")? {
        Value::Nil => return Ok(Vec::new()),
        Value::Table(list) => list,
        other => {
            warn(format!("mcps: expected a list, got {}", other.type_name()));
            return Ok(Vec::new());
        }
    };
    if !is_list(&list) {
        warn("mcps: expected a list, write { { name = ... }, ... } with no keys".to_owned());
        return Ok(Vec::new());
    }
    let mut servers: Vec<McpServer> = Vec::new();
    for (i, entry) in list.sequence_values::<Value>().enumerate() {
        let path = format!("mcps[{}]", i + 1);
        let Value::Table(entry) = entry? else {
            warn(format!("{path}: expected a table"));
            continue;
        };
        unknown_keys(&entry, &format!("{path}."), &SERVER_KEYS, warn)?;
        match server(&entry) {
            Err(why) => warn(format!("{path}{why}")),
            Ok(server) if servers.iter().any(|known| known.name == server.name) => {
                warn(format!("{path}.name: {} is declared already", server.name));
            }
            Ok(server) => servers.push(server),
        }
    }
    Ok(servers)
}

/// Whether `table` has numbered entries only. Lua would skip the others without a word.
fn is_list(table: &Table) -> bool {
    table.pairs::<Value, Value>().count() == table.raw_len()
}

/// One MCP server. The error continues the entry's key path and holds no value: it can be a secret by mistake.
fn server(entry: &Table) -> Result<McpServer, String> {
    let field = |name: &str| entry.raw_get::<Value>(name).unwrap_or(Value::Nil);
    let name = text(&field("name")).map_err(|why| format!(".name: {why}"))?;
    if !is_server_name(&name) {
        return Err(".name: must be 1-64 of a-z, 0-9, _ and -".to_owned());
    }
    let cmd = text(&field("cmd")).map_err(|why| format!(".cmd: {why}"))?;
    let cmd: Box<[Box<str>]> = cmd.split_whitespace().map(Into::into).collect();
    if cmd.is_empty() {
        return Err(".cmd: is empty".to_owned());
    }

    let is_env = |name: &str| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    };
    let mut env = Vec::new();
    match field("env") {
        Value::Nil => {}
        Value::Table(table) => {
            for pair in table.pairs::<Value, Value>() {
                let (key, value) = pair.map_err(|_| ".env: cannot be read".to_owned())?;
                let name = text(&key).ok().filter(|name| is_env(name));
                let name = name.ok_or(".env: a name must be of A-Z, a-z, 0-9 and _")?;
                let value = text(&value).map_err(|why| format!(".env.{name}: {why}"))?;
                env.push((name.into(), value.into()));
            }
        }
        _ => return Err(".env: expected a table".to_owned()),
    }
    // Lua gives them in no fixed order.
    env.sort_unstable();

    let mut secrets = Vec::new();
    match field("secrets") {
        Value::Nil => {}
        Value::Table(table) if is_list(&table) => {
            for name in table.sequence_values::<Value>() {
                let name = name.ok().and_then(|name| text(&name).ok());
                let name = name.filter(|name| is_env(name));
                let name = name.ok_or(".secrets: expected names of A-Z, a-z, 0-9 and _")?;
                secrets.push(name.into());
            }
        }
        _ => return Err(".secrets: expected a list of names".to_owned()),
    }
    Ok(McpServer {
        name: name.into(),
        cmd,
        env,
        secrets,
    })
}

/// A URL that is safe to send a key to: `https`, or `http` to this machine only.
pub(crate) fn base_url(text: &str) -> Result<Box<str>, &'static str> {
    let url = Url::parse(text).map_err(|_| "not a URL")?;
    let local = match url.host() {
        Some(Host::Domain(host)) => host == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err("has no host"),
    };
    match url.scheme() {
        "https" => {}
        "http" if local => {}
        _ => return Err("must be https, or http on localhost"),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("must not hold a user or password");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("must not hold `?` or `#`");
    }
    Ok(String::from(url).into())
}

/// `provider/model-id`, split at the first `/`: the id can hold more of them.
pub(crate) fn model(text: &str, providers: &[ProviderRecord]) -> Result<EntityParams, String> {
    let (name, id) = text
        .split_once('/')
        .ok_or("expected \"provider/model-id\"")?;
    check_model_id(id).map_err(|why| format!("the model id {why}"))?;
    let record = providers
        .iter()
        .find(|record| record.name.as_str() == name)
        .ok_or_else(|| format!("{} names no declared provider", quoted(text)))?;
    Ok(EntityParams {
        provider: record.name.clone(),
        model: id.into(),
        generation: Generation::default(),
    })
}

/// The rule for a bare model id.
pub(crate) fn check_model_id(id: &str) -> Result<(), String> {
    let ok = (1..=MODEL_ID_MAX).contains(&id.len())
        && !id.contains(|c: char| c.is_whitespace() || c.is_control());
    if ok {
        Ok(())
    } else {
        Err(format!("must be 1-{MODEL_ID_MAX} bytes with no space"))
    }
}

/// Warns about each key of `table` not in `known`, so a typo is not silent. Functions are helpers and pass.
fn unknown_keys(
    table: &Table,
    path: &str,
    known: &[&str],
    warn: &mut impl FnMut(String),
) -> mlua::Result<()> {
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let is_known = text(&key).is_ok_and(|key| known.contains(&key.as_str()));
        if !is_known && !value.is_function() {
            warn(format!("{path}{}: unknown key", shown(&key)));
        }
    }
    Ok(())
}

/// The value as UTF-8 text, or what it is instead.
fn text(value: &Value) -> Result<String, String> {
    match value {
        Value::Nil => Err("missing".to_owned()),
        Value::String(s) => match s.to_str() {
            Ok(s) => Ok(s.to_owned()),
            Err(_) => Err("not UTF-8 text".to_owned()),
        },
        other => Err(format!("expected a string, got {}", other.type_name())),
    }
}

/// A key as shown in a path: bare when it is a plain word, else quoted.
pub(crate) fn shown(key: &Value) -> String {
    match text(key) {
        Ok(key)
            if key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') =>
        {
            key.chars().take(SHOWN_MAX).collect()
        }
        Ok(key) => quoted(&key),
        Err(_) => format!("[{}]", key.type_name()),
    }
}

/// `text` cut short and escaped, so it cannot break the line or the terminal.
fn quoted(text: &str) -> String {
    format!("{:?}", text.chars().take(SHOWN_MAX).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(lua: &str) -> (Sections, Vec<String>) {
        let mut warnings = Vec::new();
        let sections = crate::eval::run(lua, |env| read(env, &mut warnings)).unwrap();
        (sections, warnings)
    }

    #[test]
    fn blocks_and_model_become_records_and_defaults() {
        let (sections, warnings) = parse(
            r#"
            local function url(host) return "https://" .. host .. "/v1" end
            providers.router = { dialect = "chat-completions", base_url = url("r.test") }
            providers["local"] = { dialect = "chat-completions", base_url = "http://localhost:11434/v1" }
            model = "router/vendor/m-1"
            "#,
        );

        assert!(warnings.is_empty(), "{warnings:?}");
        let urls: Vec<_> = sections
            .providers
            .iter()
            .map(|r| (r.name.as_str(), &*r.base_url))
            .collect();
        assert_eq!(
            urls,
            [
                ("local", "http://localhost:11434/v1"),
                ("router", "https://r.test/v1")
            ]
        );
        let Defaults::Ready(params) = sections.defaults else {
            panic!("model is set");
        };
        assert_eq!(params.provider.as_str(), "router");
        assert_eq!(&*params.model, "vendor/m-1");
    }

    #[test]
    fn a_bad_block_is_skipped_and_named() {
        let with_url = |url: &str| {
            format!("providers.p = {{ dialect = 'chat-completions', base_url = '{url}' }}")
        };
        for (lua, want) in [
            ("providers = 1".to_owned(), "providers: expected a table"),
            (
                "providers.p = 1".to_owned(),
                "providers.p: expected a table",
            ),
            (
                "providers.P = {}".to_owned(),
                "providers.P: provider name must",
            ),
            (
                "providers.p = {}".to_owned(),
                "providers.p.dialect: missing",
            ),
            (
                "providers.p = { dialect = 'x' }".to_owned(),
                "providers.p.dialect: expected one of",
            ),
            (with_url("x.test"), "providers.p.base_url: not a URL"),
            (
                with_url("http://x.test"),
                "providers.p.base_url: must be https",
            ),
            (
                with_url("http://localhost@x.test"),
                "providers.p.base_url: must be https",
            ),
            (
                with_url("https://u:pw@x.test"),
                "providers.p.base_url: must not hold a user",
            ),
            (
                with_url("https://x.test?key=1"),
                "providers.p.base_url: must not hold `?`",
            ),
        ] {
            let (sections, warnings) = parse(&lua);
            assert!(sections.providers.is_empty(), "{lua}");
            let [warning] = warnings.as_slice() else {
                panic!("{lua}: {warnings:?}");
            };
            assert!(
                warning.starts_with(&format!("init.lua: {want}")),
                "{lua}: {warning}"
            );
        }
    }

    #[test]
    fn a_limit_is_a_whole_number_in_its_range() {
        let limit = |lua: &str| {
            let (sections, warnings) = parse(lua);
            (sections.limits.auto_compaction_limit, warnings.concat())
        };
        assert_eq!(limit(""), (150_000, String::new()));
        assert_eq!(
            limit("limits.auto_compaction_limit = 30000"),
            (30_000, String::new())
        );
        for (lua, want) in [
            ("limits = 5", "limits: expected a table"),
            ("limits.auto = 5", "limits.auto: unknown key"),
            (
                "limits.auto_compaction_limit = 9999",
                "from 10000 to 2000000",
            ),
            ("limits.auto_compaction_limit = 5000000000", "from 10000 to"),
            (
                "limits.auto_compaction_limit = '30000'",
                "expected a whole number",
            ),
        ] {
            let (value, warning) = limit(lua);
            assert_eq!(value, 150_000, "{lua}");
            assert!(warning.contains(want), "{lua}: {warning}");
        }
    }

    #[test]
    fn a_bad_model_or_key_warns() {
        for (lua, want) in [
            ("model = 5", "model: expected a string"),
            ("model = 'm1'", "model: expected \"provider/model-id\""),
            ("model = 'p/'", "model: the model id must"),
            ("model = 'p/m\\27[0m'", "model: the model id must"),
            ("model = 'p/m'", "model: \"p/m\" names no declared provider"),
            ("modle = 'p/m'", "modle: unknown key"),
        ] {
            let (sections, warnings) = parse(lua);
            assert_eq!(sections.defaults, Defaults::Unset, "{lua}");
            let [warning] = warnings.as_slice() else {
                panic!("{lua}: {warnings:?}");
            };
            assert!(
                warning.starts_with(&format!("init.lua: {want}")),
                "{lua}: {warning}"
            );
        }
    }
}
