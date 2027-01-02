//! The real binary over real pipes. No test reaches the network or the user's keyring.

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output, Stdio},
};

use tempfile::TempDir;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

/// A fresh home with `text` in the settings file `name`.
fn home_with(name: &str, text: &str) -> TempDir {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config");
    fs::create_dir(&config).unwrap();
    fs::write(config.join(name), text).unwrap();
    home
}

/// A fresh home with the provider `p`, which nobody can reach, and the model `p/m1`.
fn home() -> TempDir {
    let provider = "providers.p = { dialect = 'chat-completions', base_url = 'https://p.invalid' }";
    let home = home_with("plugins.lua", provider);
    let init = home.path().join("config/init.lua");
    fs::write(init, "defaults.model = 'p/m1'").unwrap();
    home
}

/// The binary on `home`, with no keyring to reach.
fn lazyrig(home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lazyrig"));
    command
        .args(args)
        .env("LAZYRIG_HOME", home)
        // The skills of whoever runs the test stay out.
        .env("HOME", home)
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
        .env_remove("LAZYRIG_LOG");
    command
}

/// Runs `command` with `input` on stdin.
fn run(mut command: Command, input: &[u8]) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The pipe drops at the end of this line: that EOF ends the session.
    // A binary that stops at boot closes the pipe first, so a write error is fine.
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

#[test]
fn the_full_screen_needs_a_terminal() {
    let out = run(lazyrig(home().path(), &[]), b"hi\n");

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(stderr(&out).contains("lazyrig --plain"), "{out:?}");
}

#[test]
fn no_session_starts_without_all_rules_of_the_user() {
    let out = run(
        lazyrig(home_with("init.lua", "x = = 1").path(), &["--plain"]),
        b"hi\n",
    );

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let stderr = stderr(&out);
    assert!(stderr.contains("config: init.lua:1: "), "{stderr}");
    assert!(stderr.contains("No session starts"), "{stderr}");

    let home = home();
    let init = home.path().join("config/init.lua");
    for (rule, starts) in [("shel", false), ("shell", true)] {
        let text = format!("defaults.model = 'p/m1' permissions.deny = {{ {rule} = {{ 'rm*' }} }}");
        fs::write(&init, text).unwrap();
        let out = run(lazyrig(home.path(), &["--plain"]), b"");
        assert_eq!(
            out.status.code(),
            Some(if starts { 0 } else { 2 }),
            "{out:?}"
        );
    }
}

// Only Linux finds its keyring through the environment, so only there can a test cut it off.
#[cfg(target_os = "linux")]
#[test]
fn without_a_keyring_the_turn_fails_and_only_the_log_has_details() {
    let home = home();
    let out = run(lazyrig(home.path(), &["--plain"]), b"my question\n");

    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let stderr = stderr(&out);
    assert!(stderr.contains("credential, no keyring"), "{stderr}");
    assert!(!stderr.contains("WARN"), "{stderr}");

    let logs = home.path().join("data/logs");
    assert_eq!(
        fs::metadata(&logs).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let project = fs::read_dir(logs).unwrap().next().unwrap().unwrap().path();
    let file = fs::read_dir(project)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let log = fs::read_to_string(file).unwrap();
    for line in [
        "start version=",
        "turn failed why=\"credential\"",
        "exit code=1",
    ] {
        assert!(log.contains(line), "{line}: {log}");
    }
    assert!(!log.contains("question"), "{log}");
}

// The turns fail without a keyring, and that is enough: the user's line is saved before the model is asked.
#[cfg(target_os = "linux")]
#[test]
fn a_session_can_be_listed_and_opened_again() {
    let home = home();
    let out = run(lazyrig(home.path(), &["-r"]), b"");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(stderr(&out).contains("no sessions"), "{out:?}");

    let out = run(lazyrig(home.path(), &["--plain"]), b"first\tquestion\n");
    let first = stderr(&out);
    let (_, id) = first.split_once("lazyrig --plain -r ").expect(&first);
    let id = id.trim_end();

    let out = run(
        lazyrig(home.path(), &["--plain", "-r", id]),
        b"second question\n",
    );
    let second = stderr(&out);
    assert!(second.contains("p/m1 medium · resumed"), "{second}");
    assert!(
        second.ends_with(&format!("lazyrig --plain -r {id}\n")),
        "{second}"
    );

    // Still one session, under its first line.
    let out = run(lazyrig(home.path(), &["-r"]), b"");
    let list = String::from_utf8(out.stdout).unwrap();
    assert_eq!(list, format!("{id}  just now  first question\n"));
}

// Without a keyring each message is saved and then fails, which is all that a switch needs.
#[cfg(target_os = "linux")]
#[test]
fn one_run_can_leave_a_session_and_come_back_to_it() {
    let home = home();
    let skill = home.path().join(".agents/skills/plan");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\ndescription: to plan\n---\nhow",
    )
    .unwrap();
    let script = "/plan\n/skills\n/clear\nfirst\n/rename my  work\n/model p/m2 high\n/model q/x\n/clear\nsecond\n/sessions\n\
                  /resume nope\n/usage\n/tasks\n/stop t0000001\n/config\n";
    let out = run(lazyrig(home.path(), &["--plain"]), script.as_bytes());
    let shown = stderr(&out);
    for want in [
        "  skill plan loaded\n",
        "  /plan  to plan  (loaded)\n",
        "  this is a new session already\n",
        "  this session is now: my work\n",
        "  p/m2 · effort high\n  providers · p\n",
        "names no declared provider",
        "  just now  second  (open)\n",
        "  just now  my work\n",
        "  not a session id, see /sessions\n",
        "  nothing used yet\n",
        "  nothing runs in the background\n",
        "  nothing with that id runs",
        "  limits.auto_compact_at  150K  (50K to 1M)\n",
    ] {
        assert!(shown.contains(want), "{want:?}: {shown}");
    }
    let (_, first) = shown.split_once("to go back: /resume ").unwrap();
    let first = first.lines().next().unwrap();
    let (_, second) = shown.split_once("lazyrig --plain -r ").unwrap();
    let second = second.trim_end();
    assert_ne!(first, second);

    // Back to the first one, and this one is free again at once.
    let script =
        format!("/resume {first}\nthird\n/resume {second}\n/resume {second}\n/exit\nnever sent\n");
    let args = ["--plain", "-r", second];
    let shown = stderr(&run(lazyrig(home.path(), &args), script.as_bytes()));
    assert_eq!(
        shown.matches("p/m1 medium · resumed · /help\n").count(),
        3,
        "{shown}"
    );
    assert!(shown.contains("this session is open already"), "{shown}");
    assert_eq!(shown.matches("* Failed").count(), 1, "{shown}");
    assert!(shown.ends_with(&format!("-r {second}\n")), "{shown}");
}

#[test]
fn the_settings_can_be_changed_from_a_session() {
    let home = home();
    let file = home.path().join("warm.lua");
    fs::write(&file, "chat.message_style = 'bar'\nlimits.max_steps = 500").unwrap();
    let file = file.display();
    let script = format!(
        "/config set limits.idle_timeout 5m plain.markdown raw\n/config set limits.idle_timeout 10m nope 1\n\
         /config set defaults.model p/m2\n/config set limits.idle_timeout\n/config import {file}\n\
         /config import write {file}\n/config import nope.lua\n"
    );
    let out = run(lazyrig(home.path(), &["--plain"]), script.as_bytes());
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let shown = stderr(&out);
    for want in [
        "  ✓ limits.idle_timeout  2m → 5m\n  ✓ plain.markdown       light → raw\n  this counts from the next start\n",
        "  nope: unknown setting, see /config\n",
        "  defaults.model: init.lua:1 sets it and wins, change it there\n",
        "  usage: /config <group>",
        "  chat.message_style  filled → bar  not used yet\n  plain.markdown      raw → light\n  1 skipped: ",
        "  nothing is written yet. To write it: /config import write /",
        "  ✓ chat.message_style  filled → bar",
        "  to go back: /config import write /",
        "nope.lua cannot be read: entity not found\n",
    ] {
        assert!(shown.contains(want), "{want:?}: {shown}");
    }
    let text = fs::read_to_string(home.path().join("config/lazyrig.lua")).unwrap();
    assert!(
        text.ends_with(
            "format = 1\n\nchat.message_style = \"bar\"\nlimits.idle_timeout = \"5m\"\n"
        ),
        "{text}"
    );

    let out = run(lazyrig(home.path(), &["config", "schema"]), b"");
    let schema = String::from_utf8(out.stdout).unwrap();
    let row = "limits.idle_timeout\ttime\t10s to 1h\t2m\tno\n";
    assert!(schema.contains(row), "{schema}");
}

#[test]
fn a_closed_terminal_ends_the_session_in_order() {
    let home = home();
    for signal in ["-HUP", "-TERM", "-INT"] {
        let mut child = lazyrig(home.path(), &["--plain"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The header comes when it is ready.
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        stderr.read_line(&mut String::new()).unwrap();
        // A closed terminal also takes no more text.
        drop(stderr);
        // `wait` would close stdin, and that end of input could come before the signal.
        let _stdin = child.stdin.take();
        let pid = child.id().to_string();
        let sent = Command::new("kill").args([signal, &pid]).status().unwrap();
        assert!(sent.success());
        assert_eq!(child.wait().unwrap().code(), Some(130), "{signal}");
    }
}

#[test]
fn an_unknown_session_exits_2_and_says_what_to_do() {
    let home = home();
    let unknown = "01a2c5e9-440f-727e-924e-c91335bac9d2";
    for (id, why) in [
        (
            unknown,
            "no session 01a2c5e9-440f-727e-924e-c91335bac9d2. `lazyrig -r` lists them",
        ),
        ("nope", "not a session id"),
    ] {
        let out = run(lazyrig(home.path(), &["--plain", "-r", id]), b"hi\n");
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(stderr(&out).contains(why), "{out:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn provider_add_writes_the_block_and_a_refused_key_is_not_printed() {
    let server = MockServer::start().await;
    let record = serde_json::json!({
        "schema": 1, "name": "p", "dialect": "chat-completions",
        "base_url": server.uri(), "default_model": "m1"
    });
    Mock::given(path("/v1/providers/p"))
        .respond_with(ResponseTemplate::new(200).set_body_json(record))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/models"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&server)
        .await;
    let home = home_with("init.lua", "-- mine\n");
    let mut command = lazyrig(home.path(), &["provider", "add", "p"]);
    command.env("LAZYRIG_REGISTRY", server.uri());

    let out = run(command, b"not-a-real-key\n");

    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let stderr = stderr(&out);
    assert!(stderr.contains("p added to plugins.lua"), "{stderr}");
    assert!(
        stderr.contains("p refused the key (HTTP 401); nothing saved"),
        "{stderr}"
    );
    assert!(!stderr.contains("not-a-real-key"), "{stderr}");
    let text = |name: &str| fs::read_to_string(home.path().join("config").join(name)).unwrap();
    assert_eq!(text("init.lua"), "-- mine\n");
    assert!(text("plugins.lua").contains("providers[\"p\"]"));
    assert!(text("lazyrig.lua").ends_with("defaults.model = \"p/m1\"\n"));
}
