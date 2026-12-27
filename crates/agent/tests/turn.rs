//! A full turn on a scripted fake model.

mod fakes;

use lazyrig_agent::Agent;
use lazyrig_core::{
    event::{Event, EventKind, Failure},
    prompt::{Frame, StopReason, UsageDelta},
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
    let (rig, mut events, setup, ledger) = fakes::setup(script, false);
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
                took: fakes::TURN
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
    let (rig, mut events, setup, ledger) = fakes::setup(script, true);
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
    let (rig, mut events, setup, ledger) = fakes::setup(script, false);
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
