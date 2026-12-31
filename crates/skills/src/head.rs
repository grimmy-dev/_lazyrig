//! The head of a `SKILL.md`: the lines between two `---`. Only the small part of YAML that skills use.

/// What stands around the head.
const FENCE: &str = "---";
/// Most chars kept of a description.
const ABOUT_MAX: usize = 1024;

/// What lazyrig needs from the head.
#[derive(Default, PartialEq, Eq, Debug)]
pub(crate) struct Head {
    /// `description`, on one line.
    pub about: String,
    /// `disable-model-invocation: true`.
    pub only_user: bool,
}

/// Splits a file in its head and its body. With no whole head all of it is body.
pub(crate) fn split(text: &str) -> (Head, &str) {
    let mut head = Head::default();
    let mut lines = text.split_inclusive('\n');
    let first = lines.next().unwrap_or_default();
    if first.trim_end() != FENCE {
        return (head, text);
    }
    let mut at = first.len();
    let mut in_about = false;
    for line in lines {
        at += line.len();
        if line.trim_end() == FENCE {
            head.about = head.about.chars().take(ABOUT_MAX).collect();
            return (head, &text[at..]);
        }
        // A value can go on over indented lines.
        if line.starts_with([' ', '\t']) || line.trim().is_empty() {
            if in_about {
                add_words(&mut head.about, line);
            }
            continue;
        }
        let (key, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.trim();
        in_about = key == "description";
        match key {
            // `>` and `|` only say that the text is on the next lines.
            "description" if !value.starts_with(['>', '|']) => {
                add_words(&mut head.about, &unquoted(value));
            }
            "disable-model-invocation" => head.only_user = unquoted(value) == "true",
            _ => {}
        }
    }
    (Head::default(), text)
}

/// Adds the words of `line`, with one space between them.
fn add_words(text: &mut String, line: &str) {
    for word in line.split_whitespace() {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(word);
    }
}

/// A value without the quotes around it, and without a comment after it.
fn unquoted(value: &str) -> String {
    let inner = |quote: char| value.strip_prefix(quote)?.rsplit_once(quote);
    match (inner('"'), inner('\'')) {
        (Some((inner, _)), _) => inner.replace("\\\"", "\"").replace("\\\\", "\\"),
        (_, Some((inner, _))) => inner.replace("''", "'"),
        _ => value
            .split(" #")
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_head_is_read_in_the_forms_that_skills_use() {
        for (text, about, only_user, body) in [
            (
                "---\nname: a\ndescription: Use it: now\n---\nbody\n",
                "Use it: now",
                false,
                "body\n",
            ),
            (
                "---\ndescription: \"Say \\\"hi\\\"\" # c\ndisable-model-invocation: true # mine\n---\n",
                "Say \"hi\"",
                true,
                "",
            ),
            (
                "---\r\ndescription: >\r\n  one\r\n  two\r\nmeta:\r\n  x: y\r\n---\r\nb",
                "one two",
                false,
                "b",
            ),
            ("no head", "", false, "no head"),
            (
                "---\ndescription: d\nno end",
                "",
                false,
                "---\ndescription: d\nno end",
            ),
            ("", "", false, ""),
        ] {
            let (head, rest) = split(text);
            let got = (&*head.about, head.only_user, rest);
            assert_eq!(got, (about, only_user, body), "{text:?}");
        }
    }
}
