//! The questions to the user, from every agent of a session. Many can wait, and each answer names its question.

use std::sync::atomic::{AtomicU32, Ordering};

use lazyrig_core::event::{Answer, AskId};
use parking_lot::Mutex;
use tokio::sync::oneshot;

/// Counts for the whole run, so an id of one session never fits a question of the next.
static LAST: AtomicU32 = AtomicU32::new(0);

/// The questions with no answer yet.
#[derive(Default)]
pub(crate) struct Asks(Mutex<Vec<(AskId, oneshot::Sender<Answer>)>>);

impl Asks {
    /// Opens a question, and gives its id and where the answer comes.
    pub(crate) fn open(&self) -> (AskId, oneshot::Receiver<Answer>) {
        let id = AskId(LAST.fetch_add(1, Ordering::Relaxed));
        let (answer, answered) = oneshot::channel();
        self.0.lock().push((id, answer));
        (id, answered)
    }

    /// Closes a question, so a late yes finds none.
    pub(crate) fn close(&self, id: AskId) {
        self.take(id);
    }

    /// Answers a question. One that is closed already stays closed.
    pub(crate) fn answer(&self, id: AskId, answer: Answer) {
        if let Some(question) = self.take(id) {
            // The turn may have stopped just now: then nobody waits for it.
            let _ = question.send(answer);
        }
    }

    fn take(&self, id: AskId) -> Option<oneshot::Sender<Answer>> {
        let mut open = self.0.lock();
        let at = open.iter().position(|(open, _)| *open == id)?;
        Some(open.swap_remove(at).1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_reaches_its_own_question_only() {
        let asks = Asks::default();
        let (first, mut first_answer) = asks.open();
        let (second, mut second_answer) = asks.open();
        let (closed, mut closed_answer) = asks.open();
        asks.close(closed);
        asks.answer(closed, Answer::Yes);
        asks.answer(second, Answer::Yes);
        // Again, and too late.
        asks.answer(second, Answer::No);

        assert!(closed_answer.try_recv().is_err());
        assert!(first_answer.try_recv().is_err());
        assert_eq!(second_answer.try_recv(), Ok(Answer::Yes));
        asks.answer(first, Answer::No);
        assert_eq!(first_answer.try_recv(), Ok(Answer::No));
    }
}
