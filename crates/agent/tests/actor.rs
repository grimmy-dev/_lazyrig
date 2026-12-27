//! The agent handle and its worker, on fake ports.

mod fakes;

use lazyrig_agent::{Agent, INBOX, InputError};
use lazyrig_core::{
    event::{Accepted, EventKind},
    prompt::{Frame, StopReason},
    status::Status,
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn send_runs_one_turn() {
    let (rig, mut events, setup, ledger) =
        fakes::setup(vec![vec![Ok(Frame::Done(StopReason::End))]], false);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());

    agent.send("hi".to_owned()).unwrap();

    let kind = events.recv().await.unwrap().kind;
    assert!(matches!(kind, EventKind::TurnStart { .. }), "{kind:?}");
    let kind = events.recv().await.unwrap().kind;
    assert!(
        matches!(kind, EventKind::Accepted(Accepted::Message)),
        "{kind:?}"
    );
    let kind = events.recv().await.unwrap().kind;
    assert!(
        matches!(
            kind,
            EventKind::TurnEnd {
                status: Status::Closed,
                ..
            }
        ),
        "{kind:?}"
    );
    assert_eq!(ledger.contents(), ["hi", ""]);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_full_inbox_gives_the_text_back() {
    let (rig, _events, setup, _ledger) = fakes::setup(Vec::new(), false);
    let agent = Agent::start_session(rig, setup, &CancellationToken::new());

    // The test runtime is single-threaded: the worker cannot drain until we await.
    for _ in 0..INBOX {
        agent.send("x".to_owned()).unwrap();
    }

    assert_eq!(
        agent.send("late".to_owned()),
        Err(InputError::Full("late".to_owned()))
    );
}
