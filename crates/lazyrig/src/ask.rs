//! Answers the questions of a frontend from the open session and the project's data.

use lazyrig_core::provider::Effort;
use lazyrig_ports::Settings;
use lazyrig_store::{SessionId, StoreError};
use lazyrig_tui::protocol::{Ask, ModelInfo, Opened, UsageOf};

use crate::{
    boot::{Host, Open},
    sessions,
};

/// Why not, for the user.
type Refused = Box<str>;

/// Answer one question. A frontend that is gone needs no answer, so a failed send is fine.
pub(crate) fn answer(host: &Host, open: &mut Open, question: Ask) {
    match question {
        Ask::Sessions(reply) => {
            let rows = sessions::rows(&host.store, Some(open.session.id()));
            let _ = reply.send(rows.map_err(refused));
        }
        Ask::Rename(name, reply) => {
            let _ = reply.send(match open.session.rename(&name) {
                Ok(Some(name)) => Ok(name.into()),
                Ok(None) => Err("a name needs a letter or a digit".into()),
                Err(e) => Err(refused(e)),
            });
        }
        Ask::Usage(of, reply) => {
            let report = match of {
                UsageOf::Session => open.session.usage(),
                UsageOf::Project => host.store.usage(),
            };
            let _ = reply.send(report.map_err(refused));
        }
        Ask::Tasks(reply) => {
            let _ = reply.send(Ok(open.agent.running()));
        }
        Ask::StopTask(id, reply) => {
            let is_stopping = id.parse().is_ok_and(|id| open.agent.stop_task(id));
            let why = "no command with that id runs in the background, see /tasks";
            let _ = reply.send(is_stopping.then_some(()).ok_or(why.into()));
        }
        Ask::Model(reply) => {
            let _ = reply.send(Ok(model_info(host, open)));
        }
        Ask::SetModel(model, effort, reply) => {
            let _ = reply.send(set_model(host, open, &model, effort));
        }
        Ask::Config(reply) => {
            let _ = reply.send(Ok(host.config.rows()));
        }
    }
}

/// Open the session with `id`, or a new one, next to the open one.
pub(crate) fn open_next(
    host: &Host,
    open: &Open,
    id: Option<&str>,
) -> Result<(Open, Opened), Refused> {
    let id = id.map(str::parse::<SessionId>).transpose();
    let id = id.map_err(|e| format!("{e}, see /sessions"))?;
    let is_empty = open.session.is_empty().map_err(refused)?;
    if id == Some(open.session.id()) {
        return Err("this session is open already".into());
    }
    if id.is_none() && is_empty {
        return Err("this is a new session already".into());
    }
    let running = open.agent.running().len();
    if running > 0 {
        let why = format!("{running} running in the background would end, see /tasks and /stop");
        return Err(why.into());
    }
    let (next, mut opened) = host.open(id).map_err(refused)?;
    opened.left = (!is_empty).then(|| open.session.id().to_string().into());
    Ok((next, opened))
}

/// Put the next turns on `model`, with the effort of now when none is given.
fn set_model(
    host: &Host,
    open: &mut Open,
    model: &str,
    effort: Option<Effort>,
) -> Result<ModelInfo, Refused> {
    let mut params = host.config.model(model).map_err(|e| e.to_string())?;
    params.generation = open.params.generation;
    if let Some(effort) = effort {
        params.generation.effort = effort;
    }
    open.agent.set_params(params.clone());
    open.params = params;
    Ok(model_info(host, open))
}

fn model_info(host: &Host, open: &Open) -> ModelInfo {
    let providers = host.config.providers();
    ModelInfo {
        model: format!("{}/{}", open.params.provider, open.params.model).into(),
        effort: open.params.generation.effort,
        providers: providers.iter().map(|p| p.name.as_str().into()).collect(),
    }
}

/// The store's error for the user. Its text holds paths and ids, never what was said.
#[expect(clippy::needless_pass_by_value, reason = "the shape `map_err` takes")]
fn refused(err: StoreError) -> Refused {
    tracing::warn!("a question failed: {err}");
    err.to_string().into()
}
