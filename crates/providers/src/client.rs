//! The `Models` port over HTTP: request, key, then the transport.

use std::sync::Arc;

use futures_util::{StreamExt, stream};
use lazyrig_core::prompt::Retry;
use lazyrig_ports::{Credentials, FrameStream, ModelCall, ModelError, Models};

use crate::{dialect, send};

/// Calls any provider over one shared connection pool.
pub struct Client {
    http: reqwest::Client,
    creds: Arc<dyn Credentials>,
    retry: Retry,
}

impl Client {
    /// Builds the client; no request is sent yet.
    ///
    /// # Errors
    /// Fails when the TLS backend does not start.
    pub fn new(creds: Arc<dyn Credentials>, retry: Retry) -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder().build()?;
        Ok(Self { http, creds, retry })
    }
}

impl Models for Client {
    fn send(&self, call: ModelCall<'_>) -> FrameStream<'_> {
        let mut req = match dialect::encode(&call) {
            Ok(req) => req,
            Err(err) => return Box::pin(stream::iter([Err(err)])),
        };
        let source = self.creds.source(&call.provider.name);
        let (http, dialect, retry) = (self.http.clone(), call.provider.dialect, self.retry);
        Box::pin(async_stream::stream! {
            let key = match source.value().await {
                Ok(key) => key,
                Err(kind) => {
                    yield Err(ModelError::Credential { provider: req.provider.clone(), kind });
                    return;
                }
            };
            if let Err(err) = dialect::authorize(dialect, &req.provider, &mut req.headers, key.expose()) {
                yield Err(err);
                return;
            }
            // From here the key lives in the sensitive header only.
            drop(key);
            let mut frames = send::run(http, dialect, req, retry);
            while let Some(item) = frames.next().await {
                yield item;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use lazyrig_core::{
        event::CredError,
        prompt::{Frame, StopReason},
        provider::{Dialect, Generation, ProviderName, ProviderRecord},
        secret::Secret,
    };
    use lazyrig_ports::{CredentialSource, KeyFuture};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path},
    };

    use super::*;

    const REPLY: &str = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );

    #[derive(Clone, Copy)]
    struct Keys(Option<&'static str>);

    impl Credentials for Keys {
        fn source(&self, _: &ProviderName) -> Arc<dyn CredentialSource> {
            Arc::new(*self)
        }
    }

    impl CredentialSource for Keys {
        fn value(&self) -> KeyFuture<'_> {
            let key = self
                .0
                .map(|k| Arc::new(Secret::new(k.to_owned())))
                .ok_or(CredError::Missing);
            Box::pin(async move { key })
        }
    }

    /// Calls a provider at `server` with an empty conversation.
    async fn call(server: &MockServer, keys: Keys) -> Vec<Result<Frame, ModelError>> {
        let record = ProviderRecord {
            name: "test".parse().unwrap(),
            dialect: Dialect::ChatCompletions,
            base_url: server.uri().into(),
        };
        let client = Client::new(Arc::new(keys), Retry::default()).unwrap();
        let call = ModelCall {
            provider: &record,
            model: "m1",
            messages: &[],
            generation: Generation::default(),
        };
        client.send(call).collect().await
    }

    #[tokio::test]
    async fn sends_with_the_key_and_streams_the_reply() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .and(header("authorization", "Bearer k"))
            .respond_with(ResponseTemplate::new(200).set_body_string(REPLY))
            .expect(1)
            .mount(&server)
            .await;

        let items = call(&server, Keys(Some("k"))).await;

        assert!(
            matches!(
                items.as_slice(),
                [Ok(Frame::Text(text)), Ok(Frame::Done(StopReason::End))] if &**text == "hi"
            ),
            "{items:?}"
        );
    }

    #[tokio::test]
    async fn a_missing_key_sends_nothing() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;

        let items = call(&server, Keys(None)).await;
        assert!(
            matches!(
                items.as_slice(),
                [Err(ModelError::Credential {
                    kind: CredError::Missing,
                    ..
                })]
            ),
            "{items:?}"
        );
    }
}
