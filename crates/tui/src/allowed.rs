//! What the user answered with "always" in this run.

use lazyrig_core::event::ApprovalRequest;

/// The calls that need no question any more. The agent knows them too, but a question can be on its way already when
/// the user allows the same call for another one.
#[derive(Default, Debug)]
pub(crate) struct Allowed(Vec<(Box<str>, Box<str>)>);

impl Allowed {
    /// The user said "always" to `request`.
    pub(crate) fn add(&mut self, request: &ApprovalRequest) {
        if let Some(always) = &request.always {
            self.0.push((request.tool.clone(), always.clone()));
        }
    }

    /// Whether an "always" covers this call.
    pub(crate) fn covers(&self, request: &ApprovalRequest) -> bool {
        request.always.as_ref().is_some_and(|always| {
            let mut all = self.0.iter();
            all.any(|(tool, allowed)| *tool == request.tool && allowed == always)
        })
    }
}
