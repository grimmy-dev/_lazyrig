//! A full turn on a scripted fake model.

mod fakes;

use lazyrig_agent::Agent;
use lazyrig_core::{
    event::{Answer, ApprovalRequest, AskId, CallEnd, Cut, Event, EventKind, Failure},
    prompt::{Frame, StopReason, ToolCall, UsageDelta},
    scope::Scope,
    status::Status,
};
use lazyrig_ports::ModelError;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// The next `n` event kinds.
async fn next_kinds(events: &mut mpsc::Receiver<Event>, n: usize) -> Vec<EventKind> {
    let mut kinds = Vec::with_capacity(n);
    for _ in 0..n {
        kinds.push(events.recv().await.unwrap().kind);
    }
    kinds
}

#[tokio::test]
async fn reply_streams_into_events_and_the_ledger() {
    let usage = UsageDelta {
        input: 3,
        output: 2,
        ..UsageDelta::default()
    };
    let script = vec![
        Ok(Frame::Text("hel".into())),
        Ok(Frame::Text("lo".into())),
        Ok(Frame::Digest("greet → greeted".into())),
        Ok(Frame::Usage(usage)),
        Ok(Frame::Done(StopReason::End)),
    ];
    let (rig, mut events, setup, ledger) = fakes::setup(vec![script], false);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());

    agent.send("hi".to_owned()).unwrap();

    let kinds = next_kinds(&mut events, 6).await;
    assert!(matches!(kinds[0], EventKind::TurnStart { .. }), "{kinds:?}");
    assert!(matches!(kinds[1], EventKind::Accepted(_)), "{kinds:?}");
    assert!(
        matches!(&kinds[2], EventKind::Text(t) if &**t == "hel"),
        "{kinds:?}"
    );
    assert!(
        matches!(&kinds[3], EventKind::Text(t) if &**t == "lo"),
        "{kinds:?}"
    );
    assert!(
        matches!(&kinds[4], EventKind::Usage(u) if u.counts == usage),
        "{kinds:?}"
    );
    assert!(
        matches!(
            kinds[5],
            EventKind::TurnEnd {
                status: Status::Closed,
                took: fakes::TURN,
                cut: None,
            }
        ),
        "{kinds:?}"
    );
    assert_eq!(ledger.contents(), ["hi", "hello"]);
    let line = ledger.lines.lock().unwrap()[1].clone();
    assert_eq!(line.duration, Some(1500));
    assert_eq!(line.digest.as_deref(), Some("greet → greeted"));
    agent.close().await.unwrap();
}

#[tokio::test]
async fn stop_keeps_the_text() {
    let script = vec![
        Ok(Frame::Digest("half → done".into())),
        Ok(Frame::Text("par".into())),
    ];
    let (rig, mut events, setup, ledger) = fakes::setup(vec![script], true);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());

    agent.send("hi".to_owned()).unwrap();
    let kinds = next_kinds(&mut events, 3).await;
    assert!(matches!(kinds[2], EventKind::Text(_)), "{kinds:?}");
    agent.stop_turn();

    let kind = events.recv().await.unwrap().kind;
    assert!(
        matches!(
            kind,
            EventKind::TurnEnd {
                status: Status::Cancelled,
                ..
            }
        ),
        "{kind:?}"
    );
    assert_eq!(ledger.contents(), ["hi", "par\n[cancelled by user]"]);
    assert_eq!(ledger.lines.lock().unwrap()[1].digest, None);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn provider_error_fails_the_turn() {
    let script = vec![Err(ModelError::Http {
        provider: "gemini".parse().unwrap(),
        status: Some(429),
        detail: "slow down".into(),
        retryable: true,
        retry_after: None,
    })];
    let (rig, mut events, setup, ledger) = fakes::setup(vec![script], false);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());

    agent.send("hi".to_owned()).unwrap();

    let mut kinds = next_kinds(&mut events, 4).await;
    assert!(
        matches!(
            kinds[3],
            EventKind::TurnEnd {
                status: Status::Error,
                ..
            }
        ),
        "{kinds:?}"
    );
    let EventKind::Failed(failure) = kinds.swap_remove(2) else {
        panic!("{kinds:?}");
    };
    assert!(matches!(
        *failure,
        Failure::Provider {
            retryable: true,
            ..
        }
    ));
    assert_eq!(ledger.contents(), ["hi", "[failed: provider]"]);
    agent.close().await.unwrap();
}

/// A step that says `text` and calls `look`.
fn tool_step(text: &str) -> fakes::Script {
    call_step(text, &["look"])
}

/// A step that says `text` and calls each of `tools`.
fn call_step(text: &str, tools: &[&str]) -> fakes::Script {
    let usage = UsageDelta {
        input: 3,
        ..UsageDelta::default()
    };
    let mut frames = vec![Ok(Frame::Text(text.into()))];
    frames.extend(tools.iter().map(|&tool| {
        Ok(Frame::Call(Box::new(ToolCall {
            id: "1".into(),
            name: tool.into(),
            args: "{}".into(),
            extra: None,
        })))
    }));
    frames.push(Ok(Frame::Usage(usage)));
    frames.push(Ok(Frame::Done(StopReason::ToolUse)));
    frames
}

/// Events up to the question.
async fn question(events: &mut mpsc::Receiver<Event>) -> (AskId, Box<ApprovalRequest>) {
    loop {
        match events.recv().await.unwrap().kind {
            EventKind::Approval(id, request) => return (id, request),
            EventKind::Tool(tool) => panic!("ran before the answer: {tool:?}"),
            EventKind::TurnEnd { .. } => panic!("no question"),
            _ => {}
        }
    }
}

/// Events up to the end of the turn.
async fn turn(events: &mut mpsc::Receiver<Event>) -> Vec<EventKind> {
    let mut kinds = Vec::new();
    loop {
        kinds.push(events.recv().await.unwrap().kind);
        if let Some(EventKind::TurnEnd { .. }) = kinds.last() {
            return kinds;
        }
    }
}

#[tokio::test]
async fn a_tool_result_reaches_the_next_step() {
    let scripts = vec![tool_step("one"), tool_step("two")];
    let (rig, mut events, setup, ledger) = fakes::setup(scripts, false);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());

    agent.send("hi".to_owned()).unwrap();
    let kinds = turn(&mut events).await;

    let mut screen = String::new();
    let (mut tools, mut plans) = (0, 0);
    for kind in &kinds {
        match kind {
            EventKind::Text(text) => screen.push_str(text),
            EventKind::Tool(tool) => {
                tools += 1;
                assert_eq!((&*tool.name, &*tool.label), ("look", "here"));
            }
            // Right after the call that changed it.
            EventKind::Todo(_) => plans += tools,
            _ => {}
        }
    }
    // The fake model ends with the last result, so the loop fed it back.
    assert_eq!(screen, "one\n\ntwo\n\nsaw {}");
    assert_eq!((tools, plans), (2, 3));
    assert_eq!(ledger.contents(), ["hi", "one\n\ntwo\n\nsaw {}"]);
    let usage = ledger.lines.lock().unwrap()[1].usage.clone().unwrap();
    assert_eq!(usage.counts.input, 6);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_no_ends_the_turn_after_the_other_calls_of_its_step() {
    use Answer::{No, Unattended, Yes};

    let ended = "[stopped: a tool call was not allowed]";
    for (tools, answers, ran, reply) in [
        (&["peek"][..], &[Yes][..], 1, "saw {}"),
        (&["peek"], &[No], 0, ended),
        // Each question is asked, and a call that needs none runs.
        (&["peek", "look", "peek"], &[No, No], 1, ended),
        // A yes says that the work goes on. The fake model replies with the first result.
        (
            &["peek", "peek"],
            &[No, Yes],
            1,
            "error: the user did not allow",
        ),
        (&["peek", "peek"], &[Yes, No], 1, "saw {}"),
        // Nobody said no, so the model goes on without it.
        (
            &["peek", "look"],
            &[Unattended],
            1,
            "error: nobody is there",
        ),
    ] {
        let (rig, mut events, setup, ledger) = fakes::setup(vec![call_step("", tools)], false);
        let agent = Agent::start_session(rig, setup, &CancellationToken::new());
        agent.send("hi".to_owned()).unwrap();

        let mut left = answers.iter();
        let (mut done, mut end) = (Vec::new(), None);
        while end.is_none() {
            match events.recv().await.unwrap().kind {
                EventKind::Approval(id, _) => agent.answer(id, *left.next().unwrap()),
                EventKind::Tool(tool) => done.push(tool.end),
                EventKind::TurnEnd { status, cut, .. } => end = Some((status, cut)),
                _ => {}
            }
        }

        let case = format!("{tools:?} {answers:?}");
        assert_eq!(left.next(), None, "not asked: {case}");
        assert_eq!(done.len(), tools.len(), "{case}");
        assert!(!done.contains(&CallEnd::Failed), "{case}");
        assert_eq!(
            done.iter().filter(|end| **end == CallEnd::Done).count(),
            ran,
            "{case}"
        );
        let cut = (reply == ended).then_some(Cut::NotAllowed);
        assert_eq!(end, Some((Status::Closed, cut)), "{case}");
        let got = &ledger.contents()[1];
        assert!(got.trim_start().starts_with(reply), "{case}: {got}");
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn a_background_job_reports_its_end_and_can_be_stopped() {
    let stop = |id: &str| {
        let call = ToolCall {
            id: "2".into(),
            name: "stop_task".into(),
            args: format!(r#"{{"id":"{id}","why":null}}"#).into(),
            extra: None,
        };
        vec![
            Ok(Frame::Call(Box::new(call))),
            Ok(Frame::Done(StopReason::ToolUse)),
        ]
    };
    let says = |text: &str| {
        vec![
            Ok(Frame::Text(text.into())),
            Ok(Frame::Done(StopReason::End)),
        ]
    };
    let scripts = vec![
        call_step("", &["serve"]),
        says("started"),
        says("saw the end"),
        call_step("", &["serve"]),
        stop("t0000009"),
        stop("t0000005"),
    ];
    let (rig, mut events, setup, ledger) = fakes::setup(scripts, false);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());
    agent.send("one".to_owned()).unwrap();
    turn(&mut events).await;

    // It ends while nobody talks: the model gets a turn of its own.
    fakes::SERVED.notify_one();
    let kinds = turn(&mut events).await;
    assert!(
        matches!(&kinds[0], EventKind::ShellEnd { how, .. } if &**how == "exit 0"),
        "{kinds:?}"
    );

    agent.send("two".to_owned()).unwrap();
    let kinds = turn(&mut events).await;
    let ends: Vec<_> = kinds
        .iter()
        .filter_map(|kind| match kind {
            EventKind::Tool(tool) => Some((&*tool.name, tool.end)),
            _ => None,
        })
        .collect();
    assert_eq!(
        ends,
        [
            ("serve", CallEnd::Started),
            ("stop_task", CallEnd::Failed),
            ("stop_task", CallEnd::Done)
        ]
    );
    // A start tells of each stop too, with the name of what stops.
    let starts = kinds.iter().filter_map(|kind| match kind {
        EventKind::ToolStart(run) if &*run.name == "stop_task" => Some(&*run.label),
        _ => None,
    });
    assert_eq!(starts.collect::<Vec<_>>(), ["t0000009", "serve"]);
    assert!(agent.running().is_empty());
    // The one who stopped it knows, so its end is no news.
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, EventKind::ShellEnd { .. }))
    );
    let lines = ledger.contents();
    assert_eq!(
        lines[2..4],
        ["[landed] t0000005 shell exit 0", "saw the end"]
    );
    assert!(
        lines[5].ends_with("stopped t0000005 · stopped"),
        "{}",
        lines[5]
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn the_user_can_stop_a_job_and_change_the_model_between_turns() {
    let says = |text: &str| {
        vec![
            Ok(Frame::Text(text.into())),
            Ok(Frame::Usage(UsageDelta {
                input: 1,
                ..UsageDelta::default()
            })),
            Ok(Frame::Done(StopReason::End)),
        ]
    };
    // One more than the turns that may start by themselves.
    let mut scripts = vec![call_step("", &["idle"; 11])];
    scripts.extend((0..12).map(|_| says("ok")));
    let (rig, mut events, setup, ledger) = fakes::setup(scripts, false);
    let mut params = setup.params.clone();
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());
    agent.send("one".to_owned()).unwrap();
    turn(&mut events).await;

    params.model = "other".into();
    agent.set_params(params);
    assert!(!agent.stop_task("t0000009".parse().unwrap()));
    for job in agent.running() {
        assert!(agent.stop_task(job.id));
        let end = tokio::time::timeout(std::time::Duration::from_secs(5), turn(&mut events));
        end.await.expect("the model hears of each stop");
        let lines = ledger.contents();
        let told = format!("[landed] {} shell stopped", job.id);
        assert_eq!(lines[lines.len() - 2], told);
    }

    assert!(agent.running().is_empty());
    let lines = ledger.lines.lock().unwrap().clone();
    let models = [1, 3].map(|i| lines[i].usage.clone().unwrap().model);
    assert_eq!(models.map(|m| m.to_string()), ["gemini-test", "other"]);
    agent.close().await.unwrap();
}

/// A step that makes `calls`, each a tool and its arguments.
fn calls_step(calls: &[(&str, &str)]) -> fakes::Script {
    let call = |&(name, args): &(&str, &str)| {
        Ok(Frame::Call(Box::new(ToolCall {
            id: "1".into(),
            name: name.into(),
            args: args.into(),
            extra: None,
        })))
    };
    let mut frames: fakes::Script = calls.iter().map(call).collect();
    frames.push(Ok(Frame::Done(StopReason::ToolUse)));
    frames
}

const START: (&str, &str) = (
    "start_subagent",
    r#"{"name":"look around","instruction":"look at it"}"#,
);

#[tokio::test]
async fn a_subagent_works_apart_and_its_result_comes_by_itself() {
    let says = |text: &str, digest: Option<&str>| {
        let mut frames = vec![Ok(Frame::Text(text.into()))];
        frames.extend(digest.map(|digest| Ok(Frame::Digest(digest.into()))));
        frames.push(Ok(Frame::Done(StopReason::End)));
        frames
    };
    let message = ("send_message", r#"{"to":"sa000000","text":"also b"}"#);
    let scripts = vec![
        calls_step(&[START, message]),
        says("started", None),
        says("heard", None),
    ];
    // It asks, then it cannot start one of its own, then it reports.
    let child_scripts = vec![
        calls_step(&[("peek", "{}")]),
        calls_step(&[START]),
        says("all of it\nin full", Some("look → found")),
    ];
    let children = std::sync::Arc::<fakes::FakeChildren>::default();
    let kept = std::sync::Arc::clone(&children.ledger);
    let fed = std::sync::Arc::clone(&children.fed);
    let (rig, mut events, setup, ledger) =
        fakes::setup_with_children(scripts, child_scripts, children, false);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());
    agent.send("go".to_owned()).unwrap();

    let id = "sa000000".parse().unwrap();
    let (mut ends, mut asked, mut reply) = (0, None, None);
    while ends < 2 {
        let event = events.recv().await.unwrap();
        match event.kind {
            EventKind::Approval(id, _) => {
                asked = Some(event.scope);
                agent.answer(id, Answer::Yes);
            }
            EventKind::SubagentEnd(done) => reply = Some(done.reply),
            EventKind::TurnEnd { .. } if event.scope == Scope::Session => ends += 1,
            _ => {}
        }
    }
    assert_eq!(asked, Some(Scope::Subagent(id)));
    assert_eq!(reply.as_deref(), Some("all of it\nin full"));
    let lines = ledger.contents();
    let told = "[landed] sa000000 subagent done: look → found (recall sa000000 gives all of it)";
    assert_eq!(lines[..], ["go", "started", told, "heard"]);
    assert_eq!(kept.contents(), ["look at it", "all of it\nin full"]);
    assert_eq!(fed.lock().unwrap()[0], "saw {}\n\n[message] also b");
    agent.close().await.unwrap();
}

#[tokio::test]
async fn only_a_few_subagents_run_and_the_user_can_stop_one() {
    let scripts = vec![calls_step(&[START; 5])];
    let hang = || calls_step(&[("hang", "{}")]);
    let (rig, mut events, setup, ledger) = fakes::setup_with_children(
        scripts,
        vec![hang(), hang(), hang(), hang()],
        std::sync::Arc::default(),
        false,
    );
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());
    agent.send("go".to_owned()).unwrap();
    let mut ends = Vec::new();
    loop {
        let event = events.recv().await.unwrap();
        match event.kind {
            EventKind::Tool(tool) if event.scope == Scope::Session => ends.push(tool.end),
            EventKind::TurnEnd { .. } if event.scope == Scope::Session => break,
            _ => {}
        }
    }
    let done = CallEnd::Done;
    assert_eq!(ends, [done, done, done, done, CallEnd::Failed]);

    let first = agent.running()[0].id;
    assert!(agent.stop_task(first));
    loop {
        let event = events.recv().await.unwrap();
        if matches!(event.kind, EventKind::TurnEnd { .. }) && event.scope == Scope::Session {
            break;
        }
    }
    assert_eq!(agent.running().len(), 3);
    let told = format!("[landed] {first} subagent stopped: [stopped before the end]");
    let line = &ledger.contents()[2];
    assert!(line.starts_with(&told), "{line}");
    // The others end with the session.
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_long_archive_is_folded_before_the_turn() {
    let says = |text: &str| {
        vec![
            Ok(Frame::Text(text.into())),
            Ok(Frame::Done(StopReason::End)),
        ]
    };
    let broken = vec![Err(ModelError::Decode("x".into()))];
    let none = "(7 older turns, recall by id)";
    for (folds, scripts, saved, reply) in [
        (
            1,
            vec![says(" a and b "), says("ok")],
            &["a and b"][..],
            "ok",
        ),
        // No summary is no reason to stop.
        (1, vec![broken, says("ok")], &[none], "ok"),
        (
            3,
            vec![says("a"), says(" "), says("c"), says("ok")],
            &["a", none, "c"],
            "ok",
        ),
        (
            4,
            vec![says("a"), says("b"), says("c")],
            &["a", "b", "c"],
            "[failed: context]",
        ),
    ] {
        let (rig, mut events, mut setup, ledger) = fakes::setup(scripts, false);
        setup.ctx = Box::new(fakes::FakeContext::folding(folds));
        let agent = Agent::start_session(rig, setup, &CancellationToken::new());
        agent.send("hi".to_owned()).unwrap();

        let kinds = turn(&mut events).await;
        let count = |is: fn(&EventKind) -> bool| kinds.iter().filter(|kind| is(kind)).count();
        let starts = count(|kind| matches!(kind, EventKind::CondenseStart));
        let ends = count(|kind| matches!(kind, EventKind::CondenseEnd));
        assert_eq!((starts, ends), (saved.len(), saved.len()));
        let folds = std::mem::take(&mut *ledger.folds.lock().unwrap());
        let texts: Vec<&str> = folds.iter().map(|fold| &*fold.text).collect();
        assert_eq!(texts, saved);
        assert_eq!(ledger.contents()[1], reply);
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn named_paths_are_read_before_the_model_starts() {
    let says = || {
        vec![
            Ok(Frame::Text("ok".into())),
            Ok(Frame::Done(StopReason::End)),
        ]
    };
    let (rig, mut events, mut setup, ledger) = fakes::setup(vec![says(), says()], false);
    let ctx = fakes::FakeContext::default();
    let named = std::sync::Arc::clone(&ctx.named);
    setup.ctx = Box::new(ctx);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());

    agent.send("fix @a and @b, then @a".to_owned()).unwrap();
    let kinds = turn(&mut events).await;
    let read: Vec<_> = kinds
        .iter()
        .take_while(|kind| !matches!(kind, EventKind::Text(_)))
        .filter_map(|kind| match kind {
            EventKind::Tool(tool) => Some(&*tool.label),
            EventKind::Approval(_, request) => panic!("asked: {request:?}"),
            _ => None,
        })
        .collect();
    assert_eq!(read, ["a", "b"]);

    let many: Vec<String> = (0..12).map(|n| format!("@{n}")).collect();
    agent.send(many.join(" ")).unwrap();
    let kinds = turn(&mut events).await;
    let tools = kinds.iter().filter(|k| matches!(k, EventKind::Tool(_)));
    assert_eq!(tools.count(), 8);

    let named = named.lock().unwrap().clone();
    assert_eq!(named[0], "\n## @a\ntext of a\n## @b\ntext of b");
    // The line is kept as typed.
    assert_eq!(ledger.contents()[0], "fix @a and @b, then @a");
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_private_named_path_opens_only_after_a_yes_and_a_no_keeps_the_turn() {
    let read = "\n## @.env\ntext of .env";
    for (answer, want) in [
        (Answer::Yes, read),
        (Answer::Always, read),
        (Answer::No, "\n## @.env\nerror: the user did not allow"),
        (Answer::Unattended, "\n## @.env\nerror: nobody is there"),
    ] {
        let says = || {
            vec![
                Ok(Frame::Text("ok".into())),
                Ok(Frame::Done(StopReason::End)),
            ]
        };
        let (rig, mut events, mut setup, ledger) = fakes::setup(vec![says(), says()], false);
        let ctx = fakes::FakeContext::default();
        let named = std::sync::Arc::clone(&ctx.named);
        setup.ctx = Box::new(ctx);
        let agent = Agent::start_session(rig, setup, &CancellationToken::new());

        agent.send("see @.env".to_owned()).unwrap();
        let (id, request) = question(&mut events).await;
        assert_eq!(&*request.target, ".env");
        agent.answer(id, answer);
        turn(&mut events).await;
        let got = named.lock().unwrap()[0].clone();
        assert!(got.starts_with(want), "{answer:?}: {got}");
        assert_eq!(ledger.contents()[1], "ok", "{answer:?}");

        if answer == Answer::Always {
            agent.send("again @.env".to_owned()).unwrap();
            let kinds = turn(&mut events).await;
            assert!(!kinds.iter().any(|k| matches!(k, EventKind::Approval(..))));
        }
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn a_call_that_a_rule_forbids_does_not_run_and_asks_nobody() {
    let says = vec![
        Ok(Frame::Text("ok".into())),
        Ok(Frame::Done(StopReason::End)),
    ];
    let (rig, mut events, mut setup, _) = fakes::setup(vec![says], false);
    let ctx = fakes::FakeContext::default();
    let named = std::sync::Arc::clone(&ctx.named);
    setup.ctx = Box::new(ctx);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());

    agent.send(format!("see @{}", fakes::FORBIDDEN)).unwrap();
    let kinds = turn(&mut events).await;
    assert!(
        !kinds
            .iter()
            .any(|k| matches!(k, EventKind::Approval(..) | EventKind::ToolStart(_)))
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, EventKind::Tool(tool) if tool.end == CallEnd::Forbidden))
    );
    let got = named.lock().unwrap()[0].clone();
    assert!(got.contains("error: a rule of the user forbids"), "{got}");
    agent.close().await.unwrap();
}

#[tokio::test]
async fn an_always_is_asked_once_and_a_failed_save_is_shown() {
    let scripts = vec![call_step("", &["peek", "peek"])];
    let (rig, mut events, setup, _) = fakes::setup(scripts, false);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());
    agent.send("hi".to_owned()).unwrap();
    let (id, _) = question(&mut events).await;
    agent.answer(id, Answer::Always);

    let kinds = turn(&mut events).await;
    let ran = kinds
        .iter()
        .filter(|kind| matches!(kind, EventKind::Tool(tool) if tool.end == CallEnd::Done));
    assert_eq!(ran.count(), 2);
    let count = |is: fn(&EventKind) -> bool| kinds.iter().filter(|kind| is(kind)).count();
    assert_eq!(count(|kind| matches!(kind, EventKind::Approval(..))), 0);
    assert_eq!(count(|kind| matches!(kind, EventKind::NotSaved(_))), 1);
    assert_eq!(count(|kind| matches!(kind, EventKind::ToolStart(_))), 2);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_stop_ends_the_question_and_a_late_yes_opens_nothing() {
    let scripts = vec![call_step("", &["peek"]), call_step("", &["peek"])];
    let (rig, mut events, setup, ledger) = fakes::setup(scripts, false);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());

    agent.send("one".to_owned()).unwrap();
    let (old, _) = question(&mut events).await;
    agent.stop_turn();
    let kinds = turn(&mut events).await;
    let end = kinds.last().unwrap();
    assert!(
        matches!(
            end,
            EventKind::TurnEnd {
                status: Status::Cancelled,
                ..
            }
        ),
        "{end:?}"
    );
    agent.send("two".to_owned()).unwrap();
    let (id, _) = question(&mut events).await;
    // It was meant for the question before.
    agent.answer(old, Answer::Yes);
    agent.answer(id, Answer::No);
    turn(&mut events).await;
    let reply = &ledger.contents()[3];
    assert!(reply.contains("was not allowed"), "{reply}");
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_stop_reaches_the_running_tool_and_its_end_is_reported() {
    // In the first step, and in the last one a turn may have.
    for steps_before in [0, 49] {
        let mut scripts: Vec<_> = (0..steps_before).map(|_| tool_step("")).collect();
        scripts.push(call_step("", &["save"]));
        let (rig, mut events, setup, _) = fakes::setup(scripts, false);
        let agent = Agent::start_session(rig, setup, &CancellationToken::new());
        agent.send("hi".to_owned()).unwrap();

        fakes::SAVING.notified().await;
        agent.stop_turn();

        let kinds = turn(&mut events).await;
        let tools = kinds.iter().filter(|k| matches!(k, EventKind::Tool(_)));
        assert_eq!(tools.count(), steps_before + 1);
        let end = kinds.last().unwrap();
        let EventKind::TurnEnd { status, .. } = end else {
            panic!("{end:?}");
        };
        assert_eq!(*status, Status::Cancelled, "after {steps_before} steps");
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn the_digest_of_a_tool_step_is_not_the_one_of_the_turn() {
    let mut step = tool_step("one");
    step.insert(1, Ok(Frame::Digest("half → way".into())));
    let (rig, mut events, setup, ledger) = fakes::setup(vec![step], false);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());
    agent.send("hi".to_owned()).unwrap();
    turn(&mut events).await;
    assert_eq!(ledger.lines.lock().unwrap()[1].digest, None);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_model_that_loops_on_tools_is_stopped() {
    let scripts = (0..60).map(|_| tool_step("x")).collect();
    let (rig, mut events, setup, ledger) = fakes::setup(scripts, false);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());

    agent.send("hi".to_owned()).unwrap();
    let kinds = turn(&mut events).await;

    let tools = kinds.iter().filter(|k| matches!(k, EventKind::Tool(_)));
    assert_eq!(tools.count(), fakes::STEPS);
    let end = kinds.last().unwrap();
    let shown = matches!(
        end,
        EventKind::TurnEnd {
            cut: Some(Cut::StepLimit),
            ..
        }
    );
    assert!(shown, "{end:?}");
    let reply = &ledger.contents()[1];
    assert!(reply.ends_with("\n[step limit reached]"), "{reply}");
    agent.close().await.unwrap();
}
