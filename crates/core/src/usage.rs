//! What the model calls and the tool calls of a session, or of a whole project, added up to.

/// The model calls and the tool calls, added up.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Report {
    /// One row for each model, the most used first.
    pub models: Vec<ModelUse>,
    /// One row for each tool, the most used first.
    pub tools: Vec<ToolUse>,
}

/// What one model was used for.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct ModelUse {
    /// `provider/model`.
    pub model: Box<str>,
    /// Turns it answered.
    pub turns: u64,
    /// Prompt tokens, cache excluded.
    pub input: u64,
    /// Reply tokens, thinking included.
    pub output: u64,
    /// Prompt tokens read from cache.
    pub cache_read: u64,
}

/// How often one tool ran.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ToolUse {
    /// Its name.
    pub name: Box<str>,
    /// Every call.
    pub calls: u64,
    /// The calls that gave an error.
    pub failed: u64,
}
