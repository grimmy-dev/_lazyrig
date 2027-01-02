//! Wire the adapters into a running agent. The one place that names concrete types.

use std::{path::Path, process, sync::Arc, time::Instant};

use anyhow::bail;
use lazyrig_agent::{Adapters, Agent, Rig, Setup};
use lazyrig_auth::Auth;
use lazyrig_config::{Config, Defaults, INIT_FILE, init_path, plugins_path};
use lazyrig_context::SessionContext;
use lazyrig_core::{prompt::Retry, provider::EntityParams, scope::Scope};
use lazyrig_disk::paths::{self, Project};
use lazyrig_mcp::Servers;
use lazyrig_ports::{Clock, Settings};
use lazyrig_providers::Client;
use lazyrig_skills::Skills;
use lazyrig_store::{Session, SessionId, Store, StoreError};
use lazyrig_ticker::Ticker;
use lazyrig_tools::{Tools, WITH_RULES};
use lazyrig_tui::protocol::Opened;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{setup, subagents::Subagents};

/// Event slots between the agents and the frontend.
const EVENTS: usize = 256;

/// What every session of this run shares.
pub(crate) struct Host {
    pub project: Project,
    pub config: Arc<Config>,
    client: Arc<Client>,
    pub store: Store,
    /// The skill files. What a session has loaded is in its [`Session`].
    pub skills: Skills,
    /// The MCP servers. They outlive a session, so a change of session does not start them again.
    pub servers: Arc<Servers>,
    /// What a session starts on.
    params: EntityParams,
    root: CancellationToken,
}

/// An open session: its agent, its stored side and what it runs on.
pub(crate) struct Open {
    pub agent: Agent,
    /// Close it after the agent.
    pub session: Arc<Session>,
    pub params: EntityParams,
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
    for tool in unknown_tools(&config) {
        let known = WITH_RULES.join(", ");
        eprintln!("config: {INIT_FILE}: permissions: no rule works for {tool:?}, only for {known}");
    }
    Ok(config)
}

/// What the user's rules name and is no tool that takes one.
fn unknown_tools(config: &Config) -> impl Iterator<Item = &str> {
    let tools = config.ruled_tools();
    tools.filter(|tool| !WITH_RULES.contains(tool))
}

/// The config for a session of `project`.
///
/// # Errors
/// Fails when the config or one of the user's rules cannot be read.
fn with_rules(project: &Project) -> anyhow::Result<Config> {
    let config = config(&project.home, Some(project))?;
    // Its warning says where.
    if config.misses_rules() || unknown_tools(&config).next().is_some() {
        bail!(
            "a rule in {INIT_FILE} cannot be read, and it could be one that forbids something. No session starts \
             until you fix it"
        );
    }
    Ok(config)
}

/// Read the config and open the data of `project`. With no provider at all it asks for one first. `started` is when
/// the process began.
///
/// # Errors
/// Fails when the config or the project's data cannot be used, or when no usable model is set.
pub(crate) async fn boot(
    project: &Project,
    root: &CancellationToken,
    started: Instant,
) -> anyhow::Result<Host> {
    let before = started.elapsed();
    let mut config = with_rules(project)?;
    if setup::is_needed(&config) {
        setup::run(&project.home).await?;
        config = with_rules(project)?;
    }
    let Defaults::Ready(params) = config.defaults().clone() else {
        bail!(
            "no model is set. Declare a provider in {}:\n\n  \
             providers.<name> = {{ dialect = \"chat-completions\", base_url = \"https://...\" }}\n\n\
             and a model in {}:\n\n  \
             defaults.model = \"<name>/<model id>\"",
            plugins_path(&project.home).display(),
            init_path(&project.home).display()
        );
    };

    let config_done = started.elapsed();
    let auth = Arc::new(Auth::new());
    let client = Client::new(Arc::clone(&auth) as _, Retry::default())?;
    let client_done = started.elapsed();
    let store = Store::open(project)?;
    let skills = Skills::at(&project.home);
    if let Some(Err(e)) = paths::user_home().map(|home| skills.link_shared(&home)) {
        // The session works without them.
        tracing::warn!("the shared skills are not linked: {e}");
    }
    let ready = started.elapsed();
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        pid = process::id(),
        instructions = config.system().len(),
        ?before,
        config = ?config_done.saturating_sub(before),
        client = ?client_done.saturating_sub(config_done),
        store = ?ready.saturating_sub(client_done),
        ?ready,
        "start"
    );
    let timeouts = config.timeouts();
    let clock = Arc::new(Ticker::new(move || timeouts));
    let servers = Servers::new(config.servers().to_vec(), auth, clock, project.dir.clone());
    Ok(Host {
        servers,
        project: project.clone(),
        config: Arc::new(config),
        client: Arc::new(client),
        store,
        skills,
        params,
        root: root.clone(),
    })
}

impl Host {
    /// Start a new session, or go on with `resume`, on the model set in the config. Gives what its frontend needs
    /// too.
    ///
    /// # Errors
    /// Fails when the session cannot be written, or when the one to go on with is not there or open elsewhere.
    pub(crate) fn open(&self, resume: Option<SessionId>) -> Result<(Open, Opened), StoreError> {
        let params = self.params.clone();
        let session = Arc::new(match resume {
            None => self.store.new_session(&params)?,
            // On the model of now: the old one can be gone.
            Some(id) => self.store.resume(id, &params)?,
        });
        tracing::info!(
            session = %session.id(),
            resumed = resume.is_some(),
            provider = %params.provider,
            model = &*params.model,
            "session opened"
        );

        // Each session has its own clock and tools: nothing of one can end up in the next.
        let timeouts = self.config.timeouts();
        let clock: Arc<dyn Clock> = Arc::new(Ticker::new(move || timeouts));
        let web_timeout = self.config.web_timeout();
        let mut tools = Tools::new(
            &self.project,
            Arc::clone(&clock),
            Arc::clone(&session),
            web_timeout,
        );
        // With no server its two tools would only cost tokens.
        let servers = (!self.config.servers().is_empty()).then(|| Arc::clone(&self.servers));
        if let Some(servers) = &servers {
            tools = tools.with_servers(Arc::clone(servers));
        }
        let limit = self.config.auto_compact_at();
        let children = Subagents {
            project: self.project.clone(),
            session: Arc::clone(&session),
            clock: Arc::clone(&clock),
            servers,
            limit,
            web_timeout,
        };
        let adapters = Adapters {
            models: Arc::clone(&self.client) as _,
            settings: Arc::clone(&self.config) as _,
            tools: Arc::new(tools),
            clock,
            // With none allowed their tools would only cost tokens.
            children: (self.config.limits().subagents > 0).then(|| Arc::new(children) as _),
        };
        let (events_tx, events) = mpsc::channel(EVENTS);
        let setup = Setup {
            scope: Scope::Session,
            params: params.clone(),
            ledger: Arc::clone(&session) as _,
            ctx: Box::new(SessionContext::new(Arc::clone(&session), limit)),
        };
        let agent = Agent::start_session(Rig::new(adapters, events_tx), setup, &self.root);

        let opened = Opened {
            header: format!(
                "lazyrig {} · {}/{} {}{} · /help",
                env!("CARGO_PKG_VERSION"),
                params.provider,
                params.model,
                params.generation.effort.name(),
                resume.map_or("", |_| " · resumed"),
            ),
            events,
            left: None,
        };
        let open = Open {
            agent,
            session,
            params,
        };
        Ok((open, opened))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use lazyrig_core::{ledger::Role, provider::ProviderName, secret::Secret, time::Timeouts};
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
        let plugins = format!(
            "providers.p = {{ dialect = 'chat-completions', base_url = '{}' }}",
            server.uri()
        );
        let file = plugins_path(home.path());
        fs::create_dir(file.parent().unwrap()).unwrap();
        fs::write(file, plugins).unwrap();
        fs::write(init_path(home.path()), "defaults.model = 'p/m1'").unwrap();
        let project = Project {
            home: home.path().to_path_buf(),
            dir: home.path().canonicalize().unwrap(),
            key: "p-1".into(),
        };
        let config = Config::load(home.path(), Some(&project)).unwrap();
        let Defaults::Ready(params) = config.defaults().clone() else {
            panic!("{:?}", config.warnings());
        };
        let client = Client::new(Arc::new(OneKey), Retry::default()).unwrap();
        let root = CancellationToken::new();
        let store = Store::open(&project).unwrap();
        let clock = Arc::new(Ticker::new(Timeouts::default));
        let secrets = Arc::new(Auth::new());
        let host = Host {
            servers: Servers::new(Vec::new(), secrets, clock, project.dir.clone()),
            skills: Skills::at(&project.home),
            project,
            config: Arc::new(config),
            client: Arc::new(client),
            store,
            params,
            root,
        };
        let (open, opened) = host.open(None).unwrap();
        let session = Arc::clone(&open.session);
        let options = plain::Options {
            header: opened.header,
            usage: true,
            yes: false,
        };
        let (commands, commands_rx) = mpsc::channel(4);
        let control = tokio::spawn(control::run(host, open, commands_rx));
        let mut out = Vec::new();

        let end = plain::run_on(
            &options,
            commands,
            opened.events,
            &b"first question\nsecond question\n"[..],
            plain::Answers::Terminal(|| Err(std::io::ErrorKind::NotFound.into())),
            &mut out,
        )
        .await;

        drop(control.await.unwrap().unwrap());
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
