//! A key value that never prints and does not stay in memory after use.

use std::fmt;

use zeroize::Zeroize;

/// An API key or token. Not cloneable, hidden in `Debug`, wiped on drop.
// A `String`, not a `Box<str>`: the conversion can reallocate and leave an unwiped copy behind.
pub struct Secret(String);

impl Secret {
    /// Takes ownership of the key.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The key as text. Do not log or store it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_the_value() {
        let secret = Secret::new("k".to_owned());
        assert_eq!(format!("{secret:?}"), "<redacted>");
        assert_eq!(secret.expose(), "k");
    }
}
