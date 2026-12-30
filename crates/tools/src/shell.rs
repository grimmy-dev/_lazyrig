//! `shell`: runs one command in the project folder.

use std::{
    fmt::Write,
    io::{self, PipeWriter},
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::Arc,
    time::Duration,
};

use lazyrig_core::{
    event::{ALWAYS_MAX, ApprovalRequest},
    prompt::ToolDef,
    scope::Scope,
    time::{Expiry, WatchKind},
};
use lazyrig_ports::{Clock, PreparedCall, ToolOutput};
use lazyrig_store::{Session, Spool};
use rustix::process::{Pid, Signal, kill_process_group};
use serde::Deserialize;
use tokio::{
    io::AsyncReadExt,
    net::unix::pipe::Receiver,
    process::{Child, Command},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::{
    blocking, danger, error::ToolError, failed, harmless, output::Output, printable, text::shown,
};

/// Longest command, in bytes. The user must read all of it before a yes.
const COMMAND_MAX: usize = 8 << 10;
/// Read buffer.
const READ_BUF: usize = 64 << 10;
/// How long a stopped command may clean up before it is killed.
const GRACE: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 2000 });
/// No color, no pager, no password prompt: nobody sees this terminal.
const ENV: [(&str, &str); 6] = [
    ("TERM", "dumb"),
    ("NO_COLOR", "1"),
    ("CLICOLOR", "0"),
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
    ("GIT_TERMINAL_PROMPT", "0"),
];

/// What the model sees.
pub(crate) const DEF: ToolDef = ToolDef {
    name: "shell",
    description: "Run a command with bash in the project folder, and get its output and exit code. Each \
                  call starts fresh: a cd or a variable lasts one call. There is no input, so a command \
                  that asks something fails. Everything it starts ends with it, so no servers in the \
                  background. A command that worked \
                  gives its last 40 lines, and a very long output loses its middle: recall gives all of it. The user is asked first, \
                  except for plain reads such as ls, cat, grep, git status and git diff of named files, alone or in a \
                  pipe. To read, search or change files, use the other tools.",
    params: r#"{"type":"object","properties":{"cmd":{"type":"string","description":"The command"},"timeout":{"type":"integer","description":"Most seconds it may run"}},"required":["cmd"]}"#,
};

/// Arguments from the model.
#[derive(Deserialize)]
struct Args {
    cmd: String,
    timeout: Option<u64>,
}

/// Checks a call. The question shows the whole command and why it asks; a harmless one has no question.
pub(crate) async fn prepare<'a>(
    root: &Path,
    clock: &Arc<dyn Clock>,
    session: &Arc<Session>,
    args: &str,
    stop: &'a CancellationToken,
) -> PreparedCall<'a> {
    let args: Args = match serde_json::from_str(args) {
        Ok(args) => args,
        Err(err) => return failed("", err.into()),
    };
    if args.cmd.len() > COMMAND_MAX {
        return failed(&args.cmd, ToolError::LongCommand(COMMAND_MAX));
    }
    let (root, clock, session) = (root.to_owned(), Arc::clone(clock), Arc::clone(session));
    let checked = blocking(move |_| {
        let why = harmless::reason_to_ask(&args.cmd, &root);
        Ok((args, root, why))
    });
    let (args, root, why) = match checked.await {
        Ok(checked) => checked,
        Err(err) => return failed("", err),
    };
    PreparedCall {
        label: printable(&args.cmd),
        ask: why.map(|why| ApprovalRequest {
            tool: DEF.name.into(),
            target: shown(&args.cmd).into(),
            why: why.into(),
            change: None,
            always: (args.cmd.len() <= ALWAYS_MAX && !danger::is_danger(&args.cmd))
                .then(|| args.cmd.as_str().into()),
        }),
        run: Box::pin(async move {
            match run(root, &*clock, session.spool(), &args, stop).await {
                Ok(output) => output,
                Err(err) => failed("", ToolError::Spawn(err.kind())).run.await,
            }
        }),
    }
}

/// Runs the command to its end, or until a stop or a timer ends it.
async fn run(
    root: PathBuf,
    clock: &dyn Clock,
    spool: Spool,
    args: &Args,
    stop: &CancellationToken,
) -> io::Result<ToolOutput> {
    let (reader, writer) = io::pipe()?;
    let mut reader = Receiver::from_owned_fd(OwnedFd::from(reader))?;
    let mut child = match spawn("bash", &args.cmd, &root, writer.try_clone()?) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            spawn("/bin/sh", &args.cmd, &root, writer)?
        }
        // The other end of the pipe closes with `writer`. Held open, the output would never end.
        spawned => {
            drop(writer);
            spawned?
        }
    };
    let group = Group::of(&child);

    let ended = stop.child_token();
    let limit = args.timeout.map(|secs| Duration::from_secs(secs.max(1)));
    let watch = clock.watch(
        WatchKind::Shell,
        Scope::Session,
        None,
        None,
        limit,
        ended.clone(),
    );
    let pulse = watch.pulse();
    let mut output = Output::kept_in(spool);
    let mut buf = vec![0; READ_BUF];
    let mut read = async |output: &mut Output| match reader.read(&mut buf).await {
        Ok(n) => {
            pulse.beat();
            output.push(&buf[..n]);
            n > 0
        }
        Err(err) => {
            let kind = err.kind();
            output.push(format!("\n(the rest of the output is lost: {kind})\n").as_bytes());
            false
        }
    };

    let mut is_open = true;
    let status = loop {
        tokio::select! {
            biased;
            () = ended.cancelled() => break None,
            // Before the read, so output that never pauses cannot hide the exit.
            status = child.wait() => break Some(status?),
            more = read(&mut output), if is_open => is_open = more,
        }
    };

    // The command is over or must end. What it left behind gets the same: a request, then the kill.
    group.signal(Signal::TERM);
    let _ = timeout(GRACE, async {
        // The pipe closes when the last process that writes to it is gone.
        while is_open {
            is_open = read(&mut output).await;
        }
        child.wait().await
    })
    .await;
    drop(group);
    if status.is_none() {
        child.wait().await?;
    }

    let end = match (status, watch.expired()) {
        (Some(status), _) => end_line(status),
        (None, Some(Expiry::Timeout)) => "ended: it ran past its time limit".to_owned(),
        (None, Some(Expiry::Stale)) => "ended: it gave no output for too long".to_owned(),
        (None, None) => "ended: the user stopped it".to_owned(),
    };
    let took = watch.finish().as_secs_f64();
    let passed = status.is_some_and(|status| status.success());
    let (mut text, kept) = output.finish(passed);
    let _ = write!(text, "{end} · {took:.1}s");
    Ok(ToolOutput {
        text,
        failed: !passed,
        change: None,
        kept,
        todo: None,
    })
}

/// Starts `program -c cmd` in its own process group, with output and errors in one pipe.
fn spawn(program: &str, cmd: &str, root: &Path, out: PipeWriter) -> io::Result<Child> {
    Command::new(program)
        .arg("-c")
        .arg(cmd)
        .current_dir(root)
        .envs(ENV)
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        .process_group(0)
        .spawn()
}

/// How the command ended by itself.
fn end_line(status: ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;

    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exit {code}"),
        (None, signal) => format!("killed by signal {}", signal.unwrap_or_default()),
    }
}

/// Every process of one command. Dropped, it kills them all, so none outlives the call.
struct Group(Option<Pid>);

impl Group {
    /// The group of a child that leads its own.
    fn of(child: &Child) -> Self {
        let id = child.id().and_then(|id| i32::try_from(id).ok());
        Self(id.and_then(Pid::from_raw))
    }

    fn signal(&self, signal: Signal) {
        if let Some(group) = self.0 {
            // Fails when all of them are gone, and that is the goal.
            let _ = kill_process_group(group, signal);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.signal(Signal::KILL);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use lazyrig_core::time::{Budget, Timeouts};
    use lazyrig_ticker::Ticker;
    use rustix::process::test_kill_process;
    use tempfile::TempDir;
    use tokio::time::sleep;

    use super::*;
    use crate::tests::session;

    /// A call that no timer ends.
    async fn call<'a>(home: &TempDir, cmd: &str, stop: &'a CancellationToken) -> PreparedCall<'a> {
        call_with(home, cmd, stop, Timeouts::default()).await
    }

    async fn call_with<'a>(
        home: &TempDir,
        cmd: &str,
        stop: &'a CancellationToken,
        timeouts: Timeouts,
    ) -> PreparedCall<'a> {
        let clock: Arc<dyn Clock> = Arc::new(Ticker::new(move || timeouts));
        let args = serde_json::json!({ "cmd": cmd }).to_string();
        let (_store, session) = session();
        prepare(home.path(), &clock, &session, &args, stop).await
    }

    /// The text without the time at its end.
    fn text(output: &ToolOutput) -> &str {
        output.text.rsplit_once(" · ").unwrap().0
    }

    /// Waits for the process id that a command writes to `file`.
    async fn pid_in(home: &TempDir, file: &str) -> Pid {
        for _ in 0..500 {
            let pid = fs::read_to_string(home.path().join(file)).unwrap_or_default();
            if let Some(pid) = pid.strip_suffix('\n') {
                return Pid::from_raw(pid.parse().unwrap()).unwrap();
            }
            sleep(Duration::from_millis(10)).await;
        }
        panic!("no pid in {file}");
    }

    /// Fails when the process is still there after 5 s.
    async fn assert_gone(pid: Pid) {
        for _ in 0..500 {
            if test_kill_process(pid).is_err() {
                return;
            }
            sleep(Duration::from_millis(10)).await;
        }
        panic!("{pid:?} is still there");
    }

    #[tokio::test]
    async fn output_and_errors_come_in_order_with_the_exit_code() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("here"), "").unwrap();
        let stop = CancellationToken::new();
        for (cmd, want, failed) in [
            ("echo a; echo b >&2; ls; exit 3", "a\nb\nhere\nexit 3", true),
            // No input: it ends at once.
            ("cat; printf $NO_COLOR$PAGER", "1cat\nexit 0", false),
            ("kill -9 $$", "killed by signal 9", true),
        ] {
            let got = call(&home, cmd, &stop).await.run.await;
            assert_eq!((text(&got), got.failed), (want, failed), "{cmd}");
        }
    }

    #[tokio::test]
    async fn long_output_is_short_for_the_model_and_whole_in_the_session() {
        let home = tempfile::tempdir().unwrap();
        let (_store, session) = session();
        let clock: Arc<dyn Clock> = Arc::new(Ticker::new(Timeouts::default));
        let stop = CancellationToken::new();
        let whole = |id| String::from_utf8(session.output(id).unwrap().unwrap()).unwrap();
        for (cmd, starts, ends, lines) in [
            // It worked: only the end counts.
            (
                "seq 100",
                "61\n62\n",
                "\n100\n(… 60 lines above · recall t0000000)\nexit 0",
                100,
            ),
            ("seq 40", "1\n2\n", "\n40\nexit 0", 40),
            ("seq 100; exit 1", "1\n2\n", "\n100\nexit 1", 100),
            (
                "seq 20000",
                "19961\n",
                "(… 19960 lines above · recall t0000003)\nexit 0",
                20_000,
            ),
            ("seq 20000; exit 1", "1\n2\n", "\n20000\nexit 1", 20_000),
        ] {
            let args = serde_json::json!({ "cmd": cmd }).to_string();
            let call = prepare(home.path(), &clock, &session, &args, &stop).await;
            let got = call.run.await;
            let got_text = text(&got);
            assert!(
                got_text.starts_with(starts) && got_text.ends_with(ends),
                "{cmd}: {got_text}"
            );
            assert_eq!(whole(got.kept.unwrap()).lines().count(), lines);
            // The place to read on is the first line that was left out.
            if cmd == "seq 20000; exit 1" {
                let mark = "left out here, recall t0000004 offset=";
                let (head, rest) = got_text.split_once(mark).unwrap();
                let next: usize = rest.split_once(')').unwrap().0.parse().unwrap();
                assert_eq!(head.lines().count(), next);
            }
        }

        // Lines that are longer than what is shown of them.
        for (cmd, want) in [
            (
                "yes | head -50; head -c 99999 /dev/zero | tr '\\0' x",
                "xxx\n(… 50 lines above · recall",
            ),
            (
                "head -c 100000 /dev/zero | tr '\\0' x; exit 1",
                "recall t0000006 offset=5)",
            ),
            ("seq 40; printf 41", "2\n3\n"),
        ] {
            let args = serde_json::json!({ "cmd": cmd }).to_string();
            let call = prepare(home.path(), &clock, &session, &args, &stop).await;
            let got = call.run.await.text;
            assert!(
                got.contains(want) && !got.starts_with("1\n"),
                "{cmd}: {}",
                &got[got.len() - 200..]
            );
        }
    }

    #[tokio::test]
    async fn a_stop_or_a_drop_ends_everything_the_command_started() {
        for (is_stop, cmd) in [
            (true, "sleep 100 & echo $! > pid; wait"),
            // It ignores the request, so it gets the kill.
            (
                true,
                "trap '' TERM; echo $$ > pid; while :; do sleep 0.01; done",
            ),
            (false, "sleep 100 & echo $! > pid; wait"),
        ] {
            let home = tempfile::tempdir().unwrap();
            let stop = CancellationToken::new();
            let mut run = call(&home, cmd, &stop).await.run;
            let pid = tokio::select! {
                got = &mut run => panic!("{got:?}"),
                pid = pid_in(&home, "pid") => pid,
            };
            if is_stop {
                stop.cancel();
                let got = run.await;
                assert_eq!(text(&got), "ended: the user stopped it");
                assert!(got.failed);
            } else {
                drop(run);
            }
            assert_gone(pid).await;
        }
    }

    #[tokio::test]
    async fn a_background_process_ends_with_its_command() {
        let home = tempfile::tempdir().unwrap();
        let stop = CancellationToken::new();
        let got = call(&home, "sleep 100 & echo $! > pid; echo started", &stop);
        let got = got.await.run.await;
        assert_eq!((text(&got), got.failed), ("started\nexit 0", false));
        assert_gone(pid_in(&home, "pid").await).await;
    }

    #[tokio::test]
    async fn a_timer_ends_a_command_and_says_which() {
        let ms = Duration::from_millis;
        let home = tempfile::tempdir().unwrap();
        let stop = CancellationToken::new();
        for (timeout, idle_timeout, want) in [
            (ms(300), ms(60_000), "a\nended: it ran past its time limit"),
            (
                ms(60_000),
                ms(300),
                "a\nended: it gave no output for too long",
            ),
        ] {
            let timeouts = Timeouts {
                idle_grace: ms(0),
                shell: Budget {
                    timeout: Some(timeout),
                    idle_timeout,
                },
                ..Timeouts::default()
            };
            let got = call_with(&home, "echo a; sleep 100", &stop, timeouts);
            let got = got.await.run.await;
            assert_eq!((text(&got), got.failed), (want, true));
        }
    }

    #[tokio::test]
    async fn the_question_shows_the_whole_command_before_it_starts() {
        let home = tempfile::tempdir().unwrap();
        let stop = CancellationToken::new();
        let cmd = format!("touch made; echo \"{}\"\n\u{202e}rm\r", "x".repeat(500));
        let ready = call(&home, &cmd, &stop).await;
        let target = ready.ask.unwrap().target;
        assert!(ready.label.starts_with("touch made; echo"));
        let want = format!("touch made; echo \"{}\"\n\\u{{202e}}rm\\r", "x".repeat(500));
        assert_eq!(*target, *want);
        drop(ready.run);
        assert!(!home.path().join("made").exists());

        assert_eq!(&*call(&home, "a\n\tb", &stop).await.label, "a  b");

        for (cmd, always) in [
            ("make", true),
            ("make; rm x", false),
            (&*"x".repeat(ALWAYS_MAX + 1), false),
        ] {
            let ask = call(&home, cmd, &stop).await.ask.unwrap();
            assert_eq!(ask.always.as_deref(), always.then_some(cmd));
        }

        // Too long to read is too long to allow.
        let long = call(&home, &"x".repeat(COMMAND_MAX + 1), &stop).await;
        assert!(long.ask.is_none());
        assert!(long.run.await.text.contains("longer than 8192 bytes"));
    }
}
