//! Wire the adapters into a running agent. The one place that names concrete types.

use std::{path::Path, process, sync::Arc, time::Instant};

use anyhow::bail;
use lazyrig_agent::{Adapters, Agent, Rig, Setup};
use lazyrig_auth::Auth;
use lazyrig_config::{Config, Defaults, INIT_FILE, Limits};
use lazyrig_context::SessionContext;
use lazyrig_core::{
    event::Event, prompt::Retry, provider::EntityParams, scope::Scope, time::Timeouts,
};
use lazyrig_disk::paths::Project;
use lazyrig_ports::{Clock, Settings};
use lazyrig_providers::Client;
use lazyrig_store::{Session, SessionId, Store, StoreError};
use lazyrig_ticker::Ticker;
use lazyrig_tools::Tools;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::setup;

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

/// Read the config in `home`, with the instructions and permissions of `project` when there is one. Its warnings
/// go to stderr.
///
/// # Errors
/// Fails when the config cannot be read.
pub(crate) fn config(home: &Path, project: Option<&Project>) -> anyhow::Result<Config> {
    let config = Config::load(home, project)?;
    for warning in config.warnings() {
        eprintln!("config: {warning}");
    }
    Ok(config)
}

/// Start a session of `project`, or go on with `resume`, on the model set in the config. With no provider at all it
/// asks for one first. `started` is when the
/// process began.
///
/// # Errors
/// Fails when the config or the project's data cannot be used, when no usable model is set, or when the session to
/// go on with is not there or open elsewhere.
pub(crate) async fn boot(
    project: &Project,
    resume: Option<SessionId>,
    root: &CancellationToken,
    started: Instant,
) -> anyhow::Result<Booted> {
    let before = started.elapsed();
    let mut config = self::config(&project.home, Some(project))?;
    if setup::is_needed(&config) {
        setup::run(&project.home).await?;
        config = self::config(&project.home, Some(project))?;
    }
    let Defaults::Ready(params) = config.defaults().clone() else {
        bail!(
            "no model is set. Declare a provider and a model in {}:\n\n  \
             providers.<name> = {{ dialect = \"chat-completions\", base_url = \"https://...\" }}\n  \
             model = \"<name>/<model id>\"",
            project.home.join(INIT_FILE).display()
        );
    };

    let config_done = started.elapsed();
    let client = Client::new(Arc::new(Auth::new()), Retry::default())?;
    let client_done = started.elapsed();
    let store = Store::open(project)?;
    let session = match resume {
        None => store.new_session(&params)?,
        // On the model of now: the old one can be gone.
        Some(id) => match store.resume(id, &params) {
            Err(e @ StoreError::NotFound(_)) => bail!("{e}. `lazyrig -r` lists them"),
            resumed => resumed?,
        },
    };
    let session = Arc::new(session);
    let ready = started.elapsed();
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        pid = process::id(),
        session = %session.id(),
        resumed = resume.is_some(),
        instructions = config.system().len(),
        provider = %params.provider,
        model = &*params.model,
        ?before,
        config = ?config_done.saturating_sub(before),
        client = ?client_done.saturating_sub(config_done),
        store = ?ready.saturating_sub(client_done),
        ?ready,
        "start"
    );
    let clock: Arc<dyn Clock> = Arc::new(Ticker::new(Timeouts::default));
    let limits = config.limits();
    let mut booted = start(
        Adapters {
            models: Arc::new(client),
            settings: Arc::new(config),
            tools: Arc::new(Tools::new(
                project.dir.clone(),
                Arc::clone(&clock),
                Arc::clone(&session),
            )),
            clock,
        },
        session,
        params,
        limits,
        root,
    );
    if resume.is_some() {
        booted.header.push_str(" · resumed");
    }
    Ok(booted)
}

/// Start the session agent on these adapters.
fn start(
    adapters: Adapters,
    session: Arc<Session>,
    params: EntityParams,
    limits: Limits,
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

    let setup = Setup {
        scope: Scope::Session,
        params,
        ledger: Arc::clone(&session) as _,
        ctx: Box::new(SessionContext::new(
            Arc::clone(&session),
            limits.auto_compaction_limit,
        )),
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
    use std::fs;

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

    /// Gives every provider the same key.
    #[derive(Clone, Copy)]
    struct OneKey;

    impl Credentials for OneKey {
        fn source(&self, _: &ProviderName) -> Arc<dyn CredentialSource> {
            Arc::new(*self)
        }
    }

    impl CredentialSource for OneKey {
        fn value(&self) -> KeyFuture<'_> {
            Box::pin(async { Ok(Arc::new(Secret::new("key-4417".to_owned()))) })
        }
    }

    fn reply(text: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_string(format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
        ))
    }

    /// A model that reads `note.txt`, answers from it, and then knows its own first answer.
    async fn mount_replies(server: &MockServer) {
        Mock::given(method("POST"))
            .and(header("authorization", "Bearer key-4417"))
            .and(body_string_contains("first answer"))
            .respond_with(reply("second answer"))
            .with_priority(1)
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(body_string_contains("note from the file"))
            .respond_with(reply("first answer"))
            .with_priority(2)
            .mount(server)
            .await;
        let call = r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"read_file","arguments":"{\"path\":\"note.txt\"}"}}]},"finish_reason":"tool_calls"}]}"#;
        Mock::given(method("POST"))
            .and(body_string_contains("\"model\":\"m1\""))
            .and(body_string_contains("rule of this project"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(format!("{call}\n\ndata: [DONE]\n\n")),
            )
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn a_chat_reaches_the_screen_and_the_store_and_its_text_stays_out_of_the_log() {
        let server = MockServer::start().await;
        mount_replies(&server).await;
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("note.txt"), "note from the file").unwrap();
        fs::write(home.path().join("AGENTS.md"), "rule of this project").unwrap();
        let log_path = home.path().join("log");
        let log = tracing_subscriber::fmt()
            .with_env_filter("warn,lazyrig=trace")
            .with_writer(Arc::new(fs::File::create(&log_path).unwrap()))
            .with_ansi(false)
            .finish();
        let _log = tracing::subscriber::set_default(log);
        let init = format!(
            "providers.p = {{ dialect = 'chat-completions', base_url = '{}' }}\nmodel = 'p/m1'",
            server.uri()
        );
        fs::write(home.path().join(INIT_FILE), init).unwrap();
        let project = Project {
            home: home.path().to_path_buf(),
            dir: home.path().to_path_buf(),
            key: "p-1".into(),
        };
        let config = Config::load(home.path(), Some(&project)).unwrap();
        let Defaults::Ready(params) = config.defaults().clone() else {
            panic!("{:?}", config.warnings());
        };
        let client = Client::new(Arc::new(OneKey), Retry::default()).unwrap();
        let root = CancellationToken::new();
        let store = Store::open(&project).unwrap();
        let session = Arc::new(store.new_session(&params).unwrap());
        let clock: Arc<dyn Clock> = Arc::new(Ticker::new(Timeouts::default));
        let adapters = Adapters {
            models: Arc::new(client),
            settings: Arc::new(config),
            tools: Arc::new(Tools::new(
                home.path().canonicalize().unwrap(),
                Arc::clone(&clock),
                Arc::clone(&session),
            )),
            clock,
        };
        let Booted {
            agent,
            events,
            header,
            session,
        } = start(adapters, session, params, Limits::default(), &root);
        let options = plain::Options {
            header,
            usage: true,
            yes: false,
        };
        let (commands, commands_rx) = mpsc::channel(4);
        let control = tokio::spawn(control::run(agent, commands_rx));
        let mut out = Vec::new();

        let end = plain::run_on(
            &options,
            commands,
            events,
            &b"first question\nsecond question\n"[..],
            plain::Answers::Terminal(|| Err(std::io::ErrorKind::NotFound.into())),
            &mut out,
        )
        .await;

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
                (Role::User, "first question"),
                (Role::Assistant, "first answer"),
                (Role::User, "second question"),
                (Role::Assistant, "second answer"),
            ]
        );

        let log = fs::read_to_string(&log_path).unwrap();
        assert!(
            log.contains("tool call tool=\"read_file\" failed=false"),
            "{log}"
        );
        let conv = "turn{scope=session conv=c0000001}";
        for line in ["model request provider=p", "turn ended status=Closed"] {
            let found = log.lines().any(|l| l.contains(conv) && l.contains(line));
            assert!(found, "{line}: {log}");
        }
        for private in ["question", "answer", "note", "key-4417", "rule of"] {
            assert!(!log.contains(private), "{private}: {log}");
        }
    }
}
