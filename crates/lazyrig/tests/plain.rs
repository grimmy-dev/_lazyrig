//! The real binary over real pipes, on the echo model.

use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
};

/// Runs `--plain` on `input` with a fresh home that holds `init`.
fn plain(init: &str, input: &[u8]) -> Output {
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join("init.lua"), init).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_lazyrig"))
        .arg("--plain")
        .env("LAZYRIG_HOME", home.path())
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

#[test]
fn echo_reply_goes_to_stdout_only() {
    let init = r#"
        providers.p = { dialect = "chat-completions", base_url = "https://p.invalid" }
        model = "p/m1"
    "#;

    let out = plain(init, b"hi\nthere\n");

    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "hi\nthere\n");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("p/m1"), "{stderr}");
    assert_eq!(stderr.matches("* done").count(), 2, "{stderr}");
}

#[test]
fn a_broken_config_exits_2_and_names_the_line() {
    let out = plain("model = = 1", b"hi\n");

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("config: init.lua:1: "), "{stderr}");
    assert!(stderr.contains("no model is set"), "{stderr}");
}
