//! A full turn on a scripted fake model.

mod fakes;

use lazyrig_agent::Agent;
use lazyrig_core::{
    event::{ApprovalRequest, Cut, Event, EventKind, Failure},
    prompt::{Frame, StopReason, ToolCall, UsageDelta},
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
    assert_eq!(ledger.lines.lock().unwrap()[1].duration, Some(1500));
    agent.close().await.unwrap();
}

#[tokio::test]
async fn stop_keeps_the_text() {
    let script = vec![Ok(Frame::Text("par".into()))];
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
    call_step(text, "look")
}

/// A step that says `text` and calls `tool`.
fn call_step(text: &str, tool: &str) -> fakes::Script {
    let call = ToolCall {
        id: "1".into(),
        name: tool.into(),
        args: "{}".into(),
        extra: None,
    };
    let usage = UsageDelta {
        input: 3,
        ..UsageDelta::default()
    };
    vec![
        Ok(Frame::Text(text.into())),
        Ok(Frame::Call(Box::new(call))),
        Ok(Frame::Usage(usage)),
        Ok(Frame::Done(StopReason::ToolUse)),
    ]
}

/// Events up to the question.
async fn question(events: &mut mpsc::Receiver<Event>) -> Box<ApprovalRequest> {
    loop {
        match events.recv().await.unwrap().kind {
            EventKind::Approval(request) => return request,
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
    let mut tools = 0;
    for kind in &kinds {
        match kind {
            EventKind::Text(text) => screen.push_str(text),
            EventKind::Tool(tool) => {
                tools += 1;
                assert_eq!((&*tool.name, &*tool.label), ("look", "here"));
            }
            _ => {}
        }
    }
    // The fake model ends with the last result, so the loop fed it back.
    assert_eq!(screen, "one\n\ntwo\n\nsaw {}");
    assert_eq!(tools, 2);
    assert_eq!(ledger.contents(), ["hi", "one\n\ntwo\n\nsaw {}"]);
    let usage = ledger.lines.lock().unwrap()[1].usage.clone().unwrap();
    assert_eq!(usage.counts.input, 6);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_call_that_needs_permission_runs_only_on_a_yes() {
    for (allow, answer) in [(true, "saw {}"), (false, "error: the user did not allow")] {
        let (rig, mut events, setup, ledger) = fakes::setup(vec![call_step("", "peek")], false);
        let agent = Agent::start_session(rig, setup, &CancellationToken::new());
        agent.send("hi".to_owned()).unwrap();

        assert_eq!(&*question(&mut events).await.target, ".env");
        agent.answer(allow);

        let kinds = turn(&mut events).await;
        let shown = kinds.iter().find_map(|kind| match kind {
            EventKind::Tool(tool) => Some(tool.failed),
            _ => None,
        });
        assert_eq!(shown, Some(!allow));
        // The fake model replies with the last result, so a refusal reaches it and the turn goes on.
        let reply = &ledger.contents()[1];
        assert!(reply.trim_start().starts_with(answer), "{reply}");
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn a_stop_ends_the_question_and_a_late_yes_opens_nothing() {
    let scripts = vec![call_step("", "peek"), call_step("", "peek")];
    let (rig, mut events, setup, ledger) = fakes::setup(scripts, false);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());

    agent.send("one".to_owned()).unwrap();
    question(&mut events).await;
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
    agent.answer(true);

    agent.send("two".to_owned()).unwrap();
    question(&mut events).await;
    agent.answer(false);
    turn(&mut events).await;
    let reply = &ledger.contents()[3];
    assert!(reply.contains("did not allow"), "{reply}");
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_started_write_is_reported_even_when_the_turn_stops() {
    // In the first step, and in the last one a turn may have.
    for steps_before in [0, 49] {
        let mut scripts: Vec<_> = (0..steps_before).map(|_| tool_step("")).collect();
        scripts.push(call_step("", "save"));
        let (rig, mut events, setup, _) = fakes::setup(scripts, false);
        let agent = Agent::start_session(rig, setup, &CancellationToken::new());
        agent.send("hi".to_owned()).unwrap();

        fakes::SAVING.notified().await;
        agent.stop_turn();
        // Lets the worker see the stop before the write ends.
        tokio::task::yield_now().await;
        fakes::SAVED.notify_one();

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
async fn a_model_that_loops_on_tools_is_stopped() {
    let scripts = (0..60).map(|_| tool_step("x")).collect();
    let (rig, mut events, setup, ledger) = fakes::setup(scripts, false);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());

    agent.send("hi".to_owned()).unwrap();
    let kinds = turn(&mut events).await;

    let tools = kinds.iter().filter(|k| matches!(k, EventKind::Tool(_)));
    assert_eq!(tools.count(), 50);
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
