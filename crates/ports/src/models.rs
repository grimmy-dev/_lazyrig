//! One model step, as a stream of frames.

use std::pin::Pin;

use futures_core::Stream;
use lazyrig_core::{
    prompt::{Frame, Msg, ToolDef},
    provider::{Generation, ProviderRecord},
};

use crate::ModelError;

/// The frames of one step. Boxed so `Models` stays object safe: one box per step, against
/// thousands of frames.
pub type FrameStream<'a> = Pin<Box<dyn Stream<Item = Result<Frame, ModelError>> + Send + 'a>>;

/// Everything one step needs, borrowed from the turn.
pub struct ModelCall<'a> {
    /// Provider to call, as the turn read it at its start.
    pub provider: &'a ProviderRecord,
    /// Bare model id.
    pub model: &'a str,
    /// Instructions that stand before the conversation. Empty for none.
    pub system: &'a str,
    /// The conversation so far.
    pub messages: &'a [Msg],
    /// Tools the model may call.
    pub tools: &'a [ToolDef],
    /// Knobs for the call.
    pub generation: Generation,
}

/// The model endpoint. The providers crate implements it.
pub trait Models: Send + Sync {
    /// Run one step. Frames arrive in model order and end with `Usage`, then `Done`.
    /// Encode the request before returning: the stream must not borrow the call.
    fn send(&self, call: ModelCall<'_>) -> FrameStream<'_>;
}
