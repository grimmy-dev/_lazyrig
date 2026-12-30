//! One model call over HTTP: attempts, timeouts and the frame stream. A retry happens only before the
//! first text frame, so no text reaches the screen twice.

use std::time::Instant;

use bytes::Bytes;
use futures_util::StreamExt;
use lazyrig_core::{
    prompt::{Frame, Retry, RetryReason},
    provider::{Dialect, ProviderName},
};
use lazyrig_ports::{FrameStream, ModelError};
use reqwest::{Response, header::HeaderMap};
use tokio::time::{sleep, timeout};

use crate::{
    backoff,
    dialect::{self, Decoder},
    digest::DigestFilter,
    error::http_error,
    sse::SseFramer,
};

/// Most bytes read from an error body.
pub(crate) const ERROR_BODY_MAX: usize = 64 << 10;

/// A ready request, built once per call.
pub(crate) struct Request {
    /// Provider that serves it.
    pub provider: ProviderName,
    /// Full endpoint URL.
    pub url: String,
    /// Headers sent on each attempt.
    pub headers: HeaderMap,
    /// Body sent on each attempt. A clone is a refcount bump.
    pub body: Bytes,
}

/// How one attempt failed.
enum Failed {
    /// A later attempt may work.
    Retry(ModelError, RetryReason),
    /// Stop now.
    Fatal(ModelError),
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
    dialect: Dialect,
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
            let err = http_error(&req.provider, None, "no reply in time", false, None);
            return Err(Failed::Fatal(err));
        }
        // `without_url`: the URL can hold a key.
        Ok(Err(e)) => {
            let detail = e.without_url().to_string();
            let err = http_error(&req.provider, None, &detail, true, None);
            return Err(Failed::Retry(err, RetryReason::Network));
        }
        Ok(Ok(resp)) => resp,
    };
    let status = resp.status().as_u16();
    tracing::debug!(status, version = ?resp.version(), after = ?started.elapsed(), "reply head");
    if resp.status().is_success() {
        return Ok(resp);
    }
    // Read the headers first: `capped` takes the response.
    let headers = resp.headers().clone();
    let body = timeout(retry.idle, capped(resp, ERROR_BODY_MAX))
        .await
        .unwrap_or_default();
    match dialect::decode_error(dialect, &req.provider, status, &headers, &body) {
        err @ ModelError::Http {
            retryable: true, ..
        } => Err(Failed::Retry(err, reason_for(status))),
        err => Err(Failed::Fatal(err)),
    }
}

/// Runs a call: attempts with backoff until the first text, then streams frames to the end.
pub(crate) fn run(
    http: reqwest::Client,
    dialect: Dialect,
    req: Request,
    retry: Retry,
) -> FrameStream<'static> {
    Box::pin(async_stream::stream! {
        let started = Instant::now();
        let attempts = retry.attempts.max(1);
        for attempt in 1..=attempts {
            let failed = match open(&http, dialect, &req, &retry, started).await {
                Err(failed) => failed,
                Ok(resp) => {
                    let mut sse = SseFramer::default();
                    let mut decoder = Decoder::new(dialect, req.provider.clone());
                    let mut body = resp.bytes_stream();
                    let mut payloads = Vec::new();
                    let mut frames = Vec::new();
                    let mut digest = DigestFilter::default();
                    let mut sent_text = false;
                    let mut bytes = 0;
                    loop {
                        let stalled = match timeout(retry.idle, body.next()).await {
                            Err(_) => RetryReason::Timeout,
                            Ok(Some(Err(_))) => RetryReason::Network,
                            Ok(None) => {
                                let end = decoder.end(&mut frames);
                                digest.pass(&mut frames);
                                for frame in frames.drain(..) {
                                    yield Ok(frame);
                                }
                                match end {
                                    // The decoder cannot count the text; the transport can.
                                    Err(ModelError::Truncated { .. }) => {
                                        if let Some(text) = digest.give_up() {
                                            bytes += text.len();
                                            yield Ok(Frame::Text(text));
                                        }
                                        yield Err(ModelError::Truncated { bytes });
                                    }
                                    Err(e) => yield Err(e),
                                    Ok(()) => {}
                                }
                                return;
                            }
                            Ok(Some(Ok(chunk))) => {
                                // Bad data ends the reply, but what came before it still goes out.
                                let mut broken = sse.push(&chunk, &mut payloads).err();
                                for payload in payloads.drain(..) {
                                    if let Err(e) = decoder.event(&payload, &mut frames) {
                                        broken = Some(e);
                                        break;
                                    }
                                }
                                digest.pass(&mut frames);
                                if broken.is_some() {
                                    frames.extend(digest.give_up().map(Frame::Text));
                                }
                                for frame in frames.drain(..) {
                                    if let Frame::Text(text) = &frame {
                                        sent_text = true;
                                        bytes += text.len();
                                    }
                                    yield Ok(frame);
                                }
                                if let Some(e) = broken {
                                    yield Err(e);
                                    return;
                                }
                                continue;
                            }
                        };
                        if sent_text {
                            if let Some(text) = digest.give_up() {
                                bytes += text.len();
                                yield Ok(Frame::Text(text));
                            }
                            yield Err(ModelError::Truncated { bytes });
                            return;
                        }
                        let detail = "stream stalled before any text";
                        break Failed::Retry(http_error(&req.provider, None, detail, true, None), stalled);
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
            tracing::warn!(attempt, ?reason, ?wait, "model attempt failed, retrying");
            yield Ok(Frame::Retrying { attempt, after: wait, reason });
            sleep(wait).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use lazyrig_core::prompt::StopReason;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

    use super::*;

    const REPLY: &str = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],",
        "\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}\n\n",
        "data: [DONE]\n\n",
    );

    fn fast() -> Retry {
        Retry {
            base: Duration::from_millis(5),
            cap: Duration::from_millis(5),
            ..Retry::default()
        }
    }

    async fn collect(server: &MockServer) -> Vec<Result<Frame, ModelError>> {
        let req = Request {
            provider: "test".parse().unwrap(),
            url: server.uri(),
            headers: HeaderMap::new(),
            body: Bytes::new(),
        };
        run(
            reqwest::Client::new(),
            Dialect::ChatCompletions,
            req,
            fast(),
        )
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
            .respond_with(ResponseTemplate::new(200).set_body_string(REPLY))
            .mount(&server)
            .await;

        let items = collect(&server).await;

        assert!(
            matches!(
                items.as_slice(),
                [
                    Ok(Frame::Retrying {
                        attempt: 1,
                        reason: RetryReason::Overloaded,
                        ..
                    }),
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
        let body = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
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

    #[tokio::test]
    async fn text_held_for_a_digest_comes_out_before_an_error() {
        let start = "data: {\"choices\":[{\"delta\":{\"content\":\"answer ¤x\"}}]}\n\n";
        // Bad data, and a stream that just ends.
        for end in ["data: not json\n\n", ""] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(200).set_body_string(format!("{start}{end}")))
                .mount(&server)
                .await;
            let got = collect(&server).await;
            let text: String = got
                .iter()
                .filter_map(|frame| match frame {
                    Ok(Frame::Text(text)) => Some(&**text),
                    _ => None,
                })
                .collect();
            assert_eq!(text, "answer ¤x", "{end}");
            assert!(got.last().unwrap().is_err(), "{end}");
        }
    }
}
