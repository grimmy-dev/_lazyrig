//! The text of one keyring item, and the check on a typed key.

use lazyrig_core::secret::Secret;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::AuthError;

/// Format version written into each item.
const VERSION: u16 = 1;
/// Longest key, in bytes.
const KEY_MAX: usize = 4096;

/// One item as JSON. No `Debug`: it holds the key.
#[derive(Serialize, Deserialize)]
struct Item<T> {
    v: u16,
    kind: Kind,
    value: T,
}

/// What `value` is.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    ApiKey,
}

/// A typed or pasted key, trimmed and checked. The input is wiped.
///
/// # Errors
/// [`AuthError::Invalid`] when it is empty, too long or holds anything but visible ASCII.
pub fn parse_key(input: String) -> Result<Secret, AuthError> {
    let input = Zeroizing::new(input);
    let key = input.trim();
    if key.is_empty() {
        return Err(AuthError::Invalid("is empty"));
    }
    if key.len() > KEY_MAX {
        return Err(AuthError::Invalid("is longer than 4096 bytes"));
    }
    if !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(AuthError::Invalid(
            "holds a space or a character that is not visible ASCII",
        ));
    }
    Ok(Secret::new(key.to_owned()))
}

/// The item text for `key`.
pub(crate) fn render(key: &Secret) -> Result<Zeroizing<Vec<u8>>, AuthError> {
    // Room for every byte escaped, so the buffer never moves and leaves a copy behind.
    let mut text = Zeroizing::new(Vec::with_capacity(key.expose().len() * 2 + 64));
    let item = Item {
        v: VERSION,
        kind: Kind::ApiKey,
        value: key.expose(),
    };
    serde_json::to_writer(&mut *text, &item).map_err(|_| AuthError::Unreadable)?;
    Ok(text)
}

/// The key in an item. The parse error is dropped: it can quote the key.
pub(crate) fn read(text: &[u8]) -> Result<Secret, AuthError> {
    let item: Item<String> = serde_json::from_slice(text).map_err(|_| AuthError::Unreadable)?;
    let key = Secret::new(item.value);
    if item.v == VERSION {
        Ok(key)
    } else {
        Err(AuthError::Unreadable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_key_is_trimmed_and_checked() {
        let key = parse_key(" sk-\"1\\\n".to_owned()).unwrap();
        assert_eq!(key.expose(), "sk-\"1\\");
        assert_eq!(read(&render(&key).unwrap()).unwrap().expose(), key.expose());

        for bad in ["", " \n", "a b", "a\u{7}b", "é", &"k".repeat(KEY_MAX + 1)] {
            assert!(parse_key(bad.to_owned()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_unknown_item_is_unreadable() {
        for text in [r#"{"v":9,"kind":"api_key","value":"k"}"#, "k", ""] {
            assert!(
                matches!(read(text.as_bytes()), Err(AuthError::Unreadable)),
                "{text}"
            );
        }
    }
}
