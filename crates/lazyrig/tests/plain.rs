//! The real binary over real pipes, on the echo model.

use std::{
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn echo_reply_goes_to_stdout_only() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_lazyrig"))
        .arg("--plain")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The pipe drops at the end of this line: that EOF ends the session.
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"hi\nthere\n")
        .unwrap();

    let out = child.wait_with_output().unwrap();

    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "hi\nthere\n");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(stderr.matches("* done").count(), 2, "{stderr}");
}
