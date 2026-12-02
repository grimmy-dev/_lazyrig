//! One model call over HTTP: attempts, timeouts and the frame stream. A retry happens only before the
//! first text frame, so no text reaches the screen twice.

use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::StreamExt;
use lazyrig_core::{
    prompt::{Frame, Retry, RetryReason},
    provider::Provider,
};
use lazyrig_ports::{FrameStream, ModelError};
use reqwest::{
    Response,
    header::{HeaderMap, RETRY_AFTER},
};
use tokio::time::{sleep, timeout};

use crate::{api::ProviderApi, backoff, sse::SseFramer};

/// Most bytes read from an error body.
pub(crate) const ERROR_BODY_MAX: usize = 64 << 10;
/// Most bytes of provider text kept in an error: it can echo the prompt into a log.
pub(crate) const DETAIL_MAX: usize = 512;

/// A ready request, built once per call.
pub(crate) struct Request {
    /// Provider that serves it.
    pub provider: Provider,
    /// Full endpoint URL.
    pub url: String,
    /// Headers sent on each attempt.
    pub headers: HeaderMap,
    /// Body sent on each attempt.
    pub body: Bytes,
}

/// How one attempt failed.
enum Failed {
    /// A later attempt may work.
    Retry(ModelError, RetryReason),
    /// Stop now.
    Fatal(ModelError),
}

/// An `Http` error with `detail` cut to `DETAIL_MAX` bytes.
pub(crate) fn http_error(
    provider: Provider,
    status: Option<u16>,
    detail: &str,
    retryable: bool,
) -> ModelError {
    ModelError::Http {
        provider,
        status,
        detail: cut(detail, DETAIL_MAX).into(),
        retryable,
        retry_after: None,
    }
}

/// `text` cut to at most `max` bytes, on a char boundary.
pub(crate) fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The `retry-after` header in seconds. The HTTP-date form is ignored.
pub(crate) fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let secs = headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(Duration::from_secs(secs))
}

/// Why a retryable status is retried.
fn reason_for(status: u16) -> RetryReason {
    match status {
        429 => RetryReason::RateLimit,
        503 | 529 => RetryReason::Overloaded,
        _ => RetryReason::Server,
    }
}

/// Reads at most `max` bytes of a body; a read error ends it early.
async fn capped(mut resp: Response, max: usize) -> Vec<u8> {
    let mut body = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        let room = max - body.len();
        body.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if body.len() == max {
            break;
        }
    }
    body
}

/// Sends one attempt and waits for a 2xx head within the time left of `retry.request`.
async fn open(
    http: &reqwest::Client,
    api: &dyn ProviderApi,
    req: &Request,
    retry: &Retry,
    started: Instant,
) -> Result<Response, Failed> {
    let left = retry.request.saturating_sub(started.elapsed());
    let send = http
        .post(&req.url)
        .headers(req.headers.clone())
        .body(req.body.clone())
        .send();
    let resp = match timeout(left, send).await {
        Err(_) => {
            let err = http_error(req.provider, None, "no reply in time", false);
            return Err(Failed::Fatal(err));
        }
        // `without_url`: the URL can hold a key.
        Ok(Err(e)) => {
            let err = http_error(req.provider, None, &e.without_url().to_string(), true);
            return Err(Failed::Retry(err, RetryReason::Network));
        }
        Ok(Ok(resp)) => resp,
    };
    if resp.status().is_success() {
        return Ok(resp);
    }
    let status = resp.status().as_u16();
    // Read the headers first: `capped` takes the response.
    let headers = resp.headers().clone();
    let body = timeout(retry.idle, capped(resp, ERROR_BODY_MAX))
        .await
        .unwrap_or_default();
    match api.decode_error(status, &headers, &body) {
        err @ ModelError::Http {
            retryable: true, ..
        } => Err(Failed::Retry(err, reason_for(status))),
        err => Err(Failed::Fatal(err)),
    }
}

/// Runs a call: attempts with backoff until the first text, then streams frames to the end.
pub(crate) fn run(
    http: reqwest::Client,
    api: &'static dyn ProviderApi,
    req: Request,
    retry: Retry,
) -> FrameStream<'static> {
    Box::pin(async_stream::stream! {
        let started = Instant::now();
        let attempts = retry.attempts.max(1);
        for attempt in 1..=attempts {
            let failed = match open(&http, api, &req, &retry, started).await {
                Err(failed) => failed,
                Ok(resp) => {
                    let mut sse = SseFramer::default();
                    let mut decoder = api.decoder();
                    let mut body = resp.bytes_stream();
                    let mut payloads = Vec::new();
                    let mut frames = Vec::new();
                    let mut sent_text = false;
                    let mut bytes = 0;
                    loop {
                        let stalled = match timeout(retry.idle, body.next()).await {
                            Err(_) => RetryReason::Timeout,
                            Ok(Some(Err(_))) => RetryReason::Network,
                            Ok(None) => {
                                let end = decoder.end(&mut frames);
                                for frame in frames.drain(..) {
                                    yield Ok(frame);
                                }
                                match end {
                                    // The decoder cannot count the text; the transport can.
                                    Err(ModelError::Truncated { .. }) => {
                                        yield Err(ModelError::Truncated { bytes });
                                    }
                                    Err(e) => yield Err(e),
                                    Ok(()) => {}
                                }
                                return;
                            }
                            Ok(Some(Ok(chunk))) => {
                                if let Err(e) = sse.push(&chunk, &mut payloads) {
                                    yield Err(e);
                                    return;
                                }
                                for payload in payloads.drain(..) {
                                    if let Err(e) = decoder.event(&payload, &mut frames) {
                                        yield Err(e);
                                        return;
                                    }
                                }
                                for frame in frames.drain(..) {
                                    if let Frame::Text(text) = &frame {
                                        sent_text = true;
                                        bytes += text.len();
                                    }
                                    yield Ok(frame);
                                }
                                continue;
                            }
                        };
                        if sent_text {
                            yield Err(ModelError::Truncated { bytes });
                            return;
                        }
                        let err = http_error(req.provider, None, "stream stalled before any text", true);
                        break Failed::Retry(err, stalled);
                    }
                }
            };

            let (err, reason) = match failed {
                Failed::Fatal(err) => {
                    yield Err(err);
                    return;
                }
                Failed::Retry(err, reason) => (err, reason),
            };
            let hint = match &err {
                ModelError::Http { retry_after, .. } => *retry_after,
                _ => None,
            };
            let wait = backoff::delay(&retry, attempt, hint);
            if attempt == attempts || !backoff::fits(wait, started, &retry) {
                yield Err(err);
                return;
            }
            tracing::debug!(attempt, ?reason, wait_ms = wait.as_millis(), "model attempt failed, retrying");
            yield Ok(Frame::Retrying { attempt, after: wait, reason });
            sleep(wait).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use lazyrig_core::prompt::{StopReason, UsageDelta};
    use lazyrig_ports::ModelCall;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

    use super::*;
    use crate::api::{Decoder, Encoded};

    /// Payload `t:<text>` is a text delta, `done` ends the step.
    struct TestApi;

    struct TestDecoder {
        done: bool,
    }

    impl ProviderApi for TestApi {
        fn encode(&self, _: &ModelCall<'_>) -> Result<Encoded, ModelError> {
            unreachable!("run takes an encoded request")
        }

        fn decoder(&self) -> Box<dyn Decoder> {
            Box::new(TestDecoder { done: false })
        }

        fn decode_error(&self, status: u16, headers: &HeaderMap, _: &[u8]) -> ModelError {
            let retryable = status == 429 || status >= 500;
            let mut err = http_error(Provider::Gemini, Some(status), "test", retryable);
            if let ModelError::Http {
                retry_after: slot, ..
            } = &mut err
            {
                *slot = retry_after(headers);
            }
            err
        }
    }

    impl Decoder for TestDecoder {
        fn event(&mut self, data: &[u8], out: &mut Vec<Frame>) -> Result<(), ModelError> {
            if data == b"done" {
                self.done = true;
                out.push(Frame::Usage(UsageDelta::default()));
                out.push(Frame::Done(StopReason::End));
            } else {
                let text = data.strip_prefix(b"t:").unwrap_or(data);
                out.push(Frame::Text(String::from_utf8_lossy(text).into()));
            }
            Ok(())
        }

        fn end(&mut self, _: &mut Vec<Frame>) -> Result<(), ModelError> {
            if self.done {
                Ok(())
            } else {
                Err(ModelError::Truncated { bytes: 0 })
            }
        }
    }

    fn fast() -> Retry {
        Retry {
            base: Duration::from_millis(5),
            cap: Duration::from_millis(5),
            ..Retry::default()
        }
    }

    async fn collect(server: &MockServer) -> Vec<Result<Frame, ModelError>> {
        let req = Request {
            provider: Provider::Gemini,
            url: server.uri(),
            headers: HeaderMap::new(),
            body: Bytes::new(),
        };
        run(reqwest::Client::new(), &TestApi, req, fast())
            .collect()
            .await
    }

    #[tokio::test]
    async fn retries_a_503_then_streams() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string("data: t:hi\n\ndata: done\n\n"),
            )
            .mount(&server)
            .await;

        let items = collect(&server).await;

        assert!(
            matches!(
                items.as_slice(),
                [
                    Ok(Frame::Retrying { attempt: 1, reason: RetryReason::Overloaded, .. }),
                    Ok(Frame::Text(text)),
                    Ok(Frame::Usage(_)),
                    Ok(Frame::Done(StopReason::End)),
                ] if &**text == "hi"
            ),
            "{items:?}"
        );
    }

    #[tokio::test]
    async fn a_stream_without_done_is_truncated() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string("data: t:hi\n\n"))
            .mount(&server)
            .await;

        let items = collect(&server).await;

        assert!(
            matches!(items.last(), Some(Err(ModelError::Truncated { bytes: 2 }))),
            "{items:?}"
        );
    }

    #[tokio::test]
    async fn a_400_is_not_retried() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(400))
            .expect(1)
            .mount(&server)
            .await;

        let items = collect(&server).await;

        assert!(
            matches!(
                items.as_slice(),
                [Err(ModelError::Http {
                    retryable: false,
                    ..
                })]
            ),
            "{items:?}"
        );
    }

    #[tokio::test]
    async fn a_long_retry_after_fails_at_once() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "3600"))
            .expect(1)
            .mount(&server)
            .await;

        let items = collect(&server).await;

        assert!(
            matches!(
                items.as_slice(),
                [Err(ModelError::Http {
                    status: Some(429),
                    ..
                })]
            ),
            "{items:?}"
        );
    }
}
