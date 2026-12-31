//! Providers as data: names, dialects, records and the knobs a call sends.

use std::{error::Error, fmt, str::FromStr, sync::Arc};

/// Longest provider name, in bytes.
pub const PROVIDER_NAME_MAX: usize = 32;

/// A provider's name as declared in lua: `[a-z0-9-]+`, 1 to 32 bytes. Cheap to clone.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ProviderName(Arc<str>);

impl ProviderName {
    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProviderName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ProviderName {
    type Err = InvalidProviderName;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let valid = (1..=PROVIDER_NAME_MAX).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if valid {
            Ok(Self(s.into()))
        } else {
            Err(InvalidProviderName)
        }
    }
}

/// A name that breaks the provider name rule. Never carries the input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct InvalidProviderName;

impl fmt::Display for InvalidProviderName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("provider name must be 1-32 of a-z, 0-9 and -")
    }
}

impl Error for InvalidProviderName {}

/// A wire format many providers speak. Named after its endpoint, not a company.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Dialect {
    /// `POST {base_url}/chat/completions`.
    ChatCompletions,
}

impl Dialect {
    /// Every dialect. Add a new variant here too.
    pub const ALL: [Self; 1] = [Self::ChatCompletions];

    /// Name as written in lua.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat-completions",
        }
    }
}

impl fmt::Display for Dialect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Dialect {
    type Err = UnknownDialect;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|d| d.name() == s)
            .ok_or(UnknownDialect)
    }
}

/// A name that is no known dialect. Never carries the input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UnknownDialect;

impl fmt::Display for UnknownDialect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("unknown dialect")
    }
}

impl Error for UnknownDialect {}

/// One enabled provider: what a call needs to reach it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ProviderRecord {
    /// Name from lua.
    pub name: ProviderName,
    /// Wire format it speaks.
    pub dialect: Dialect,
    /// API root URL, without the endpoint path.
    pub base_url: Box<str>,
}

/// Reasoning effort. Each dialect maps it to its own scale.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Effort {
    /// Least thinking.
    Low,
    /// Default.
    Medium,
    /// More thinking.
    High,
    /// More than `High`, where offered.
    XHigh,
    /// Most the model allows.
    Max,
}

impl Effort {
    /// Every effort, from the least thinking to the most.
    pub const ALL: [Self; 5] = [Self::Low, Self::Medium, Self::High, Self::XHigh, Self::Max];

    /// Name as the user writes it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }
}

impl FromStr for Effort {
    type Err = UnknownEffort;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut all = Self::ALL.into_iter();
        all.find(|effort| effort.name() == s).ok_or(UnknownEffort)
    }
}

/// A name that is no effort. Never carries the input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UnknownEffort;

impl fmt::Display for UnknownEffort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the effort must be ")?;
        for (i, effort) in Effort::ALL.into_iter().enumerate() {
            let before = if i == 0 { "" } else { ", " };
            write!(f, "{before}{}", effort.name())?;
        }
        Ok(())
    }
}

impl Error for UnknownEffort {}

/// Knobs sent with every model call.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Generation {
    /// Reasoning effort.
    pub effort: Effort,
    /// Max reply tokens.
    pub max_output: u32,
    /// `None` uses the provider default.
    pub temperature: Option<f32>,
}

impl Default for Generation {
    fn default() -> Self {
        Self {
            effort: Effort::Medium,
            max_output: 8192,
            temperature: None,
        }
    }
}

/// The model and knobs one session, tab or subagent runs on.
#[derive(Clone, PartialEq, Debug)]
pub struct EntityParams {
    /// Provider serving the model.
    pub provider: ProviderName,
    /// Model id without the provider prefix.
    pub model: Box<str>,
    /// Knobs for each call.
    pub generation: Generation,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_names_follow_the_rule() {
        assert_eq!(
            "open-router2".parse::<ProviderName>().unwrap().as_str(),
            "open-router2"
        );
        for bad in [
            "",
            "Gemini",
            "a b",
            "a/b",
            &"a".repeat(PROVIDER_NAME_MAX + 1),
        ] {
            assert_eq!(
                bad.parse::<ProviderName>(),
                Err(InvalidProviderName),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn names_round_trip() {
        for d in Dialect::ALL {
            assert_eq!(d.name().parse(), Ok(d));
        }
        assert_eq!("nope".parse::<Dialect>(), Err(UnknownDialect));
        for effort in Effort::ALL {
            assert_eq!(effort.name().parse(), Ok(effort));
        }
        assert_eq!(
            "High".parse::<Effort>().unwrap_err().to_string(),
            "the effort must be low, medium, high, xhigh, max"
        );
    }
}
