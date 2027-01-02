//! Every setting: its key, which values pass and what counts when nobody sets it. The one place to add a setting.

use std::{
    fmt::{self, Write},
    time::Duration,
};

use lazyrig_core::provider::{Effort, ProviderName};
use mlua::Value;

use crate::{files::Source, sections::check_model_id};

/// One setting.
pub(crate) struct Setting {
    /// `group.name`, the same word in every file and on every screen.
    pub key: &'static str,
    pub kind: Kind,
    /// As text. `None`: the user has to choose.
    pub default: Option<&'static str>,
    /// Something in lazyrig acts on it. The others are checked and kept, and wait for their screen.
    pub is_used: bool,
}

/// Which values pass.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Switch,
    /// A whole number, from the first to the second.
    Number(u32, u32),
    /// Tokens, in thousands.
    Tokens(u32, u32),
    /// A time, in seconds.
    Time(u32, u32),
    TimeOrOff,
    Choice(&'static [&'static str]),
    /// `provider/model-id`.
    Model,
}

const MINUTE: u32 = 60;
const HOUR: u32 = 60 * MINUTE;
const EFFORTS: Kind = Kind::Choice(&[
    Effort::Low.name(),
    Effort::Medium.name(),
    Effort::High.name(),
    Effort::XHigh.name(),
    Effort::Max.name(),
]);

/// Each group in the order that the user sees.
pub(crate) const SETTINGS: &[Setting] = {
    use Kind::{Choice, Model, Number, Switch, Time, TimeOrOff, Tokens};
    &[
        used("defaults.model", Model, None),
        used("defaults.effort", EFFORTS, Some("medium")),
        waits("defaults.update_check", Switch, "on"),
        waits(
            "defaults.auto_update_plugins",
            Choice(&["safe", "off"]),
            "safe",
        ),
        waits("defaults.resume_last_session", Switch, "off"),
        used("limits.max_steps", Number(1, 500), Some("100")),
        waits("limits.parallel_tool_calls", Number(1, 32), "8"),
        // Needs a model with a window of about 200k. For a smaller one the user sets less.
        used("limits.auto_compact_at", Tokens(50, 1000), Some("150K")),
        waits("limits.max_sub_sessions", Number(1, 8), "3"),
        used("limits.max_subagents", Number(0, 32), Some("10")),
        used("limits.command_timeout", Time(10, 2 * HOUR), Some("10m")),
        used("limits.idle_timeout", Time(10, HOUR), Some("2m")),
        used("limits.web_timeout", Time(5, 5 * MINUTE), Some("30s")),
        waits("notify.display_time", Time(1, 30), "3s"),
        used("notify.approval_bell", Switch, Some("on")),
        used("notify.completion_bell", TimeOrOff, Some("30s")),
        waits("theme.name", Choice(&["nightfox-dim"]), "nightfox-dim"),
        waits("theme.contrast", Choice(&["normal", "high"]), "normal"),
        waits(
            "theme.diff_colors",
            Choice(&["red_green", "blue_orange"]),
            "red_green",
        ),
        waits("theme.corners", Choice(&["rounded", "square"]), "rounded"),
        waits("theme.backdrop_dim", Number(0, 60), "45"),
        waits("theme.animations", Switch, "on"),
        waits(
            "chat.message_style",
            Choice(&["filled", "bordered", "bar"]),
            "filled",
        ),
        waits("chat.block_spacing", Number(0, 3), "1"),
        used(
            "chat.completed_marker",
            Choice(&["grey", "green"]),
            Some("grey"),
        ),
        waits("chat.collapse_after", Number(3, 40), "8"),
        waits("chat.output_preview", Number(3, 100), "10"),
        used("chat.diff_preview", Number(3, 200), Some("40")),
        used("chat.time_format", Choice(&["12h", "24h"]), Some("12h")),
        waits("input.copy_on_select", Switch, "on"),
        used(
            "input.cursor",
            Choice(&["block", "bar", "underline"]),
            Some("block"),
        ),
        used("input.cursor_blink", Switch, Some("off")),
        waits(
            "input.enter_during_a_turn",
            Choice(&["queue", "send_now"]),
            "queue",
        ),
        waits("input.collapse_pastes_over", Number(3, 100), "10"),
        waits("input.key_hints", Switch, "on"),
        used("plain.markdown", Choice(&["light", "raw"]), Some("light")),
        used(
            "plain.tool_activity",
            Choice(&["off", "steps", "calls"]),
            Some("off"),
        ),
        used("plain.live_status", Switch, Some("on")),
        used("plain.token_summary", Switch, Some("off")),
        used("plain.spacing", Switch, Some("on")),
    ]
};

const fn used(key: &'static str, kind: Kind, default: Option<&'static str>) -> Setting {
    Setting {
        key,
        kind,
        default,
        is_used: true,
    }
}

const fn waits(key: &'static str, kind: Kind, default: &'static str) -> Setting {
    Setting {
        key,
        kind,
        default: Some(default),
        is_used: false,
    }
}

/// The place of `key` in [`SETTINGS`].
pub(crate) fn place(key: &str) -> Option<usize> {
    SETTINGS.iter().position(|setting| setting.key == key)
}

/// The groups of [`SETTINGS`], each once.
pub(crate) fn groups() -> impl Iterator<Item = &'static str> {
    let group = |i: usize| SETTINGS[i].key.split('.').next().unwrap_or_default();
    (0..SETTINGS.len())
        .filter(move |&i| i == 0 || group(i - 1) != group(i))
        .map(group)
}

/// A checked value.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum SettingValue {
    Switch(bool),
    Number(u32),
    Tokens(u32),
    Time(Duration),
    Text(Box<str>),
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Switch => "switch",
            Self::Number(..) => "number",
            Self::Tokens(..) => "tokens",
            Self::Time(..) => "time",
            Self::TimeOrOff => "time or off",
            Self::Choice(_) => "choice",
            Self::Model => "model",
        }
    }

    /// The value that `text` stands for, in the form that [`SettingValue`] shows. The error says what would pass.
    pub(crate) fn parse(self, text: &str) -> Result<SettingValue, String> {
        let in_range = |n: &u32, least, most| (least..=most).contains(n);
        let value = match self {
            Self::Switch => switch(text).map(SettingValue::Switch),
            Self::Number(least, most) => whole(text)
                .filter(|n| in_range(n, least, most))
                .map(SettingValue::Number),
            Self::Tokens(least, most) => thousands(text)
                .filter(|n| in_range(n, least, most))
                .map(|n| SettingValue::Tokens(n * 1000)),
            Self::Time(least, most) => seconds(text).filter(|n| in_range(n, least, most)).map(time),
            Self::TimeOrOff if text == "off" => Some(SettingValue::Switch(false)),
            Self::TimeOrOff => seconds(text).filter(|&n| n > 0).map(time),
            Self::Choice(all) => all.contains(&text).then(|| SettingValue::Text(text.into())),
            Self::Model => {
                let (name, id) = text
                    .split_once('/')
                    .ok_or_else(|| format!("expected {self}"))?;
                name.parse::<ProviderName>().map_err(|e| e.to_string())?;
                check_model_id(id).map_err(|why| format!("the model id {why}"))?;
                Some(SettingValue::Text(text.into()))
            }
        };
        value.ok_or_else(|| format!("expected {self}"))
    }

    /// The same for a value from a lua file. The error never holds the value: `os.getenv` can put a secret in it.
    pub(crate) fn read(self, value: &Value) -> Result<SettingValue, String> {
        match (self, value) {
            (Self::Switch, &Value::Boolean(on)) => Ok(SettingValue::Switch(on)),
            (Self::TimeOrOff, Value::Boolean(false)) => Ok(SettingValue::Switch(false)),
            (Self::Number(..), Value::Integer(n)) => self.parse(&n.to_string()),
            (Self::Switch, _) => Err("expected true or false".to_owned()),
            (Self::Number(..), _) => Err(format!("expected a whole number, {self}")),
            (_, Value::String(text)) => match text.to_str() {
                Ok(text) => self.parse(&text),
                Err(_) => Err("not UTF-8 text".to_owned()),
            },
            _ => Err(format!("expected a string: {self}")),
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Switch => f.write_str("on, off"),
            Self::Number(least, most) => write!(f, "{least} to {most}"),
            Self::Tokens(least, most) => write!(
                f,
                "{} to {}",
                SettingValue::Tokens(least * 1000),
                SettingValue::Tokens(most * 1000)
            ),
            Self::Time(least, most) => write!(f, "{} to {}", time(least), time(most)),
            Self::TimeOrOff => f.write_str("off, or a time such as 30s"),
            Self::Choice(all) => f.write_str(&all.join(", ")),
            Self::Model => f.write_str("provider/model-id"),
        }
    }
}

impl fmt::Display for SettingValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Switch(on) => f.write_str(if *on { "on" } else { "off" }),
            Self::Number(n) => write!(f, "{n}"),
            Self::Tokens(n) if n % 1_000_000 == 0 => write!(f, "{}M", n / 1_000_000),
            Self::Tokens(n) => write!(f, "{}K", n / 1000),
            Self::Time(time) => match time.as_secs() {
                secs if secs % u64::from(HOUR) == 0 => write!(f, "{}h", secs / u64::from(HOUR)),
                secs if secs % u64::from(MINUTE) == 0 => {
                    write!(f, "{}m", secs / u64::from(MINUTE))
                }
                secs => write!(f, "{secs}s"),
            },
            Self::Text(text) => f.write_str(text),
        }
    }
}

fn time(seconds: u32) -> SettingValue {
    SettingValue::Time(Duration::from_secs(seconds.into()))
}

fn switch(text: &str) -> Option<bool> {
    match text {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// Digits only: `parse` alone would take a `+` too.
fn whole(text: &str) -> Option<u32> {
    let is_plain = text.bytes().all(|b| b.is_ascii_digit());
    is_plain.then(|| text.parse().ok())?
}

/// `150K` or `1M`, in thousands.
fn thousands(text: &str) -> Option<u32> {
    match text.strip_suffix('M') {
        Some(millions) => whole(millions)?.checked_mul(1000),
        None => whole(text.strip_suffix('K')?),
    }
}

/// `30s`, `10m` or `2h`, in seconds.
fn seconds(text: &str) -> Option<u32> {
    let (digits, unit) = match text.as_bytes().last()? {
        b's' => (text.strip_suffix('s')?, 1),
        b'm' => (text.strip_suffix('m')?, MINUTE),
        b'h' => (text.strip_suffix('h')?, HOUR),
        _ => return None,
    };
    whole(digits)?.checked_mul(unit)
}

impl Setting {
    /// What counts when nobody sets it.
    pub(crate) fn default_value(&self) -> Option<SettingValue> {
        // A test proves that each one passes.
        self.kind.parse(self.default?).ok()
    }

    /// Whether it is only about how lazyrig looks, so a file from the web may set it.
    pub(crate) fn is_look(&self) -> bool {
        let group = self.key.split('.').next();
        matches!(group, Some("theme" | "chat" | "input" | "plain"))
    }
}

/// Every setting on one line with tabs between: its key, its kind, what passes, its default, and whether an import
/// can set it. The first line names them.
#[must_use]
pub fn schema() -> String {
    let mut text = "key\tkind\tvalues\tdefault\timport\n".to_owned();
    for setting in SETTINGS {
        let (key, kind) = (setting.key, setting.kind);
        let default = setting.default.unwrap_or("none");
        let import = if setting.is_look() { "yes" } else { "no" };
        let _ = writeln!(text, "{key}\t{}\t{kind}\t{default}\t{import}", kind.name());
    }
    text
}

/// What counts for each setting, and who said so.
pub(crate) struct Values(Vec<(Option<SettingValue>, Source)>);

impl Default for Values {
    fn default() -> Self {
        let default = |setting: &Setting| (setting.default_value(), Source::Default);
        Self(SETTINGS.iter().map(default).collect())
    }
}

impl Values {
    /// Puts `value` in place of the one before. `place` is from [`place`].
    pub(crate) fn set(&mut self, place: usize, value: SettingValue, source: Source) {
        self.0[place] = (Some(value), source);
    }

    /// Every setting with its value, `None` when nobody has set it.
    pub(crate) fn iter(
        &self,
    ) -> impl Iterator<Item = (&'static Setting, Option<&SettingValue>, Source)> {
        let values = self.0.iter();
        SETTINGS
            .iter()
            .zip(values)
            .map(|(setting, (value, source))| (setting, value.as_ref(), *source))
    }

    /// The value at `place` in [`SETTINGS`], and who set it.
    pub(crate) fn at(&self, place: usize) -> (Option<&SettingValue>, Source) {
        let (value, source) = &self.0[place];
        (value.as_ref(), *source)
    }

    fn get(&self, key: &str) -> Option<&SettingValue> {
        self.0[place(key)?].0.as_ref()
    }

    pub(crate) fn text(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(SettingValue::Text(text)) => Some(text),
            None => None,
            Some(other) => unreachable!("{key} holds {other:?}"),
        }
    }

    /// # Panics
    /// When `key` is no switch.
    pub(crate) fn is_on(&self, key: &str) -> bool {
        match self.get(key) {
            Some(&SettingValue::Switch(on)) => on,
            other => unreachable!("{key} holds {other:?}"),
        }
    }

    /// # Panics
    /// When `key` is no setting for a number.
    pub(crate) fn number(&self, key: &str) -> u32 {
        match self.get(key) {
            Some(&SettingValue::Number(n)) => n,
            other => unreachable!("{key} holds {other:?}"),
        }
    }

    /// # Panics
    /// When `key` is no setting for tokens.
    pub(crate) fn tokens(&self, key: &str) -> u32 {
        match self.get(key) {
            Some(&SettingValue::Tokens(n)) => n,
            other => unreachable!("{key} holds {other:?}"),
        }
    }

    /// # Panics
    /// When `key` is no setting for a time.
    pub(crate) fn time(&self, key: &str) -> Duration {
        match self.get(key) {
            Some(&SettingValue::Time(time)) => time,
            other => unreachable!("{key} holds {other:?}"),
        }
    }

    /// `None` when it is off.
    ///
    /// # Panics
    /// When `key` is no setting for a time that can be off.
    pub(crate) fn time_or_off(&self, key: &str) -> Option<Duration> {
        match self.get(key) {
            Some(SettingValue::Switch(false)) => None,
            Some(&SettingValue::Time(time)) => Some(time),
            other => unreachable!("{key} holds {other:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_default_passes_its_own_check_and_reads_back_the_same() {
        for (setting, value, _) in Values::default().iter() {
            let shown = value.map(ToString::to_string);
            assert_eq!(shown.as_deref(), setting.default, "{}", setting.key);
            assert_eq!(SETTINGS.iter().filter(|s| s.key == setting.key).count(), 1);
        }
    }

    #[test]
    fn a_value_out_of_range_or_form_is_refused_with_what_passes() {
        for (kind, text, want) in [
            (Kind::Time(10, 7200), "2h", Ok("2h")),
            (Kind::Time(10, 7200), "60s", Ok("1m")),
            (Kind::Time(10, 7200), "9s", Err("expected 10s to 2h")),
            (Kind::Time(10, 7200), "60", Err("expected 10s to 2h")),
            (Kind::Time(10, 7200), "99999999h", Err("expected 10s to 2h")),
            (Kind::Tokens(50, 1000), "1000K", Ok("1M")),
            (Kind::Tokens(50, 1000), "2M", Err("expected 50K to 1M")),
            (Kind::Number(0, 60), "+5", Err("expected 0 to 60")),
            (Kind::Number(0, 60), "", Err("expected 0 to 60")),
            (Kind::TimeOrOff, "off", Ok("off")),
            (
                Kind::TimeOrOff,
                "0s",
                Err("expected off, or a time such as 30s"),
            ),
            (Kind::Switch, "true", Err("expected on, off")),
        ] {
            let got = kind.parse(text).map(|value| value.to_string());
            assert_eq!(
                got,
                want.map(str::to_owned).map_err(str::to_owned),
                "{text}"
            );
        }
    }
}
