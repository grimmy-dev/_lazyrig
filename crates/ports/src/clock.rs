//! Time for the application: ticks and the timers on them.

use std::{sync::Arc, time::Duration};

use lazyrig_core::{
    id::ToolId,
    pulse::Pulse,
    scope::Scope,
    time::{Expiry, TickId, TickKind, WatchKind},
};
use tokio_util::sync::CancellationToken;

/// Ticks and timers for the application. The ticker crate implements it.
pub trait Clock: Send + Sync {
    /// Start a tick now. `tool` is the call it times; `label` is the frontend row text, `None` for no row.
    #[must_use]
    fn start(
        &self,
        kind: TickKind,
        owner: Scope,
        tool: Option<ToolId>,
        label: Option<Arc<str>>,
    ) -> TickId;
    /// Stop a tick and return how long it ran. `None` if already stopped.
    fn stop(&self, id: TickId) -> Option<Duration>;
    /// How long a tick has run. `None` if stopped.
    #[must_use]
    fn elapsed(&self, id: TickId) -> Option<Duration>;
    /// Stop every tick of `owner` (`Session` = all) and return the owner's own elapsed, or zero.
    /// Fires no token: the caller cancels its token tree first.
    fn stop_all(&self, owner: Scope) -> Duration;
    /// Start a tick with a hard and a stale timer. `timeout` from the model can lower the
    /// configured limit, never raise it. A spent timer fires `cancel`; the caller kills its work.
    #[must_use = "dropping the watch removes the tick and disarms its timers at once"]
    fn watch(
        &self,
        kind: WatchKind,
        owner: Scope,
        tool: Option<ToolId>,
        label: Option<Arc<str>>,
        timeout: Option<Duration>,
        cancel: CancellationToken,
    ) -> Box<dyn Watch>;
}

/// Handle a watched task holds. Dropping it stops the tick and disarms its timers without firing,
/// so an early return or a panic never leaves a timer armed.
pub trait Watch: Send {
    /// The watched tick.
    fn id(&self) -> TickId;
    /// Activity signal. Clone it into whatever reads the work's output.
    fn pulse(&self) -> Pulse;
    /// Why the timer fired the token. `None` if it did not.
    fn expired(&self) -> Option<Expiry>;
    /// Switch to another kind's budget, keeping start, token and model timeout. Used when a shell
    /// moves to the background. Takes effect at the next deadline check.
    fn reclassify(&mut self, kind: WatchKind);
    /// End the watch without firing and return how long it ran.
    fn finish(self: Box<Self>) -> Duration;
}
