//! The real binary over real pipes. No test reaches the network or the user's keyring.

use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
};

/// Runs lazyrig on `input` with a fresh home that holds `init`, and no keyring to reach.
fn lazyrig(args: &[&str], init: &str, input: &[u8]) -> Output {
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join("init.lua"), init).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_lazyrig"))
        .args(args)
        .env("LAZYRIG_HOME", home.path())
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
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
fn a_broken_config_exits_2_and_names_the_line() {
    let out = lazyrig(&["--plain"], "model = = 1", b"hi\n");

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let stderr = stderr(&out);
    assert!(stderr.contains("config: init.lua:1: "), "{stderr}");
    assert!(stderr.contains("no model is set"), "{stderr}");
}

// Only Linux finds its keyring through the environment, so only there can a test cut it off.
#[cfg(target_os = "linux")]
#[test]
fn without_a_keyring_the_turn_fails_and_stdout_stays_empty() {
    let init = r#"
        providers.p = { dialect = "chat-completions", base_url = "https://p.invalid" }
        model = "p/m1"
    "#;

    let out = lazyrig(&["--plain"], init, b"hi\n");

    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let stderr = stderr(&out);
    assert!(
        stderr.contains("* failed · credential, no keyring"),
        "{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_key_is_not_saved_or_printed() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::path("/models"))
        .respond_with(wiremock::ResponseTemplate::new(401))
        .expect(1)
        .mount(&server)
        .await;
    let init = format!(
        "providers.p = {{ dialect = 'chat-completions', base_url = '{}' }}",
        server.uri()
    );

    let out = lazyrig(&["key", "set", "p"], &init, b"not-a-real-key\n");

    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let stderr = stderr(&out);
    assert!(
        stderr.contains("p refused the key (HTTP 401); nothing saved"),
        "{stderr}"
    );
    assert!(!stderr.contains("not-a-real-key"), "{stderr}");
}
