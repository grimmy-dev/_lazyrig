//! The `@path` words of a user line. The agent reads them, a frontend can paint them.

/// Stands before a path.
const MARK: char = '@';
/// What can stand right before a mark. With another character it is a part of a word, as in a mail address.
const OPENERS: [char; 5] = ['(', '[', '{', '"', '\''];
/// Ends a sentence or a bracket, so it is no part of the path before it.
const CLOSERS: [char; 11] = [',', '.', ';', ':', '!', '?', ')', ']', '}', '"', '\''];

/// The paths that `text` names, in order: `@src/a.rs`, or `@"my notes.md"` for a path with a space.
#[must_use]
pub fn at_paths(text: &str) -> Vec<&str> {
    let mut paths = Vec::new();
    let mut rest = text;
    let mut before = None;
    while let Some(at) = rest.find(MARK) {
        let previous = rest[..at].chars().next_back().or(before);
        rest = &rest[at + MARK.len_utf8()..];
        before = Some(MARK);
        if previous.is_some_and(|c| !c.is_whitespace() && !OPENERS.contains(&c)) {
            continue;
        }
        let quoted = rest.strip_prefix('"').and_then(|inner| {
            let (path, _) = inner.split_once('"')?;
            (!path.contains('\n')).then_some(path)
        });
        let (path, len) = if let Some(path) = quoted {
            (path, path.len() + 2)
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            (rest[..end].trim_end_matches(CLOSERS), end)
        };
        if !path.is_empty() {
            paths.push(path);
            before = rest[..len].chars().next_back();
            rest = &rest[len..];
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_a_word_that_starts_with_the_mark() {
        for (text, want) in [
            ("", &[][..]),
            ("fix @src/a.rs", &["src/a.rs"]),
            ("@a @b\n@c/", &["a", "b", "c/"]),
            ("see @a.rs, (@b.rs) and @c.rs.", &["a.rs", "b.rs", "c.rs"]),
            (r#"@"my notes.md" @é"#, &["my notes.md", "é"]),
            // No closing quote: up to the space, like any other.
            (r#"@"my notes"#, &["\"my"]),
            ("me@example.com a@ @ @, a@@b", &[]),
            ("@@types/node", &["@types/node"]),
            ("@types/node@20", &["types/node@20"]),
        ] {
            assert_eq!(at_paths(text), want, "{text:?}");
        }
    }
}
