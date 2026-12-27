//! Wire the adapters into a running agent. The one place that names concrete types.

use std::{path::Path, sync::Arc};

use anyhow::bail;
use lazyrig_agent::{Adapters, Agent, Rig, Setup};
use lazyrig_auth::Auth;
use lazyrig_config::{Config, Defaults, INIT_FILE};
use lazyrig_core::{event::Event, prompt::Retry, provider::EntityParams, scope::Scope};
use lazyrig_disk::paths;
use lazyrig_ports::{Models, Settings};
use lazyrig_providers::Client;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::testkit::{Memory, MemoryContext};

/// Event slots between the agents and the frontend.
const EVENTS: usize = 256;

/// A started session: its agent, the events it sends and the header line.
pub(crate) struct Booted {
    pub agent: Agent,
    pub events: mpsc::Receiver<Event>,
    pub header: String,
}

/// Read the config in `home`. Its warnings go to stderr.
///
/// # Errors
/// Fails when the config cannot be read.
pub(crate) fn config(home: &Path) -> anyhow::Result<Config> {
    let config = Config::load(home)?;
    for warning in config.warnings() {
        eprintln!("config: {warning}");
    }
    Ok(config)
}

/// Start one session on the model set in the config.
///
/// # Errors
/// Fails when home or the config cannot be read, or when no usable model is set.
pub(crate) fn boot(root: &CancellationToken) -> anyhow::Result<Booted> {
    let home = paths::ensure_home()?;
    let config = config(&home)?;
    let Defaults::Ready(params) = config.defaults().clone() else {
        bail!(
            "no model is set. Declare a provider and a model in {}:\n\n  \
             providers.<name> = {{ dialect = \"chat-completions\", base_url = \"https://...\" }}\n  \
             model = \"<name>/<model id>\"",
            home.join(INIT_FILE).display()
        );
    };

    let client = Client::new(Arc::new(Auth::new()), Retry::default())?;
    Ok(start(Arc::new(config), Arc::new(client), params, root))
}

/// Start the session agent on these adapters.
fn start(
    settings: Arc<dyn Settings>,
    models: Arc<dyn Models>,
    params: EntityParams,
    root: &CancellationToken,
) -> Booted {
    let (events_tx, events) = mpsc::channel(EVENTS);
    let rig = Rig::new(Adapters { models, settings }, events_tx);

    let header = format!(
        "lazyrig {} · {}/{}",
        env!("CARGO_PKG_VERSION"),
        params.provider,
        params.model
    );

    let memory = Memory::default();
    let setup = Setup {
        scope: Scope::Session,
        params,
        ledger: Arc::new(memory.clone()),
        ctx: Box::new(MemoryContext::new(memory)),
    };
    let agent = Agent::start_session(rig, setup, root);
    Booted {
        agent,
        events,
        header,
    }
}

#[cfg(test)]
mod tests {
    use lazyrig_core::{event::EventKind, provider::ProviderName, secret::Secret, status::Status};
    use lazyrig_ports::{CredentialSource, Credentials, KeyFuture};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_string_contains, header, method},
    };

    use super::*;

    /// Gives every provider the key `k`.
    #[derive(Clone, Copy)]
    struct OneKey;

    impl Credentials for OneKey {
        fn source(&self, _: &ProviderName) -> Arc<dyn CredentialSource> {
            Arc::new(*self)
        }
    }

    impl CredentialSource for OneKey {
        fn value(&self) -> KeyFuture<'_> {
            Box::pin(async { Ok(Arc::new(Secret::new("k".to_owned()))) })
        }
    }

    fn reply(text: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_string(format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
        ))
    }

    #[tokio::test]
    async fn a_lua_block_reaches_the_provider_and_the_second_turn_knows_the_first() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(header("authorization", "Bearer k"))
            .and(body_string_contains("first answer"))
            .respond_with(reply("second answer"))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(body_string_contains("\"model\":\"m1\""))
            .respond_with(reply("first answer"))
            .mount(&server)
            .await;
        let home = tempfile::tempdir().unwrap();
        let init = format!(
            "providers.p = {{ dialect = 'chat-completions', base_url = '{}' }}\nmodel = 'p/m1'",
            server.uri()
        );
        std::fs::write(home.path().join(INIT_FILE), init).unwrap();
        let config = Config::load(home.path()).unwrap();
        let Defaults::Ready(params) = config.defaults().clone() else {
            panic!("{:?}", config.warnings());
        };
        let client = Client::new(Arc::new(OneKey), Retry::default()).unwrap();
        let root = CancellationToken::new();
        let mut booted = start(Arc::new(config), Arc::new(client), params, &root);

        for (line, want) in [("hi", "first answer"), ("more", "second answer")] {
            booted.agent.send(line.to_owned()).unwrap();
            let mut text = String::new();
            let status = loop {
                match booted.events.recv().await.unwrap().kind {
                    EventKind::Text(delta) => text.push_str(&delta),
                    EventKind::TurnEnd { status } => break status,
                    _ => {}
                }
            };
            assert_eq!((text.as_str(), status), (want, Status::Closed));
        }
        booted.agent.close().await.unwrap();
    }
}
