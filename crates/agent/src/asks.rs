//! The questions to the user, from every agent of a session. One is open at a time.

use lazyrig_core::event::Answer;
use parking_lot::Mutex;
use tokio::sync::oneshot;

/// Who may ask, and where the answer goes.
#[derive(Default)]
pub(crate) struct Asks {
    /// Held from the question to its answer. The others wait for it.
    pub(crate) turn: tokio::sync::Mutex<()>,
    /// Waits for the answer to the open question. `None` with no question open.
    open: Mutex<Option<oneshot::Sender<Answer>>>,
}

impl Asks {
    /// Opens a question. Only who holds `turn` calls it.
    pub(crate) fn open(&self) -> oneshot::Receiver<Answer> {
        let (answer, answered) = oneshot::channel();
        *self.open.lock() = Some(answer);
        answered
    }

    /// Closes the open question, so a late yes finds none.
    pub(crate) fn close(&self) {
        *self.open.lock() = None;
    }

    /// Answers the open question. With none open it does nothing.
    pub(crate) fn answer(&self, answer: Answer) {
        let question = self.open.lock().take();
        if let Some(question) = question {
            // The turn may have stopped just now: then nobody waits for it.
            let _ = question.send(answer);
        }
    }
}
