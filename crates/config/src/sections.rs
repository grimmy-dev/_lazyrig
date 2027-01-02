//! The providers and the MCP servers: which entries pass. Reads the lua tables; keeps none of them.

use lazyrig_core::{
    mcp::{McpServer, is_server_name},
    provider::{Dialect, EntityParams, Generation, ProviderName, ProviderRecord},
};
use mlua::{Table, Value};
use url::{Host, Url};

/// Longest model id, in bytes.
const MODEL_ID_MAX: usize = 128;
/// Longest key or model shown in a warning, in chars.
const SHOWN_MAX: usize = 64;
/// Keys of one MCP server.
const SERVER_KEYS: [&str; 4] = ["cmd", "env", "name", "secrets"];
/// Keys of one provider block.
const PROVIDER_KEYS: [&str; 2] = ["base_url", "dialect"];

/// The `providers` blocks. A bad one is skipped with one warning.
pub(crate) fn providers(
    blocks: Value,
    warn: &mut impl FnMut(String),
) -> mlua::Result<Vec<ProviderRecord>> {
    let blocks = match blocks {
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
    // Lua gives them in no fixed order.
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
pub(crate) fn servers(list: Value, warn: &mut impl FnMut(String)) -> mlua::Result<Vec<McpServer>> {
    let list = match list {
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
pub(crate) fn text(value: &Value) -> Result<String, String> {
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
    use lazyrig_ports::Settings;

    use crate::{Config, Defaults, files::File};

    fn parse(lua: &str) -> (Config, Vec<String>) {
        let config = Config::of(&[(File::Plugins, lua)]);
        let warnings = config.warnings().to_vec();
        (config, warnings)
    }

    #[test]
    fn blocks_and_model_become_records_and_defaults() {
        let blocks = r#"
            providers.router = { dialect = "chat-completions", base_url = "https://r.test/v1" }
            providers["local"] = { dialect = "chat-completions", base_url = "http://localhost:11434/v1" }
            "#;
        let model = "local id = 'm-1' defaults.model = 'router/vendor/' .. id";
        let config = Config::of(&[(File::Plugins, blocks), (File::Init, model)]);

        assert!(config.warnings().is_empty(), "{:?}", config.warnings());
        let providers = config.providers();
        let urls: Vec<_> = providers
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
        let Defaults::Ready(params) = config.defaults() else {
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
            let (config, warnings) = parse(&lua);
            assert!(config.providers().is_empty(), "{lua}");
            let [warning] = warnings.as_slice() else {
                panic!("{lua}: {warnings:?}");
            };
            assert!(
                warning.starts_with(&format!("plugins.lua: {want}")),
                "{lua}: {warning}"
            );
        }
    }

    #[test]
    fn a_bad_model_or_key_warns() {
        for (lua, want) in [
            ("defaults.model = 5", "1: defaults.model: expected a string"),
            (
                "defaults.model = 'm1'",
                "1: defaults.model: expected provider/model-id",
            ),
            (
                "defaults.model = 'p/'",
                "1: defaults.model: the model id must",
            ),
            (
                "defaults.model = 'p/m\\27[0m'",
                "1: defaults.model: the model id must",
            ),
            (
                "defaults.model = 'p/m'",
                "1: defaults.model: names no declared provider",
            ),
            ("modle = 'p/m'", " modle: unknown key"),
        ] {
            let config = Config::of(&[(File::Init, lua)]);
            assert_eq!(*config.defaults(), Defaults::Unset, "{lua}");
            let [warning] = config.warnings() else {
                panic!("{lua}: {:?}", config.warnings());
            };
            assert!(
                warning.starts_with(&format!("init.lua:{want}")),
                "{lua}: {warning}"
            );
        }
    }
}
