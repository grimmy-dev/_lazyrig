//! Providers as data: names, fixed facts and the knobs a call sends.

use std::{error::Error, fmt, str::FromStr};

use crate::models::models;

/// A supported provider. Parse a name once with `FromStr`, then pass this.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Provider {
    /// Google Gemini.
    Gemini,
}

impl Provider {
    /// Every provider. Add a new variant here too.
    pub const ALL: [Self; 1] = [Self::Gemini];

    /// Name as written in config and model ids.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Gemini => "gemini",
        }
    }

    /// Fixed facts.
    #[must_use]
    pub const fn profile(self) -> &'static ProviderProfile {
        match self {
            Self::Gemini => &GEMINI,
        }
    }

    /// Params for a new entity: the default model and knobs.
    #[must_use]
    pub fn default_params(self) -> EntityParams {
        EntityParams {
            provider: self,
            model: models(self)[0].into(),
            generation: self.profile().generation,
        }
    }
}

impl fmt::Display for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Provider {
    type Err = UnknownProvider;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|p| p.name() == s)
            .ok_or(UnknownProvider)
    }
}

/// A name that is no supported provider. Never carries the input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UnknownProvider;

impl fmt::Display for UnknownProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("unknown provider")
    }
}

impl Error for UnknownProvider {}

/// Reasoning effort. Each provider maps it to its own scale.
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

/// The model and knobs one session, tab or subagent runs on.
#[derive(Clone, PartialEq, Debug)]
pub struct EntityParams {
    /// Provider serving the model.
    pub provider: Provider,
    /// Bare model id, e.g. `gemini-3.8-flash`.
    pub model: Box<str>,
    /// Knobs for each call.
    pub generation: Generation,
}

/// Fixed facts about one provider.
#[derive(Debug)]
pub struct ProviderProfile {
    /// API root URL.
    pub base_url: &'static str,
    /// Default knobs for a new entity.
    pub generation: Generation,
}

const GEMINI: ProviderProfile = ProviderProfile {
    base_url: "https://generativelanguage.googleapis.com/v1beta",
    generation: Generation {
        effort: Effort::Medium,
        max_output: 8192,
        temperature: None,
    },
};

/// Providers the user declared. A bit set: `Copy`, no heap, up to 8 providers.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Providers(u8);

const _: () = assert!(Provider::ALL.len() <= 8);

impl Providers {
    /// This set plus `provider`.
    #[must_use]
    pub const fn with(self, provider: Provider) -> Self {
        Self(self.0 | bit(provider))
    }

    /// Whether `provider` is declared.
    #[must_use]
    pub const fn contains(self, provider: Provider) -> bool {
        self.0 & bit(provider) != 0
    }
}

const fn bit(provider: Provider) -> u8 {
    1 << provider as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for p in Provider::ALL {
            assert_eq!(p.name().parse(), Ok(p));
        }
        assert_eq!("nope".parse::<Provider>(), Err(UnknownProvider));
    }

    #[test]
    fn default_params_use_the_first_model() {
        let params = Provider::Gemini.default_params();
        assert_eq!(params.provider, Provider::Gemini);
        assert_eq!(&*params.model, "gemini-3.8-flash");
    }

    #[test]
    fn providers_hold_only_what_was_added() {
        let declared = Providers::default().with(Provider::Gemini);
        assert!(declared.contains(Provider::Gemini));
        assert!(!Providers::default().contains(Provider::Gemini));
    }
}
