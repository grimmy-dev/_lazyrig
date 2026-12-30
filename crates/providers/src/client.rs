//! The `Models` port over HTTP: request, key, then the transport.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::{StreamExt, stream};
use lazyrig_core::{
    prompt::{Frame, Retry},
    provider::{ProviderName, ProviderRecord},
    secret::Secret,
};
use lazyrig_ports::{Credentials, FrameStream, ModelCall, ModelError, Models};

use reqwest::header::HeaderMap;

use crate::{dialect, error::http_error, send};

/// Longest wait for a key check.
const CHECK_MAX: Duration = Duration::from_secs(15);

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

    /// Asks `provider` for its model list with `key`. A provider with a public list accepts any key.
    ///
    /// # Errors
    /// [`ModelError::Auth`] when the provider refuses the key; `Http` when the check got no answer.
    pub async fn check_key(
        &self,
        provider: &ProviderRecord,
        key: &Secret,
    ) -> Result<(), ModelError> {
        let mut headers = HeaderMap::with_capacity(1);
        dialect::authorize(provider.dialect, &provider.name, &mut headers, key.expose())?;
        let sent = self
            .http
            .get(dialect::models_url(provider))
            .headers(headers)
            .timeout(CHECK_MAX)
            .send()
            .await;
        let resp = sent.map_err(|e| {
            let detail = e.without_url().to_string();
            http_error(&provider.name, None, &detail, true, None)
        })?;
        match resp.status().as_u16() {
            200..=299 => Ok(()),
            // Gemini answers a bad key with 400. A 403 is no refusal: a restricted key can lack only this list.
            status @ (400 | 401) => Err(ModelError::Auth {
                provider: provider.name.clone(),
                status,
            }),
            status => {
                let detail = "no model list";
                Err(http_error(
                    &provider.name,
                    Some(status),
                    detail,
                    false,
                    None,
                ))
            }
        }
    }
}

/// The log line of one request. Written on drop, so a request that is stopped halfway has one too.
struct RequestLog {
    provider: ProviderName,
    model: Box<str>,
    started: Instant,
    /// Time to get the key.
    key: Option<Duration>,
    /// Time to the first text, key and retries included.
    first_text: Option<Duration>,
    retries: u8,
    outcome: &'static str,
}

impl RequestLog {
    fn see(&mut self, item: &Result<Frame, ModelError>) {
        match item {
            Ok(Frame::Text(_)) if self.first_text.is_none() => {
                self.first_text = Some(self.started.elapsed());
            }
            Ok(Frame::Retrying { .. }) => self.retries += 1,
            Ok(Frame::Done(_)) => self.outcome = "done",
            Ok(_) => {}
            Err(e) => self.outcome = kind(e),
        }
    }
}

impl Drop for RequestLog {
    fn drop(&mut self) {
        tracing::info!(
            provider = %self.provider,
            model = &*self.model,
            outcome = self.outcome,
            key = ?self.key.unwrap_or_default(),
            first_text = ?self.first_text.unwrap_or_default(),
            took = ?self.started.elapsed(),
            retries = self.retries,
            "model request"
        );
    }
}

/// One word for an error. Its detail stays out: a provider can echo the prompt in it.
fn kind(err: &ModelError) -> &'static str {
    match err {
        ModelError::Auth { .. } => "auth",
        ModelError::Credential { .. } => "credential",
        ModelError::Http { .. } => "http",
        ModelError::Truncated { .. } => "truncated",
        ModelError::Decode(_) => "decode",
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
        let model = call.model.into();
        Box::pin(async_stream::stream! {
            let mut log = RequestLog {
                provider: req.provider.clone(),
                model,
                started: Instant::now(),
                key: None,
                first_text: None,
                retries: 0,
                outcome: "stopped",
            };
            let key = match source.value().await {
                Ok(key) => key,
                Err(kind) => {
                    log.outcome = "credential";
                    yield Err(ModelError::Credential { provider: req.provider.clone(), kind });
                    return;
                }
            };
            log.key = Some(log.started.elapsed());
            if let Err(err) = dialect::authorize(dialect, &req.provider, &mut req.headers, key.expose()) {
                log.outcome = kind(&err);
                yield Err(err);
                return;
            }
            // From here the key lives in the sensitive header only.
            drop(key);
            let mut frames = send::run(http, dialect, req, retry);
            while let Some(item) = frames.next().await {
                log.see(&item);
                yield item;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use lazyrig_core::{
        event::CredError,
        prompt::StopReason,
        provider::{Dialect, Generation},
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

    fn record(server: &MockServer) -> ProviderRecord {
        ProviderRecord {
            name: "test".parse().unwrap(),
            dialect: Dialect::ChatCompletions,
            base_url: server.uri().into(),
        }
    }

    /// Calls a provider at `server` with an empty conversation.
    async fn call(server: &MockServer, keys: Keys) -> Vec<Result<Frame, ModelError>> {
        let record = record(server);
        let client = Client::new(Arc::new(keys), Retry::default()).unwrap();
        let call = ModelCall {
            provider: &record,
            model: "m1",
            system: "",
            messages: &[],
            tools: &[],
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
    #[tokio::test]
    async fn a_key_check_tells_refused_from_unanswered() {
        let server = MockServer::start().await;
        for (key, status) in [("good", 200), ("bad", 400), ("limited", 403), ("lost", 404)] {
            Mock::given(method("GET"))
                .and(path("/models"))
                .and(header("authorization", format!("Bearer {key}")))
                .respond_with(ResponseTemplate::new(status))
                .mount(&server)
                .await;
        }
        let client = Client::new(Arc::new(Keys(None)), Retry::default()).unwrap();
        let record = record(&server);
        let check = async |key: &str| {
            client
                .check_key(&record, &Secret::new(key.to_owned()))
                .await
        };

        assert!(check("good").await.is_ok());
        assert!(matches!(check("bad").await, Err(ModelError::Auth { .. })));
        for unanswered in ["limited", "lost"] {
            let result = check(unanswered).await;
            assert!(matches!(result, Err(ModelError::Http { .. })), "{result:?}");
        }
    }
}
