//! The data of each panel as text, one row per line. Every frontend shows the same rows. No row has a line break
//! at its end, and no control character of a user or a model gets through.

use std::time::{Duration, SystemTime};

use lazyrig_core::{
    prompt::Running,
    usage::{ModelUse, Report},
};

use crate::protocol::{ChangeRow, ConfigChange, ModelInfo, ServerRow, SessionRow, SkillRow};

/// Most chars shown of a session's title.
const TITLE_MAX: usize = 60;
/// Most chars shown of what a skill is for.
const ABOUT_MAX: usize = 80;
/// Most tools shown.
const TOOLS_MAX: usize = 8;

/// The sessions: id, age and title.
#[must_use]
pub fn sessions(rows: &[SessionRow], now: SystemTime) -> Vec<String> {
    if rows.is_empty() {
        return vec!["this project has no sessions yet".to_owned()];
    }
    let row = |row: &SessionRow| {
        let age = age(now.duration_since(row.used_at).unwrap_or_default());
        let open = if row.is_open { "  (open)" } else { "" };
        format!("{}  {age:>8}  {}{open}", row.id, cut(&row.title, TITLE_MAX))
    };
    rows.iter().map(row).collect()
}

/// The tokens of each model, then how often the tools ran.
#[must_use]
pub fn usage(report: &Report) -> Vec<String> {
    if report.models.is_empty() && report.tools.is_empty() {
        return vec!["nothing used yet".to_owned()];
    }
    let mut rows: Vec<String> = report.models.iter().map(model_use).collect();
    if report.models.len() > 1 {
        let mut all = ModelUse {
            model: "all".into(),
            ..ModelUse::default()
        };
        for one in &report.models {
            all.turns = all.turns.saturating_add(one.turns);
            all.input = all.input.saturating_add(one.input);
            all.output = all.output.saturating_add(one.output);
            all.cache_read = all.cache_read.saturating_add(one.cache_read);
        }
        rows.push(model_use(&all));
    }
    let tools = report.tools.iter().take(TOOLS_MAX);
    let tools: Vec<String> = tools
        .map(|tool| match tool.failed {
            0 => format!("{} {}", one_line(&tool.name), tool.calls),
            failed => format!("{} {} ({failed} failed)", one_line(&tool.name), tool.calls),
        })
        .collect();
    if !tools.is_empty() {
        let rest = report.tools.len() - tools.len();
        let more = match rest {
            0 => String::new(),
            rest => format!(" · {rest} more"),
        };
        rows.push(format!("tools · {}{more}", tools.join(" · ")));
    }
    rows
}

fn model_use(used: &ModelUse) -> String {
    let turns = match used.turns {
        1 => "1 turn".to_owned(),
        turns => format!("{turns} turns"),
    };
    format!(
        "{} · {} in, {} out, {} cached · {turns}",
        one_line(&used.model),
        short(used.input),
        short(used.output),
        short(used.cache_read),
    )
}

/// The background commands and subagents.
#[must_use]
pub fn tasks(tasks: &[Running]) -> Vec<String> {
    if tasks.is_empty() {
        return vec!["nothing runs in the background".to_owned()];
    }
    let row = |task: &Running| format!("{}  {}", task.id, one_line(&task.label));
    tasks.iter().map(row).collect()
}

/// The model of now, then the providers to pick from.
#[must_use]
pub fn model(info: &ModelInfo) -> Vec<String> {
    vec![
        format!("{} · effort {}", one_line(&info.model), info.effort.name()),
        format!("providers · {}", info.providers.join(" · ")),
    ]
}

/// The skills, with what they are for in one column.
#[must_use]
pub fn skills(rows: &[SkillRow]) -> Vec<String> {
    if rows.is_empty() {
        return vec!["no skills yet, add one with: npx skills add <owner/repo> -g".to_owned()];
    }
    let widest = rows.iter().map(|row| row.name.len()).max().unwrap_or(0);
    let row = |row: &SkillRow| {
        let loaded = if row.is_loaded { "  (loaded)" } else { "" };
        format!(
            "/{:<widest$}  {}{loaded}",
            row.name,
            cut(&row.about, ABOUT_MAX)
        )
    };
    rows.iter().map(row).collect()
}

/// The MCP servers, and under each one what is wrong with it.
#[must_use]
pub fn mcp(rows: &[ServerRow]) -> Vec<String> {
    if rows.is_empty() {
        return vec!["no MCP servers, declare one under mcps in plugins.lua".to_owned()];
    }
    let mut lines = Vec::new();
    for row in rows {
        let state = match (row.is_running, row.problem.is_empty()) {
            (true, _) => "running",
            (false, true) => "starts when it is used",
            (false, false) => "failed",
        };
        let tools = row.tools.map(|count| format!(" · tools: {count}"));
        lines.push(format!(
            "{} · {state}{}",
            row.name,
            tools.unwrap_or_default()
        ));
        lines.extend(
            row.problem
                .iter()
                .map(|line| format!("  {}", one_line(line))),
        );
    }
    lines
}

/// The settings, with their values in one column.
#[must_use]
pub fn config(rows: &[(String, String)]) -> Vec<String> {
    let widest = rows.iter().map(|(key, _)| key.len()).max().unwrap_or(0);
    let row = |(key, value): &(String, String)| format!("{key:<widest$}  {}", one_line(value));
    rows.iter().map(row).collect()
}

/// The settings that get another value, in columns, then what else there is to know.
#[must_use]
pub fn config_change(change: &ConfigChange) -> Vec<String> {
    let widest = change.rows.iter().map(|row| row.key.len()).max();
    let widest = widest.unwrap_or(0);
    let mark = if change.is_written { "✓ " } else { "" };
    let row = |row: &ChangeRow| {
        let old = row.old.as_deref().unwrap_or("none");
        let note = if row.is_used { "" } else { "  not used yet" };
        let step = one_line(&format!("{old} → {}", row.new));
        format!("{mark}{:<widest$}  {step}{note}", row.key)
    };
    let mut lines: Vec<_> = change.rows.iter().map(row).collect();
    if lines.is_empty() {
        lines.push("no setting changes".to_owned());
    } else if change.is_written {
        lines.push("this counts from the next start".to_owned());
    }
    lines.extend(change.notes.iter().map(|note| one_line(note)));
    lines
}

/// `just now`, then whole minutes, hours or days.
fn age(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    match minutes {
        0 => "just now".to_owned(),
        1..60 => format!("{minutes}m ago"),
        60..1440 => format!("{}h ago", minutes / 60),
        _ => format!("{}d ago", minutes / 1440),
    }
}

/// The text on one line, at most `max` chars.
fn cut(text: &str, max: usize) -> String {
    let clean = one_line(text.trim());
    match clean.char_indices().nth(max) {
        None => clean,
        Some((end, _)) => format!("{}…", &clean[..end]),
    }
}

/// The text with a space for each control character.
fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

/// `999`, `1.2K`, `3.4M`. Cut, not rounded, so 999999 is no `1000.0K`.
pub(crate) fn short(count: u64) -> String {
    let (unit, name) = match count {
        0..1_000 => return count.to_string(),
        1_000..1_000_000 => (1_000, 'K'),
        _ => (1_000_000, 'M'),
    };
    format!("{}.{}{name}", count / unit, count % unit * 10 / unit)
}

#[cfg(test)]
mod tests {
    use lazyrig_core::usage::ToolUse;

    use super::*;

    #[test]
    fn a_session_row_is_short_and_safe_to_print() {
        let minutes = |n: u64| age(Duration::from_secs(n * 60 + 59));
        let ages = [0, 1, 59, 60, 1439, 1440].map(minutes);
        assert_eq!(
            ages,
            [
                "just now", "1m ago", "59m ago", "1h ago", "23h ago", "1d ago"
            ]
        );
        assert_eq!(cut("éééé", 3), "ééé…");

        let now = SystemTime::now();
        let row = SessionRow {
            id: "id-1".into(),
            used_at: now,
            title: " a\n\u{1b}[2Jb ".into(),
            is_open: true,
        };
        assert_eq!(sessions(&[row], now), ["id-1  just now  a  [2Jb  (open)"]);
    }

    #[test]
    fn usage_adds_up_the_models_and_cuts_the_tools() {
        assert_eq!(usage(&Report::default()), ["nothing used yet"]);
        let model = |model: &str, input| ModelUse {
            model: model.into(),
            turns: 1,
            input,
            output: 999,
            cache_read: 0,
        };
        let tool = |n: u64| ToolUse {
            name: format!("t{n}").into(),
            calls: 9,
            failed: n,
        };
        let report = Report {
            models: vec![model("p/a", 999_999), model("p/b", 1_300)],
            tools: (0..10).map(tool).collect(),
        };
        let rows = usage(&report);
        assert_eq!(rows[0], "p/a · 999.9K in, 999 out, 0 cached · 1 turn");
        assert_eq!(rows[2], "all · 1.0M in, 1.9K out, 0 cached · 2 turns");
        assert!(rows[3].starts_with("tools · t0 9 · t1 9 (1 failed) · "));
        assert!(rows[3].ends_with("t7 9 (7 failed) · 2 more"), "{}", rows[3]);
    }
}
