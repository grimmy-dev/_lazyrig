//! The provider registry: static JSON files, one per provider, that say where a provider lives.

use std::time::Duration;

use lazyrig_core::provider::{Dialect, ProviderName};
use reqwest::StatusCode;
use serde::Deserialize;

/// Record version this build reads. Also the first part of each path.
const SCHEMA: u16 = 1;
/// Most bytes of one record.
const RECORD_MAX: usize = 64 << 10;
/// Longest wait for one record.
const FETCH_MAX: Duration = Duration::from_secs(15);

/// One provider as the registry describes it. The config crate checks `base_url` and `default_model`.
#[derive(Debug)]
pub struct RegistryRecord {
    /// The name that was asked for.
    pub name: ProviderName,
    /// Wire format it speaks.
    pub dialect: Dialect,
    /// API root URL.
    pub base_url: String,
    /// Bare model id to start with.
    pub default_model: String,
}

/// Why the registry gave no record.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    /// The registry has no such provider.
    #[error("the registry has no provider {0}")]
    Unknown(ProviderName),
    /// No answer, or not a good one.
    #[error("the registry did not answer: {0}")]
    Unreachable(String),
    /// The record is not one this build can use.
    #[error("the registry record for {0} {1}")]
    BadRecord(ProviderName, &'static str),
}

/// A record as sent.
#[derive(Deserialize)]
struct Wire {
    schema: u16,
    name: String,
    dialect: String,
    base_url: String,
    default_model: String,
}

/// Gets the record of `name` from the registry at `base`.
///
/// # Errors
/// See [`RegistryError`].
pub async fn fetch(base: &str, name: &ProviderName) -> Result<RegistryRecord, RegistryError> {
    let url = format!("{}/v{SCHEMA}/providers/{name}", base.trim_end_matches('/'));
    let get = async {
        let http = reqwest::Client::builder().timeout(FETCH_MAX).build()?;
        http.get(url).send().await
    };
    let mut resp = get.await.map_err(unreachable)?;
    match resp.status() {
        StatusCode::NOT_FOUND => return Err(RegistryError::Unknown(name.clone())),
        status if !status.is_success() => {
            return Err(RegistryError::Unreachable(format!("HTTP {status}")));
        }
        _ => {}
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(unreachable)? {
        if body.len() + chunk.len() > RECORD_MAX {
            let why = "is larger than 64 KiB";
            return Err(RegistryError::BadRecord(name.clone(), why));
        }
        body.extend_from_slice(&chunk);
    }
    parse(name, &body)
}

/// `without_url`: the registry URL can hold a password.
fn unreachable(err: reqwest::Error) -> RegistryError {
    RegistryError::Unreachable(err.without_url().to_string())
}

/// Checks a record against the name that was asked for.
fn parse(name: &ProviderName, body: &[u8]) -> Result<RegistryRecord, RegistryError> {
    let bad = |why| RegistryError::BadRecord(name.clone(), why);
    let wire: Wire = serde_json::from_slice(body).map_err(|_| bad("does not parse"))?;
    if wire.schema != SCHEMA {
        return Err(bad("needs another lazyrig version"));
    }
    if wire.name != name.as_str() {
        return Err(bad("names another provider"));
    }
    let dialect = wire
        .dialect
        .parse()
        .map_err(|_| bad("uses a dialect this lazyrig does not speak"))?;
    Ok(RegistryRecord {
        name: name.clone(),
        dialect,
        base_url: wire.base_url,
        default_model: wire.default_model,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_record_passes() {
        let name: ProviderName = "p".parse().unwrap();
        let record = |schema: u16, name: &str, dialect: &str| {
            serde_json::json!({
                "schema": schema, "name": name, "dialect": dialect,
                "base_url": "https://p.test", "default_model": "m1", "models": []
            })
            .to_string()
        };

        let good = parse(&name, record(1, "p", "chat-completions").as_bytes()).unwrap();
        assert_eq!(good.base_url, "https://p.test");

        for body in [
            record(2, "p", "chat-completions"),
            record(1, "q", "chat-completions"),
            record(1, "p", "new-dialect"),
            "{}".to_owned(),
        ] {
            let got = parse(&name, body.as_bytes());
            assert!(matches!(got, Err(RegistryError::BadRecord(..))), "{body}");
        }
    }
    #[tokio::test]
    async fn an_oversized_record_is_refused_not_cut() {
        let server = wiremock::MockServer::start().await;
        let mut body = serde_json::json!({
            "schema": 1, "name": "p", "dialect": "chat-completions",
            "base_url": "https://p.test", "default_model": "m1"
        })
        .to_string();
        // Cut at the limit, this is a valid record.
        body.push_str(&" ".repeat(RECORD_MAX - body.len()));
        body.push_str("junk");
        wiremock::Mock::given(wiremock::matchers::path("/v1/providers/p"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;

        let got = fetch(&server.uri(), &"p".parse().unwrap()).await;

        assert!(matches!(got, Err(RegistryError::BadRecord(..))), "{got:?}");
    }
}
