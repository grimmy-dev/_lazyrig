//! What a typed line means. One grammar for every frontend.

/// A typed line, read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Parsed<'a> {
    /// Nothing to send.
    Empty,
    /// A message for the model, as typed.
    Text(&'a str),
    /// A command for lazyrig.
    Slash(Slash),
}

/// A command that starts with `/`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Slash {
    /// Show the commands.
    Help,
    /// End the session.
    Exit,
}

/// One row of the command list.
#[derive(Debug)]
pub struct SlashDef {
    /// Its name, with no `/`.
    pub name: &'static str,
    /// What it does, in a few words.
    pub about: &'static str,
    /// What it means.
    pub slash: Slash,
}

/// Every command, in the order the user sees them.
pub const COMMANDS: [SlashDef; 2] = [
    SlashDef {
        name: "help",
        about: "show the commands",
        slash: Slash::Help,
    },
    SlashDef {
        name: "exit",
        about: "end the session",
        slash: Slash::Exit,
    },
];

/// Reads one line. A command is the first word, right at the start. An unknown one is a message, so a line can
/// start with a path such as `/etc/hosts`.
#[must_use]
pub fn parse(line: &str) -> Parsed<'_> {
    let Some(word) = line.split_whitespace().next() else {
        return Parsed::Empty;
    };
    let name = word.strip_prefix('/').filter(|_| line.starts_with('/'));
    let known = name.and_then(|name| COMMANDS.iter().find(|def| def.name == name));
    known.map_or(Parsed::Text(line), |def| Parsed::Slash(def.slash))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_first_word_is_a_command() {
        for (line, want) in [
            ("", Parsed::Empty),
            ("  \t ", Parsed::Empty),
            ("/exit", Parsed::Slash(Slash::Exit)),
            ("/help  me", Parsed::Slash(Slash::Help)),
            ("/etc/hosts is odd", Parsed::Text("/etc/hosts is odd")),
            ("/xyz hi", Parsed::Text("/xyz hi")),
            ("/", Parsed::Text("/")),
            ("/Exit", Parsed::Text("/Exit")),
            // A space in front sends the word itself.
            (" /exit", Parsed::Text(" /exit")),
            ("fix @a.rs ", Parsed::Text("fix @a.rs ")),
        ] {
            assert_eq!(parse(line), want, "{line:?}");
        }
    }
}
