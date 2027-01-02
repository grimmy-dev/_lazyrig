//! `load_skill` and `list_plugins`: the user's skills, for the model.

use std::{fmt::Write, sync::Arc};

use lazyrig_core::prompt::ToolDef;
use lazyrig_mcp::Servers;
use lazyrig_ports::PreparedCall;
use lazyrig_skills::Skills;
use lazyrig_store::Session;
use serde::Deserialize;

use crate::{blocking, error::ToolError, failed, mcp, output, printable};

/// What the model sees.
pub(crate) const LOAD: ToolDef = ToolDef {
    name: "load_skill",
    description: "Load one of the user's skills by its name: instructions for a kind of work, which you then follow. \
                  It stays loaded for the whole session. list_plugins gives the names.",
    params: r#"{"type":"object","properties":{"name":{"type":"string","description":"The name of the skill"}},"required":["name"]}"#,
};

/// What the model sees.
pub(crate) const LIST: ToolDef = ToolDef {
    name: "list_plugins",
    description: "List what the user has added: skills, with what each is for, or mcp, the servers with more tools. Look here when the user names a skill, \
                  or before a kind of work that can have its own way to be done, such as a review or a plan.",
    params: r#"{"type":"object","properties":{"what":{"type":"string","enum":["skills","mcp"]}},"required":["what"]}"#,
};

/// Arguments of [`LOAD`].
#[derive(Deserialize)]
struct Load {
    name: String,
}

/// Arguments of [`LIST`].
#[derive(Deserialize)]
struct List {
    what: What,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum What {
    Skills,
    Mcp,
}

/// Checks a call. It needs no yes: the user put the skill there. With a `session` it stays loaded in it.
pub(crate) fn prepare_load<'a>(
    skills: &Skills,
    session: Option<&Arc<Session>>,
    args: &str,
) -> PreparedCall<'a> {
    let Load { name } = match serde_json::from_str(args) {
        Ok(args) => args,
        Err(err) => return failed("", err.into()),
    };
    let (skills, session) = (skills.clone(), session.map(Arc::clone));
    PreparedCall {
        subject: None,
        label: printable(&name),
        ask: None,
        run: Box::pin(async move {
            let load = move || {
                let loaded = skills.load(&name)?.ok_or(ToolError::NoSuchSkill)?;
                if loaded.skill.only_user {
                    return Err(ToolError::OnlyUser);
                }
                if let Some(session) = session {
                    session.add_skill(&name, &loaded.text)?;
                }
                Ok(loaded.text.into())
            };
            output(blocking(move |_| load()).await)
        }),
    }
}

/// Checks a call.
pub(crate) fn prepare_list<'a>(
    skills: &Skills,
    servers: Option<&Arc<Servers>>,
    args: &str,
) -> PreparedCall<'a> {
    match serde_json::from_str::<List>(args) {
        Err(err) => return failed("", err.into()),
        Ok(List { what: What::Skills }) => {}
        Ok(List { what: What::Mcp }) => {
            let text = mcp::list(servers);
            return PreparedCall {
                subject: None,
                label: "mcp".into(),
                ask: None,
                run: Box::pin(async move { output(Ok(text.into())) }),
            };
        }
    }
    let skills = skills.clone();
    PreparedCall {
        subject: None,
        label: "skills".into(),
        ask: None,
        run: Box::pin(async move {
            let list = move || {
                let mut text = String::new();
                for skill in skills.list()?.iter().filter(|skill| !skill.only_user) {
                    let _ = writeln!(text, "{}: {}", skill.name, skill.about);
                }
                if text.is_empty() {
                    text.push_str("(there is no skill that you can load)");
                }
                Ok(text.into())
            };
            output(blocking(move |_| list()).await)
        }),
    }
}
