//! What the application needs from the outside, as traits over core types.

mod clock;
mod context;
mod credentials;
mod error;
mod ledger;
mod models;
mod settings;

pub use clock::{Clock, Watch};
pub use context::Context;
pub use credentials::{CredentialSource, Credentials, KeyFuture};
pub use error::{ContextError, LedgerError, ModelError};
pub use ledger::Ledger;
pub use models::{FrameStream, ModelCall, Models};
pub use settings::Settings;

#[cfg(test)]
mod tests {
    use super::*;

    // Compiling is the test: a generic method or an `impl Trait` return on any port breaks it.
    #[test]
    fn ports_are_object_safe() {
        fn take_all(
            _: &dyn Ledger,
            _: &mut dyn Context,
            _: &dyn Models,
            _: &dyn Settings,
            _: &dyn Credentials,
            _: &dyn CredentialSource,
            _: &dyn Clock,
        ) {
        }
        let _ = take_all;
    }
}
