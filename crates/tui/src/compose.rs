//! What a typed line means. One grammar for every frontend.

/// A typed line, read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Parsed<'a> {
    /// Nothing to send.
    Empty,
    /// A message for the model, as typed.
    Text(&'a str),
    /// A command for lazyrig, and what stands after it.
    Slash(Slash, &'a str),
    /// The name of a skill, and what stands after it. With no such skill the line is a message.
    Skill(&'a str, &'a str),
}

/// A command that starts with `/`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Slash {
    /// Show the commands.
    Help,
    /// Start a new session.
    Clear,
    /// List the sessions of the project.
    Sessions,
    /// Go on with another session.
    Resume,
    /// Name this session.
    Rename,
    /// Show the tokens and tool calls.
    Usage,
    /// List what runs in the background.
    Tasks,
    /// Stop something in the background.
    Stop,
    /// Show or change the model.
    Model,
    /// List the skills.
    Skills,
    /// List the MCP servers.
    Mcp,
    /// Show or change the settings.
    Config,
    /// End the session.
    Exit,
}

/// One row of the command list.
#[derive(Debug)]
pub struct SlashDef {
    /// Its name, with no `/`.
    pub name: &'static str,
    /// What can stand after it: `<needed>` or `[free to add]`.
    pub args: &'static str,
    /// What it does, in a few words.
    pub about: &'static str,
    /// What it means.
    pub slash: Slash,
}

/// Every command, in the order the user sees them.
pub const COMMANDS: [SlashDef; 13] = [
    def("help", "", "show the commands", Slash::Help),
    def("clear", "", "start a new session", Slash::Clear),
    def(
        "sessions",
        "",
        "list the sessions of this project",
        Slash::Sessions,
    ),
    def(
        "resume",
        "<id>",
        "go on with another session",
        Slash::Resume,
    ),
    def("rename", "<name>", "name this session", Slash::Rename),
    def(
        "usage",
        "[session|project]",
        "show the tokens and tool calls",
        Slash::Usage,
    ),
    def(
        "tasks",
        "",
        "list the commands and subagents in the background",
        Slash::Tasks,
    ),
    def("stop", "<id>", "stop one of them", Slash::Stop),
    def(
        "model",
        "<provider/model> [effort]",
        "change the model of this session",
        Slash::Model,
    ),
    def(
        "skills",
        "",
        "list the skills, /<name> loads one",
        Slash::Skills,
    ),
    def(
        "mcp",
        "",
        "list the MCP servers and what is wrong with them",
        Slash::Mcp,
    ),
    def(
        "config",
        "[set|import]",
        "show or change the settings",
        Slash::Config,
    ),
    def("exit", "", "end the session", Slash::Exit),
];

const fn def(
    name: &'static str,
    args: &'static str,
    about: &'static str,
    slash: Slash,
) -> SlashDef {
    SlashDef {
        name,
        args,
        about,
        slash,
    }
}

/// Reads one line. A command or a skill is the first word, right at the start. A word that can be neither is a
/// message, so a line can start with a path such as `/etc/hosts`.
#[must_use]
pub fn parse(line: &str) -> Parsed<'_> {
    let Some(word) = line.split_whitespace().next() else {
        return Parsed::Empty;
    };
    let Some(name) = word.strip_prefix('/').filter(|_| line.starts_with('/')) else {
        return Parsed::Text(line);
    };
    let rest = line[word.len()..].trim();
    if let Some(def) = COMMANDS.iter().find(|def| def.name == name) {
        return Parsed::Slash(def.slash, rest);
    }
    let is_plain = |b: u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-');
    if !name.is_empty() && name.bytes().all(is_plain) {
        Parsed::Skill(name, rest)
    } else {
        Parsed::Text(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_first_word_is_a_command() {
        for (line, want) in [
            ("", Parsed::Empty),
            ("  \t ", Parsed::Empty),
            ("/exit", Parsed::Slash(Slash::Exit, "")),
            (
                "/rename  my é  bug ",
                Parsed::Slash(Slash::Rename, "my é  bug"),
            ),
            ("/etc/hosts is odd", Parsed::Text("/etc/hosts is odd")),
            ("/tdd  fix @a ", Parsed::Skill("tdd", "fix @a")),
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
