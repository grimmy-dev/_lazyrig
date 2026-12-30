//! Runs a settings file in a small sandbox. Knows lua and its limits, not what a key means.

use mlua::{Error, HookTriggers, Lua, LuaOptions, StdLib, Table, Value, VmState, chunk::ChunkMode};

use crate::INIT_FILE;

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
/// Tables that exist before the file runs, so `providers.x = {}` works on the first line.
const SEEDED: [&str; 2] = ["limits", "providers"];

/// Runs `text` and hands the globals it set to `build`. The lua state ends with this call.
/// The error is one line that names the file and, when lua knows it, the line.
pub(crate) fn run<R>(
    text: &str,
    build: impl FnOnce(&Table) -> mlua::Result<R>,
) -> Result<R, String> {
    exec(INIT_FILE, text)
        .and_then(|(_lua, env, returned)| {
            if returned.is_nil() {
                build(&env)
            } else {
                Err(Error::runtime(
                    "returns a value; set globals instead, such as `model = \"...\"`",
                ))
            }
        })
        .map_err(|e| describe(INIT_FILE, &e))
}

/// Like [`run`], for the value that the file `name` returns.
pub(crate) fn returned<R>(
    name: &str,
    text: &str,
    build: impl FnOnce(Value) -> mlua::Result<R>,
) -> Result<R, String> {
    exec(name, text)
        .and_then(|(_lua, _, returned)| build(returned))
        .map_err(|e| describe(name, &e))
}

/// The globals that `text` set, what it returned, and the state they live in.
fn exec(name: &str, text: &str) -> mlua::Result<(Lua, Table, Value)> {
    let libs = StdLib::STRING | StdLib::TABLE | StdLib::MATH | StdLib::OS;
    let lua = Lua::new_with(libs, LuaOptions::default())?;
    lua.set_memory_limit(MEMORY_MAX)?;
    let limit = HookTriggers::new().every_nth_instruction(INSTRUCTIONS_MAX);
    lua.set_hook(limit, |_, _| -> mlua::Result<VmState> {
        Err(Error::runtime("runs too long"))
    })?;

    let env = lua.create_table()?;
    for name in SEEDED {
        env.raw_set(name, lua.create_table()?)?;
    }
    // The allowlist sits behind the env, so the env holds only what the file set.
    let behind = lua.create_table()?;
    behind.raw_set("__index", allowed(&lua)?)?;
    env.set_metatable(Some(behind))?;

    let returned: Value = lua
        .load(text)
        .set_name(format!("@{name}"))
        .set_mode(ChunkMode::Text)
        .set_environment(env.clone())
        .into_function()?
        .call(())?;
    Ok((lua, env, returned))
}

/// A table with only the allowed globals.
fn allowed(lua: &Lua) -> mlua::Result<Table> {
    let globals = lua.globals();
    let base = lua.create_table()?;
    for name in GLOBALS {
        base.raw_set(name, globals.raw_get::<Value>(name)?)?;
    }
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
            let seen = run(&format!("seen = type({name})"), |env| {
                env.raw_get::<String>("seen")
            });
            assert_eq!(seen.as_deref(), Ok("nil"), "{name}");
        }
        // A file starting with ESC is lua bytecode.
        assert!(run("\u{1b}Lua", |_| Ok(())).is_err());
    }

    #[test]
    fn a_returned_table_is_an_error() {
        let err = run("return { model = 'a/b' }", |_| Ok(())).unwrap_err();
        assert!(err.starts_with("init.lua: returns a value"), "{err}");
    }
}
