//! Answers the questions of a frontend from the open session and the project's data.

use lazyrig_core::provider::Effort;
use lazyrig_mcp::ServerInfo;
use lazyrig_ports::Settings;
use lazyrig_skills::Skill;
use lazyrig_store::{SessionId, StoreError};
use lazyrig_tui::protocol::{Ask, ModelInfo, Opened, ServerRow, SkillRow, UsageOf};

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
            let why = "nothing with that id runs in the background, see /tasks";
            let _ = reply.send(is_stopping.then_some(()).ok_or(why.into()));
        }
        Ask::Model(reply) => {
            let _ = reply.send(Ok(model_info(host, open)));
        }
        Ask::SetModel(model, effort, reply) => {
            let _ = reply.send(set_model(host, open, &model, effort));
        }
        Ask::Skills(reply) => {
            let _ = reply.send(skill_rows(host, open));
        }
        Ask::LoadSkill(name, reply) => {
            let _ = reply.send(load_skill(host, open, &name));
        }
        Ask::Mcp(reply) => {
            let rows = host.servers.list().into_iter().map(server_row);
            let _ = reply.send(Ok(rows.collect()));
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

fn skill_rows(host: &Host, open: &Open) -> Result<Vec<SkillRow>, Refused> {
    let loaded = open.session.skills().map_err(refused)?;
    let skills = host.skills.list();
    let skills = skills.map_err(|e| format!("the skills cannot be read: {}", e.kind()))?;
    let row = |skill: Skill| SkillRow {
        is_loaded: loaded.iter().any(|(name, _)| name == skill.name.as_ref()),
        name: skill.name.as_ref().into(),
        about: skill.about.into(),
    };
    Ok(skills.into_iter().map(row).collect())
}

fn server_row(info: ServerInfo) -> ServerRow {
    // What it writes while all is well is only noise.
    let problem = info.problem.map(|problem| problem.to_string().into());
    let errors = info.errors.into_iter().filter(|_| problem.is_some());
    ServerRow {
        name: info.name,
        is_running: info.is_running,
        tools: info.tools.map(|tools| tools.len()),
        problem: problem.iter().cloned().chain(errors).collect(),
    }
}

/// Load a skill for the open session. False when there is none with that name.
fn load_skill(host: &Host, open: &Open, name: &str) -> Result<bool, Refused> {
    let loaded = host.skills.load(name).map_err(|e| e.to_string())?;
    let Some(loaded) = loaded else {
        return Ok(false);
    };
    let added = open.session.add_skill(name, &loaded.text);
    added.map_err(refused)?;
    Ok(true)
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
