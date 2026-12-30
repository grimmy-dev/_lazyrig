//! The background commands that run now.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use lazyrig_core::id::ToolId;
use parking_lot::Mutex;

/// Most commands at the same time.
const LIVE_MAX: usize = 8;

/// When each running command started.
#[derive(Clone, Default)]
pub(crate) struct Live(Arc<Mutex<HashMap<ToolId, Instant>>>);

/// One running command. Dropped, it counts as ended, also after a panic.
pub(crate) struct Entry {
    live: Live,
    id: ToolId,
}

impl Live {
    /// Counts `id` as running. `None` when too many run already.
    pub(crate) fn enter(&self, id: ToolId) -> Option<Entry> {
        let mut live = self.0.lock();
        if live.len() >= LIVE_MAX {
            return None;
        }
        live.insert(id, Instant::now());
        let live = self.clone();
        Some(Entry { live, id })
    }

    /// How long `id` has run, when it still does.
    pub(crate) fn age(&self, id: ToolId) -> Option<Duration> {
        self.0.lock().get(&id).map(Instant::elapsed)
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.live.0.lock().remove(&self.id);
    }
}
