//! Wire the adapters into a running agent. The one place that names concrete types.

use std::{env, path::Path, sync::Arc};

use anyhow::{Context as _, bail};
use lazyrig_agent::{Adapters, Agent, Rig, Setup};
use lazyrig_auth::Auth;
use lazyrig_config::{Config, Defaults, INIT_FILE};
use lazyrig_context::SessionContext;
use lazyrig_core::{
    event::Event, prompt::Retry, provider::EntityParams, scope::Scope, time::Timeouts,
};
use lazyrig_disk::paths;
use lazyrig_providers::Client;
use lazyrig_store::{Session, Store};
use lazyrig_ticker::Ticker;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Event slots between the agents and the frontend.
const EVENTS: usize = 256;

/// A started session: its agent, the events it sends, the header line and its stored side.
pub(crate) struct Booted {
    pub agent: Agent,
    pub events: mpsc::Receiver<Event>,
    pub header: String,
    /// Close it after the agent.
    pub session: Arc<Session>,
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
/// Fails when home, the config or the project's data cannot be used, or when no usable model is set.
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
    let cwd = env::current_dir().context("cannot read the current folder")?;
    let session = Store::open(&paths::project(&cwd)?)?.new_session(&params)?;
    Ok(start(
        Adapters {
            models: Arc::new(client),
            settings: Arc::new(config),
            clock: Arc::new(Ticker::new(Timeouts::default)),
        },
        session,
        params,
        root,
    ))
}

/// Start the session agent on these adapters.
fn start(
    adapters: Adapters,
    session: Session,
    params: EntityParams,
    root: &CancellationToken,
) -> Booted {
    let (events_tx, events) = mpsc::channel(EVENTS);
    let rig = Rig::new(adapters, events_tx);

    let header = format!(
        "lazyrig {} · {}/{}",
        env!("CARGO_PKG_VERSION"),
        params.provider,
        params.model
    );

    let session = Arc::new(session);
    let setup = Setup {
        scope: Scope::Session,
        params,
        ledger: Arc::clone(&session) as _,
        ctx: Box::new(SessionContext::new(Arc::clone(&session))),
    };
    let agent = Agent::start_session(rig, setup, root);
    Booted {
        agent,
        events,
        header,
        session,
    }
}

#[cfg(test)]
mod tests {
    use lazyrig_core::{ledger::Role, provider::ProviderName, secret::Secret};
    use lazyrig_disk::paths::Project;
    use lazyrig_ports::{CredentialSource, Credentials, KeyFuture};
    use lazyrig_tui::plain;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_string_contains, header, method},
    };

    use super::*;
    use crate::control;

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
    async fn a_chat_runs_from_typed_lines_to_the_screen_and_the_store() {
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
        let store = Store::open(&Project {
            home: home.path().to_path_buf(),
            dir: home.path().to_path_buf(),
            key: "p-1".into(),
        })
        .unwrap();
        let session = store.new_session(&params).unwrap();
        let adapters = Adapters {
            models: Arc::new(client),
            settings: Arc::new(config),
            clock: Arc::new(Ticker::new(Timeouts::default)),
        };
        let Booted {
            agent,
            events,
            header,
            session,
        } = start(adapters, session, params, &root);
        let options = plain::Options {
            header,
            usage: true,
        };
        let (commands, commands_rx) = mpsc::channel(4);
        let control = tokio::spawn(control::run(agent, commands_rx));
        let mut out = Vec::new();

        let end = plain::run_on(&options, commands, events, &b"hi\nmore\n"[..], &mut out).await;

        control.await.unwrap().unwrap();
        assert!(!end.last_failed);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "first answer\nsecond answer\n"
        );
        let lines = session.lines_after(0).unwrap();
        let stored: Vec<_> = lines.iter().map(|l| (l.role, l.content.as_str())).collect();
        assert_eq!(
            stored,
            [
                (Role::User, "hi"),
                (Role::Assistant, "first answer"),
                (Role::User, "more"),
                (Role::Assistant, "second answer"),
            ]
        );
    }
}
