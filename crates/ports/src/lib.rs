//! What the application needs from the outside, as traits over core types.

mod children;
mod clock;
mod context;
mod credentials;
mod error;
mod ledger;
mod mcp_secrets;
mod models;
mod settings;
mod tools;

pub use children::{Child, Children};
pub use clock::{Clock, Watch};
pub use context::{Context, FoldRequest};
pub use credentials::{CredentialSource, Credentials, KeyFuture};
pub use error::{ContextError, LedgerError, ModelError, NotSaved};
pub use ledger::Ledger;
pub use mcp_secrets::McpSecrets;
pub use models::{FrameStream, ModelCall, Models};
pub use settings::{Limits, Settings};
pub use tools::{
    Background, NamedFuture, PrepareFuture, PreparedCall, Stops, ToolFuture, ToolOutput, ToolRunner,
};

#[cfg(test)]
mod tests {
    use super::*;

    // Compiling is the test: a generic method or an `impl Trait` return on any port breaks it.
    #[test]
    fn ports_are_object_safe() {
        fn take_scoped(_: &dyn Ledger, _: &dyn ToolRunner) {}
        fn take_all(
            _: &mut dyn Context,
            _: &dyn Models,
            _: &dyn Settings,
            _: &dyn Credentials,
            _: &dyn CredentialSource,
            _: &dyn Clock,
        ) {
        }
        let _ = (take_scoped, take_all);
    }
}
