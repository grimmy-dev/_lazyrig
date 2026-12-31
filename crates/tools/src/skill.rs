//! `load_skill` and `list_plugins`: the user's skills, for the model.

use std::{fmt::Write, sync::Arc};

use lazyrig_core::prompt::ToolDef;
use lazyrig_ports::PreparedCall;
use lazyrig_skills::Skills;
use lazyrig_store::Session;
use serde::Deserialize;

use crate::{blocking, error::ToolError, failed, output, printable};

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
    description: "List what the user has added: skills, with what each is for. Look here when the user names a skill, \
                  or before a kind of work that can have its own way to be done, such as a review or a plan.",
    params: r#"{"type":"object","properties":{"what":{"type":"string","enum":["skills"]}},"required":["what"]}"#,
};

/// Arguments of [`LOAD`].
#[derive(Deserialize)]
struct Load {
    name: String,
}

/// Arguments of [`LIST`].
#[derive(Deserialize)]
struct List {
    #[expect(dead_code, reason = "checked by its type, there is one kind only")]
    what: What,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum What {
    Skills,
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
pub(crate) fn prepare_list<'a>(skills: &Skills, args: &str) -> PreparedCall<'a> {
    if let Err(err) = serde_json::from_str::<List>(args) {
        return failed("", err.into());
    }
    let skills = skills.clone();
    PreparedCall {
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
