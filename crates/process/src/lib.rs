//! A child process that leads its own group, so that it and all it starts can be ended together.

pub use rustix::process::Signal;
use rustix::process::{Pid, kill_process_group};
use tokio::process::Child;

/// Every process of one child. Dropped, it kills them all, so none outlives its owner.
#[derive(Debug)]
pub struct Group(Option<Pid>);

impl Group {
    /// The group of a child that was started with `process_group(0)`.
    #[must_use]
    pub fn of(child: &Child) -> Self {
        let id = child.id().and_then(|id| i32::try_from(id).ok());
        Self(id.and_then(Pid::from_raw))
    }

    /// Sends `signal` to all of them.
    pub fn signal(&self, signal: Signal) {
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
