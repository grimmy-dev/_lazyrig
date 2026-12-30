//! What the model sees of a session: old turns as one line each, the last ones in full, then the steps of the
//! running turn.

use std::{fmt::Write, sync::Arc};

use lazyrig_core::{
    id::ConvId,
    ledger::Role,
    prompt::{DIGEST_MARK, Msg, Part, Step, ToolResult},
};
use lazyrig_ports::{Context, ContextError};
use lazyrig_store::{Line, Session, StoreError};

/// Tells the model how to read ARCHIVE and how to end a reply. It never changes, so a provider can cache it.
const FORMAT: &str = "## FORMAT
ARCHIVE: older turns, one per line: <id> <digest>. Get a full turn back with the recall tool.
End every final reply with ¤<what was asked> → <what was done or found>¤ on one line. The user does not see \
that line.";
/// Bytes per token, about. Only an estimate, to compare sizes.
const TOKEN_BYTES: usize = 4;
/// Stands for a tool result that was dropped.
const TRIMMED: &str = "(trimmed, call the tool again if you need it)";
/// Most bytes of a digest in its row.
const DIGEST_MAX: usize = 300;
/// Most bytes of the user's line in the row of a turn with no digest.
const HINT_MAX: usize = 100;

/// The messages of one session: the format with the archive, the last turns in full, then the steps of the
/// running turn. It keeps what it has read, so each turn reads only the new lines.
pub struct SessionContext {
    session: Arc<Session>,
    /// Most tokens of talk, as an estimate.
    limit: usize,
    /// The first one is the format with the archive, then `turns`, then the running turn's steps.
    messages: Vec<Msg>,
    /// The turns that are sent in full, oldest first. The last one is running.
    turns: Vec<Turn>,
    /// Last line read.
    last: i64,
    /// Tokens of the last step's prompt, as the provider counted them. `0` before the first step.
    prompt: usize,
    /// Bytes added since that prompt.
    added: usize,
}

/// One turn that is sent in full.
struct Turn {
    id: ConvId,
    /// Its text in the archive, later.
    row: String,
    /// How many of `messages` it has.
    messages: usize,
}

impl SessionContext {
    /// The context of `session`. Over `limit` tokens, old turns become one line each. Reads nothing yet.
    #[must_use]
    pub fn new(session: Arc<Session>, limit: u32) -> Self {
        Self {
            session,
            limit: limit as usize,
            messages: vec![text(Role::User, FORMAT.to_owned())],
            turns: Vec::new(),
            last: 0,
            prompt: 0,
            added: 0,
        }
    }

    /// Where the steps of the running turn start.
    fn steps_at(&self) -> usize {
        1 + self.turns.iter().map(|turn| turn.messages).sum::<usize>()
    }

    /// Adds one stored line to its turn.
    fn add(&mut self, line: Line) {
        if self.turns.last().is_none_or(|turn| turn.id != line.conv) {
            self.turns.push(Turn {
                id: line.conv,
                row: format!("(no digest) {}", first_line(&line.content, HINT_MAX)),
                messages: 0,
            });
        }
        let Some(turn) = self.turns.last_mut() else {
            return;
        };
        let mut content = line.content;
        if let Some(digest) = line.digest {
            first_line(&digest, DIGEST_MAX).clone_into(&mut turn.row);
            // As the model wrote it: a history with no digests teaches it to leave them out.
            let _ = write!(content, "\n{DIGEST_MARK}{digest}{DIGEST_MARK}");
        }
        // A turn can end with no text, and some providers refuse an empty message.
        if !content.is_empty() {
            turn.messages += 1;
            self.messages.push(text(line.role, content));
        }
    }

    /// Over the limit, moves old turns to the archive, down to half: then it is many turns to the next time.
    fn archive(&mut self) {
        if tokens(&self.messages) <= self.limit {
            return;
        }
        // The running turn is no candidate, and `cut` keeps the last closed one.
        let closed = self.turns.len().saturating_sub(1);
        let (mut rows, mut full, mut at) = (Vec::new(), Vec::new(), 1);
        for turn in &self.turns[..closed] {
            rows.push(row_line(turn).len() / TOKEN_BYTES);
            full.push(tokens(&self.messages[at..at + turn.messages]));
            at += turn.messages;
        }
        let base = tokens(&self.messages[..1]) + tokens(&self.messages[at..]);
        let first = cut(base, &rows, &full, self.limit / 2);

        let archived: Vec<Turn> = self.turns.drain(..first).collect();
        let gone: usize = archived.iter().map(|turn| turn.messages).sum();
        self.messages.drain(1..=gone);
        if let Msg::User(parts) = &mut self.messages[0]
            && let Some(Part::Text { text: head }) = parts.first_mut()
            && !archived.is_empty()
        {
            if head.len() == FORMAT.len() {
                head.push_str("\n## ARCHIVE");
            }
            head.extend(archived.iter().map(row_line));
        }
    }

    /// In a running turn over the limit, drops the oldest tool results, down to three quarters. Never the last
    /// ones: the model has not seen them.
    fn trim(&mut self) {
        // The provider's count is exact for all it saw. Not every provider gives one.
        let size = match self.prompt {
            0 => tokens(&self.messages),
            prompt => prompt + self.added / TOKEN_BYTES,
        };
        if size <= self.limit {
            return;
        }
        let mut over = size.saturating_sub(self.limit / 4 * 3);
        let (steps, newest) = (self.steps_at(), self.messages.len() - 1);
        for msg in &mut self.messages[steps..newest] {
            let Msg::Tool(results) = msg else { continue };
            for result in results.iter_mut().filter(|r| r.text.len() > TRIMMED.len()) {
                if over == 0 {
                    return;
                }
                over = over.saturating_sub((result.text.len() - TRIMMED.len()) / TOKEN_BYTES);
                TRIMMED.clone_into(&mut result.text);
            }
        }
    }
}

impl Context for SessionContext {
    fn build(&mut self) -> Result<(), ContextError> {
        let lines = self.session.lines_after(self.last).map_err(source)?;
        // The last turn's steps are in its stored line now.
        self.messages.truncate(self.steps_at());
        (self.prompt, self.added) = (0, 0);
        for line in lines {
            self.last = line.id;
            self.add(line);
        }
        self.archive();
        Ok(())
    }

    fn step(&mut self, step: Step) {
        let used = step.usage;
        self.prompt = [used.input, used.cache_read, used.cache_write]
            .iter()
            .fold(0, |sum: usize, &n| sum.saturating_add(n as usize));
        self.added = step.parts.iter().map(part_bytes).sum();
        self.messages.push(Msg::Assistant(step.parts));
    }

    fn feed(&mut self, results: Vec<ToolResult>) {
        self.added += results
            .iter()
            .map(|result| result.text.len())
            .sum::<usize>();
        self.messages.push(Msg::Tool(results));
        self.trim();
    }

    fn messages(&self) -> &[Msg] {
        &self.messages
    }
}

/// How many of the oldest turns go to the archive. `rows` and `full` are the size of each as a row and whole;
/// `base` is the rest. The last one always stays. One pass is exact: a turn kept in full frees only its own row.
fn cut(base: usize, rows: &[usize], full: &[usize], target: usize) -> usize {
    let mut size = base + rows.iter().sum::<usize>();
    for (i, (row, whole)) in rows.iter().zip(full).enumerate().rev() {
        size = size - row + whole;
        if size > target && i + 1 < rows.len() {
            return i + 1;
        }
    }
    0
}

/// The archive line of a turn, with the line break before it.
fn row_line(turn: &Turn) -> String {
    format!("\n{} {}", turn.id, turn.row)
}

/// The first line of `text`, at most `max` bytes.
fn first_line(text: &str, max: usize) -> &str {
    let line = text.trim().lines().next().unwrap_or_default();
    &line[..line.floor_char_boundary(max)]
}

/// A message with one text.
fn text(role: Role, text: String) -> Msg {
    let parts = vec![Part::Text { text }];
    match role {
        Role::User => Msg::User(parts),
        Role::Assistant => Msg::Assistant(parts),
    }
}

/// About how many tokens the messages take.
fn tokens(messages: &[Msg]) -> usize {
    let bytes: usize = messages
        .iter()
        .map(|msg| match msg {
            Msg::User(parts) | Msg::Assistant(parts) => parts.iter().map(part_bytes).sum::<usize>(),
            Msg::Tool(results) => results.iter().map(|result| result.text.len()).sum(),
        })
        .sum();
    bytes / TOKEN_BYTES
}

fn part_bytes(part: &Part) -> usize {
    match part {
        Part::Text { text } => text.len(),
        Part::Call(call) => call.name.len() + call.args.len(),
    }
}

/// The store's error as the port tells it.
#[expect(clippy::needless_pass_by_value, reason = "the shape `map_err` takes")]
fn source(err: StoreError) -> ContextError {
    ContextError::Source(err.to_string().into())
}

#[cfg(test)]
mod tests {
    use lazyrig_core::{
        ledger::{NewMessage, Turn as Join},
        prompt::UsageDelta,
        provider::{EntityParams, Generation},
    };
    use lazyrig_disk::paths::Project;
    use lazyrig_ports::Ledger;
    use lazyrig_store::Store;
    use tempfile::TempDir;

    use super::*;

    fn session() -> (TempDir, Arc<Session>) {
        let home = tempfile::tempdir().unwrap();
        let store = Store::open(&Project {
            home: home.path().to_path_buf(),
            dir: home.path().to_path_buf(),
            key: "p-1".into(),
        })
        .unwrap();
        let params = EntityParams {
            provider: "p".parse().unwrap(),
            model: "m1".into(),
            generation: Generation::default(),
        };
        let session = store.new_session(&params).unwrap();
        (home, Arc::new(session))
    }

    fn ask(session: &Session, content: &str) {
        let line = NewMessage {
            turn: Join::New,
            role: Role::User,
            content: content.to_owned(),
            digest: None,
            usage: None,
            duration: None,
        };
        session.append(line).unwrap();
    }

    fn reply(session: &Session, content: &str, digest: Option<&str>) {
        let line = NewMessage {
            turn: Join::Same,
            role: Role::Assistant,
            content: content.to_owned(),
            digest: digest.map(Into::into),
            usage: None,
            duration: None,
        };
        session.append(line).unwrap();
    }

    /// The text of each message, without the format.
    fn texts(ctx: &SessionContext) -> Vec<&str> {
        let one = |msg| match msg {
            &Msg::User(ref parts) | &Msg::Assistant(ref parts) => match &parts[..] {
                [Part::Text { text }] => text.as_str(),
                other => panic!("{other:?}"),
            },
            Msg::Tool(results) => results[0].text.as_str(),
        };
        ctx.messages()[1..].iter().map(one).collect()
    }

    fn head(ctx: &SessionContext) -> &str {
        let Msg::User(parts) = &ctx.messages()[0] else {
            panic!("no head");
        };
        let Part::Text { text } = &parts[0] else {
            panic!("no text");
        };
        text.strip_prefix(FORMAT).unwrap()
    }

    #[test]
    fn a_turn_sees_stored_lines_and_drops_old_steps() {
        let (_home, session) = session();
        let mut ctx = SessionContext::new(Arc::clone(&session), 1000);
        ask(&session, "q1");
        ctx.build().unwrap();
        ctx.step(Step {
            parts: vec![Part::Text {
                text: "step".into(),
            }],
            ..Step::default()
        });
        ctx.feed(vec![ToolResult {
            call_id: "1".into(),
            text: "r".to_owned(),
        }]);
        assert_eq!(texts(&ctx), ["q1", "step", "r"]);

        reply(&session, "a1", Some("q1 → a1"));
        ask(&session, "q2");
        reply(&session, "", None);
        ask(&session, "q3");
        ctx.build().unwrap();
        // The model sees its digest, so it goes on writing them.
        assert_eq!(texts(&ctx), ["q1", "a1\n¤q1 → a1¤", "q2", "q3"]);
        assert_eq!(head(&ctx), "");
    }

    #[test]
    fn over_the_limit_old_turns_become_rows() {
        let (_home, session) = session();
        let mut ctx = SessionContext::new(Arc::clone(&session), 1000);
        // About 200 tokens for each turn.
        let long = |name: &str| format!("{name} {}", "x".repeat(396));
        ask(&session, &format!("{}\nmore", long("q0")));
        reply(&session, &long("a0"), None);
        for n in 1..4 {
            ask(&session, &long(&format!("q{n}")));
            reply(
                &session,
                &long(&format!("a{n}")),
                Some(&format!("ask {n} → did {n}")),
            );
        }
        ask(&session, "now");
        ctx.build().unwrap();
        assert_eq!((texts(&ctx).len(), head(&ctx)), (9, ""), "all fits");

        reply(&session, "ok", Some("now → ok"));
        ask(&session, &long("q5"));
        reply(&session, &long("a5"), Some("ask 5 → did 5"));
        ask(&session, "next");
        ctx.build().unwrap();
        let hint = format!("q0 {}", "x".repeat(97));
        let rows = format!(
            "\n## ARCHIVE\nc0000000 (no digest) {hint}\nc0000001 ask 1 → did 1\nc0000002 ask 2 → did 2\nc0000003 ask 3 → did 3"
        );
        assert_eq!(head(&ctx), rows);
        let first: Vec<_> = texts(&ctx).iter().map(|text| &text[..2]).collect();
        assert_eq!(first, ["no", "ok", "q5", "a5", "ne"]);
        assert!(tokens(ctx.messages()) <= 500);

        // Another process makes the same rows, and a later cut adds to them.
        let mut other = SessionContext::new(Arc::clone(&session), 1000);
        other.build().unwrap();
        assert_eq!(other.messages(), ctx.messages());
        for n in 6..12 {
            reply(&session, &long("a"), Some(&format!("ask {n} → did {n}")));
            ask(&session, &long(&format!("q{n}")));
        }
        ctx.build().unwrap();
        assert!(head(&ctx).starts_with(&rows) && head(&ctx).len() > rows.len());
        assert_eq!(head(&ctx).matches("## ARCHIVE").count(), 1);
    }

    #[test]
    fn a_cut_keeps_what_fits_and_always_the_last_turn() {
        for (full, target, archived) in [
            (&[10, 10, 10][..], 100, 0),
            // 5 + 3 rows; the last two in full make 5 + 1 + 10 + 10.
            (&[10, 10, 10], 26, 1),
            (&[10, 10, 10], 25, 2),
            (&[10, 10, 900], 25, 2),
            (&[900], 25, 0),
            (&[], 25, 0),
        ] {
            let rows = vec![1; full.len()];
            assert_eq!(cut(5, &rows, full, target), archived, "{full:?} {target}");
        }
    }

    #[test]
    fn a_long_turn_drops_its_oldest_results_by_the_real_count() {
        let (_home, session) = session();
        ask(&session, "q");
        let mut ctx = SessionContext::new(session, 1000);
        ctx.build().unwrap();
        let mut run = |id: &str, prompt: u32, bytes: usize| {
            ctx.step(Step {
                parts: Vec::new(),
                usage: UsageDelta {
                    input: prompt,
                    ..UsageDelta::default()
                },
            });
            ctx.feed(vec![ToolResult {
                call_id: id.into(),
                text: "x".repeat(bytes),
            }]);
            let results = ctx.messages().iter().filter_map(|msg| match msg {
                Msg::Tool(results) => Some(results[0].text.len()),
                _ => None,
            });
            results.collect::<Vec<_>>()
        };
        let gone = TRIMMED.len();
        assert_eq!(run("0", 100, 800), [800]);
        assert_eq!(run("1", 400, 800), [800, 800]);
        // 900 + 200 is over 1000: down to 750 takes both old ones.
        assert_eq!(run("2", 900, 800), [gone, gone, 800]);
        // With no count from the provider, the estimate decides. The newest stays, whatever its size.
        assert_eq!(run("3", 0, 9000), [gone, gone, gone, 9000]);
    }
}
