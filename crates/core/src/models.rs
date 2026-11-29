//! Model ids per provider. The one place to add a model.

use crate::provider::Provider;

/// Model ids for `provider`, default first.
#[must_use]
pub const fn models(provider: Provider) -> &'static [&'static str] {
    match provider {
        Provider::Gemini => &["gemini-3.8-flash"],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_has_models() {
        for p in Provider::ALL {
            assert!(!models(p).is_empty(), "{p}");
        }
    }
}
