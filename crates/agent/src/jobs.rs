//! The commands that run on while the turns go by.

use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use futures_util::{FutureExt, StreamExt, stream::FuturesUnordered};
use lazyrig_core::{id::ToolId, prompt::Running};
use lazyrig_ports::Background;
use parking_lot::Mutex;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

/// A job that ended.
pub(crate) struct Ended {
    pub id: ToolId,
    /// How, in a few words.
    pub how: Box<str>,
}

impl Ended {
    /// The line that tells the model.
    pub(crate) fn line(&self) -> String {
        format!("[landed] {} shell {}", self.id, self.how)
    }
}

type End = Pin<Box<dyn Future<Output = Ended> + Send>>;

/// The jobs that run now, oldest first, shared by the handle and the worker.
#[derive(Clone, Default)]
pub(crate) struct RunningJobs(Arc<Mutex<Vec<(Running, CancellationToken)>>>);

impl RunningJobs {
    /// A copy of the list.
    pub(crate) fn list(&self) -> Vec<Running> {
        self.0.lock().iter().map(|(job, _)| job.clone()).collect()
    }

    /// Tells one job to stop. False when no such job runs.
    pub(crate) fn cancel(&self, id: ToolId) -> bool {
        // Taken out first, so the lock is free again when the token fires.
        let find =
            |(job, cancel): &(Running, CancellationToken)| (job.id == id).then(|| cancel.clone());
        let cancel = self.0.lock().iter().find_map(find);
        cancel.inspect(CancellationToken::cancel).is_some()
    }
}

/// The background work of one scope.
#[derive(Default)]
pub(crate) struct Jobs {
    /// One future for each job, done when the job is.
    ends: FuturesUnordered<End>,
    running: RunningJobs,
    /// Ended while somebody waited for another one.
    early: Vec<Ended>,
}

impl Jobs {
    pub(crate) fn new(running: RunningJobs) -> Self {
        Self {
            running,
            ..Self::default()
        }
    }

    pub(crate) fn add(&mut self, job: Background) {
        let Background {
            id,
            label,
            done,
            cancel,
        } = job;
        self.running.0.lock().push((Running { id, label }, cancel));
        self.ends.push(Box::pin(async move {
            // The sender is gone without a word only when the job's task broke.
            let how = done.await.unwrap_or_else(|_| "crashed".into());
            Ended { id, how }
        }));
    }

    /// What runs now, oldest first.
    pub(crate) fn running(&self) -> Vec<Running> {
        self.running.list()
    }

    /// Waits for the next end. `None` when there is no job. Dropping it loses nothing.
    pub(crate) async fn next(&mut self) -> Option<Ended> {
        if let Some(ended) = self.early.pop() {
            return Some(ended);
        }
        let ended = self.ends.next().await?;
        self.running.0.lock().retain(|(job, _)| job.id != ended.id);
        Some(ended)
    }

    /// Keeps an end for the next one who asks.
    pub(crate) fn put_back(&mut self, ended: Ended) {
        self.early.push(ended);
    }

    /// Every end so far, without a wait.
    pub(crate) fn ended(&mut self) -> Vec<Ended> {
        let mut all = Vec::new();
        while let Some(Some(ended)) = self.next().now_or_never() {
            all.push(ended);
        }
        all
    }

    /// Stops one job and waits for its end. `None` when no such job runs.
    pub(crate) async fn stop(&mut self, id: ToolId) -> Option<Ended> {
        if !self.running.cancel(id) {
            return None;
        }
        let mut others = Vec::new();
        let ended = loop {
            match self.next().await {
                Some(ended) if ended.id == id => break Some(ended),
                Some(other) => others.push(other),
                None => break None,
            }
        };
        self.early.append(&mut others);
        ended
    }

    /// Stops every job, and waits at most `max` until all are gone.
    pub(crate) async fn stop_all(&mut self, max: Duration) {
        let running = self.running.0.lock().clone();
        for (_, cancel) in running {
            cancel.cancel();
        }
        let all = async { while self.next().await.is_some() {} };
        if timeout(max, all).await.is_err() {
            tracing::warn!("a background command did not end in time");
        }
    }
}
