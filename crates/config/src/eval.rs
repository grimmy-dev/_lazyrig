//! Runs a settings file in a small sandbox. Knows lua and its limits, not what a key means.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use mlua::{
    Error, Function, HookTriggers, Lua, LuaOptions, MultiValue, StdLib, Table, Value, VmState,
    chunk::ChunkMode,
};

/// Most memory the lua state may use.
const MEMORY_MAX: usize = 8 << 20;
/// Most instructions one run may take. A normal file needs a few thousand.
const INSTRUCTIONS_MAX: u32 = 10_000_000;
/// Longest lua error kept: lua can quote text from the file in it.
const ERROR_MAX: usize = 256;

/// The globals a file can see. An allowlist, so a new lua version adds nothing by itself.
/// No `pcall`: it would let a file catch the instruction limit and run forever.
const GLOBALS: [&str; 12] = [
    "assert", "string", "table", "math", "pairs", "ipairs", "next", "type", "tostring", "tonumber",
    "select", "error",
];
/// The parts of `os` a file can see.
const OS: [&str; 3] = ["time", "date", "getenv"];

/// What a file may use.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Power {
    /// Tables and literals. No function exists, so a file that lazyrig wrote can only be data.
    Data,
    /// Full lua, without what reaches out of the file.
    Logic,
}

/// The globals that a file set.
pub(crate) struct Globals {
    set: Table,
    lines: Lines,
}

/// Where each `group.name` was set last.
type Lines = Rc<RefCell<BTreeMap<String, u32>>>;

impl Globals {
    /// The global `name`, nil when the file did not set it.
    pub(crate) fn get(&self, name: &str) -> mlua::Result<Value> {
        match self.set.raw_get(name)? {
            Value::Table(table) => unwatched(table).map(Value::Table),
            value => Ok(value),
        }
    }

    /// The names of all of them.
    pub(crate) fn names(&self) -> mlua::Result<Vec<Value>> {
        let names = self.set.pairs::<Value, Value>();
        names.map(|pair| pair.map(|(name, _)| name)).collect()
    }

    /// The line that set `key`, which is `group.name`.
    pub(crate) fn line(&self, key: &str) -> Option<u32> {
        self.lines.borrow().get(key).copied()
    }
}

/// Runs the file `name` and hands the globals it set to `build`. Each of `groups` is a table from the start, so
/// `limits.x = 1` works on the first line. The lua state ends with this call.
/// The error is one line that names the file and, when lua knows it, the line.
pub(crate) fn run<R>(
    name: &str,
    text: &str,
    power: Power,
    groups: &[&'static str],
    build: impl FnOnce(&Globals) -> mlua::Result<R>,
) -> Result<R, String> {
    exec(name, text, power, groups)
        .and_then(|(_lua, globals, returned)| {
            if returned.is_nil() {
                build(&globals)
            } else {
                Err(Error::runtime(
                    "returns a value; set globals instead, such as `defaults.model = \"...\"`",
                ))
            }
        })
        .map_err(|e| describe(name, &e))
}

/// Like [`run`], for the value that the file `name` returns.
pub(crate) fn returned<R>(
    name: &str,
    text: &str,
    build: impl FnOnce(Value) -> mlua::Result<R>,
) -> Result<R, String> {
    exec(name, text, Power::Logic, &[])
        .and_then(|(_lua, _, returned)| build(returned))
        .map_err(|e| describe(name, &e))
}

/// The globals that `text` set, what it returned, and the state they live in.
fn exec(
    name: &str,
    text: &str,
    power: Power,
    groups: &[&'static str],
) -> mlua::Result<(Lua, Globals, Value)> {
    let libs = match power {
        // Without the string library not even `("x"):rep(9)` works.
        Power::Data => StdLib::NONE,
        Power::Logic => StdLib::STRING | StdLib::TABLE | StdLib::MATH | StdLib::OS,
    };
    let lua = Lua::new_with(libs, LuaOptions::default())?;
    lua.set_memory_limit(MEMORY_MAX)?;
    let limit = HookTriggers::new().every_nth_instruction(INSTRUCTIONS_MAX);
    lua.set_hook(limit, |_, _| -> mlua::Result<VmState> {
        Err(Error::runtime("runs too long"))
    })?;

    let lines = Lines::default();
    let set = lua.create_table()?;
    for group in groups {
        let table = lua.create_table()?;
        watch(&lua, group, &table, &lines)?;
        set.raw_set(*group, table)?;
    }
    if power == Power::Logic {
        // Behind what the file set, so the two never mix.
        let behind = lua.create_table()?;
        behind.raw_set("__index", allowed(&lua)?)?;
        set.set_metatable(Some(behind))?;
    }
    // The env itself stays empty: only then does lua report each global that the file sets.
    let env = lua.create_table()?;
    let meta = lua.create_table()?;
    meta.raw_set("__index", &set)?;
    let (into, seen, known) = (set.clone(), Rc::clone(&lines), groups.to_vec());
    let on_set = lua.create_function(move |lua, (_, name, value): (Table, Value, Value)| {
        let group = known.iter().find(|group| is_text(&name, group));
        if let (Some(group), Value::Table(table)) = (group, &value) {
            watch(lua, group, table, &seen)?;
        }
        into.raw_set(name, value)
    })?;
    meta.raw_set("__newindex", on_set)?;
    env.set_metatable(Some(meta))?;

    let returned: Value = lua
        .load(text)
        .set_name(format!("@{name}"))
        .set_mode(ChunkMode::Text)
        .set_environment(env)
        .into_function()?
        .call(())?;
    Ok((lua, Globals { set, lines }, returned))
}

/// Makes `table` report each value that goes into it, so `lines` learns where `group` was set. What it holds moves
/// to a table behind it: lua reports only a name that is not there. It stays the same table for the file, so every
/// other name for it still works.
fn watch(lua: &Lua, group: &'static str, table: &Table, lines: &Lines) -> mlua::Result<()> {
    if table.metatable().is_some() {
        // `limits = limits`. Only this function gives a table a metatable.
        return Ok(());
    }
    let note = move |lua: &Lua, lines: &Lines, name: &Value| {
        // Level 0 is the function that lua called, 1 the code of the file.
        let line = lua.inspect_stack(1, |at| {
            let line = at.current_line()?;
            u32::try_from(line).ok()
        });
        if let (Value::String(name), Some(Some(line))) = (name, line) {
            let key = format!("{group}.{}", name.to_string_lossy());
            lines.borrow_mut().insert(key, line);
        }
    };
    let behind = lua.create_table()?;
    for pair in table.pairs::<Value, Value>() {
        let (name, value) = pair?;
        note(lua, lines, &name);
        behind.raw_set(name, value)?;
    }
    table.clear()?;

    let meta = lua.create_table()?;
    meta.raw_set("__index", &behind)?;
    let (into, lines) = (behind.clone(), Rc::clone(lines));
    let on_set = lua.create_function(move |lua, (_, name, value): (Table, Value, Value)| {
        note(lua, &lines, &name);
        into.raw_set(name, value)
    })?;
    meta.raw_set("__newindex", on_set)?;
    let next: Value = lua.globals().raw_get("next")?;
    let all =
        lua.create_function(move |_, _: Table| Ok((next.clone(), behind.clone(), Value::Nil)))?;
    meta.raw_set("__pairs", all)?;
    table.set_metatable(Some(meta))
}

/// The table that holds the values of `table`: another one when it is watched.
fn unwatched(table: Table) -> mlua::Result<Table> {
    match table.metatable() {
        Some(meta) => meta.raw_get("__index"),
        None => Ok(table),
    }
}

fn is_text(value: &Value, text: &str) -> bool {
    matches!(value, Value::String(value) if *value == text)
}

/// A table with only the allowed globals.
fn allowed(lua: &Lua) -> mlua::Result<Table> {
    let globals = lua.globals();
    let base = lua.create_table()?;
    for name in GLOBALS {
        base.raw_set(name, globals.raw_get::<Value>(name)?)?;
    }
    // The one of lua takes a watched table for an empty one.
    let plain: Function = globals.raw_get("next")?;
    let next = lua.create_function(move |_, (table, name): (Table, Value)| {
        plain.call::<MultiValue>((unwatched(table)?, name))
    })?;
    base.raw_set("next", next)?;
    let (full, os) = (globals.raw_get::<Table>("os")?, lua.create_table()?);
    for name in OS {
        os.raw_set(name, full.raw_get::<Value>(name)?)?;
    }
    base.raw_set("os", os)?;
    Ok(base)
}

/// The first line of a lua error, starting with `name`, the file.
fn describe(name: &str, err: &Error) -> String {
    let message = match err {
        Error::CallbackError { cause, .. } => return describe(name, cause),
        Error::SyntaxError { message, .. }
        | Error::RuntimeError(message)
        | Error::MemoryError(message) => message.clone(),
        other => other.to_string(),
    };
    let line: String = message
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(ERROR_MAX)
        .collect();
    if line.starts_with(name) {
        line
    } else {
        format!("{name}: {line}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init<R>(text: &str, build: impl FnOnce(&Globals) -> mlua::Result<R>) -> Result<R, String> {
        run("init.lua", text, Power::Logic, &["theme", "keys"], build)
    }

    #[test]
    fn a_file_sees_only_the_allowlist() {
        for name in [
            "io",
            "load",
            "loadstring",
            "dofile",
            "loadfile",
            "require",
            "package",
            "debug",
            "pcall",
            "xpcall",
            "setmetatable",
            "getmetatable",
            "rawset",
            "collectgarbage",
            "print",
            "_G",
            "coroutine",
            "os.execute",
            "os.remove",
            "os.exit",
        ] {
            let seen = init(&format!("seen = type({name})"), |globals| {
                globals.get("seen")?.to_string()
            });
            assert_eq!(seen.as_deref(), Ok("nil"), "{name}");
        }
        // A file starting with ESC is lua bytecode.
        assert!(init("\u{1b}Lua", |_| Ok(())).is_err());
    }

    #[test]
    fn a_returned_table_is_an_error() {
        let err = init("return { model = 'a/b' }", |_| Ok(())).unwrap_err();
        assert!(err.starts_with("init.lua: returns a value"), "{err}");
    }

    #[test]
    fn each_value_knows_the_line_that_set_it_last() {
        let text = "theme.name = 'a'
            local function both(x) theme.corners = x end
            both('round')
            if theme.name == 'a' then theme.name = 'b' end
            keys = { quit = 'q' }
            seen = ''
            for name in pairs(theme) do seen = seen .. #name .. ' ' end";
        let (name, lines, seen) = init(text, |globals| {
            let Value::Table(theme) = globals.get("theme")? else {
                return Err(Error::runtime("no table"));
            };
            let lines = ["theme.name", "theme.corners", "keys.quit", "keys.other"];
            Ok((
                theme.raw_get::<String>("name")?,
                lines.map(|key| globals.line(key)),
                globals.get("seen")?.to_string()?.len(),
            ))
        })
        .unwrap();
        assert_eq!(name, "b");
        assert_eq!(lines, [Some(4), Some(2), Some(5), None]);
        assert_eq!(seen, "4 7 ".len());
    }

    #[test]
    fn a_watched_group_is_still_a_normal_table() {
        for (text, want) in [
            ("theme.name = 'a' theme = theme", "a"),
            ("theme.name = 'a' theme = theme or {}", "a"),
            ("local t = {} theme = t t.name = 'a'", "a"),
            (
                "local t = { name = 'a' } theme = t t.name = t.name .. 'b'",
                "ab",
            ),
            ("theme.x = 1 theme.name = next(theme)", "x"),
            ("theme.name = type(next(theme))", "nil"),
            (
                "local t = { 7 } theme.name = 'n' .. select(2, next(t))",
                "n7",
            ),
        ] {
            let name = init(text, |globals| match globals.get("theme")? {
                Value::Table(theme) => theme.raw_get::<String>("name"),
                other => other.to_string(),
            });
            assert_eq!(name.as_deref(), Ok(want), "{text}");
        }
    }

    #[test]
    fn a_data_file_has_no_function() {
        for text in [
            "x = os.getenv('HOME')",
            "x = ('a'):rep(9)",
            "x = tostring(1)",
            "x = pairs({})",
            "x = string.rep('a', 9)",
        ] {
            let got = run("lazyrig.lua", text, Power::Data, &["theme"], |_| Ok(()));
            assert!(got.unwrap_err().starts_with("lazyrig.lua:1: "), "{text}");
        }
        let got = run(
            "lazyrig.lua",
            "theme.name = 'a'",
            Power::Data,
            &["theme"],
            |_| Ok(()),
        );
        assert_eq!(got, Ok(()));
    }
}
