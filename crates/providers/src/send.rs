//! One model call over HTTP: attempts, timeouts and the frame stream. A retry happens only before the
//! first text frame, so no text reaches the screen twice.

use std::time::{Duration, Instant};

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

/// Sends one attempt and waits at most `wait` for a 2xx head.
async fn open(
    http: &reqwest::Client,
    dialect: Dialect,
    req: &Request,
    retry: &Retry,
    wait: Duration,
) -> Result<Response, Failed> {
    let started = Instant::now();
    let send = http
        .post(&req.url)
        .headers(req.headers.clone())
        .body(req.body.clone())
        .send();
    let resp = match timeout(wait, send).await {
        Err(_) => {
            let err = http_error(&req.provider, None, "no reply in time", true, None);
            return Err(Failed::Retry(err, RetryReason::Timeout));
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

/// The stream is over: adds its last frames, and gives the error when the reply is not whole. `bytes` is the
/// text sent so far.
fn finish(
    decoder: &mut Decoder,
    digest: &mut DigestFilter,
    frames: &mut Vec<Frame>,
    mut bytes: usize,
) -> Option<ModelError> {
    let end = decoder.end(frames);
    digest.pass(frames);
    match end {
        // The decoder cannot count the text; the transport can.
        Err(ModelError::Truncated { .. }) => {
            if let Some(text) = digest.give_up() {
                bytes += text.len();
                frames.push(Frame::Text(text));
            }
            Some(ModelError::Truncated { bytes })
        }
        other => other.err(),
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
        let mut dropped = false;
        for attempt in 1..=attempts {
            let opened = Instant::now();
            let left = retry.request.saturating_sub(started.elapsed());
            // Only once: a model that thinks for long must get to answer.
            let droppable = !dropped && attempt < attempts;
            let wait = if droppable { left.min(retry.silence) } else { left };
            let failed = match open(&http, dialect, &req, &retry, wait).await {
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
                    let mut gap = if droppable {
                        retry.silence.saturating_sub(opened.elapsed())
                    } else {
                        retry.idle
                    };
                    loop {
                        let wait = std::mem::replace(&mut gap, retry.idle);
                        let stalled = match timeout(wait, body.next()).await {
                            Err(_) => RetryReason::Timeout,
                            Ok(Some(Err(_))) => RetryReason::Network,
                            Ok(None) => {
                                let broken = finish(&mut decoder, &mut digest, &mut frames, bytes);
                                for frame in frames.drain(..) {
                                    yield Ok(frame);
                                }
                                if let Some(e) = broken {
                                    yield Err(e);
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
            dropped |= reason == RetryReason::Timeout;
            let wait = backoff::delay(&retry, attempt, &err);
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
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

    use super::*;

    const REPLY: &str = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],",
        "\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}\n\n",
        "data: [DONE]\n\n",
    );

    const SILENCE: Duration = Duration::from_millis(200);

    fn fast() -> Retry {
        Retry {
            silence: SILENCE,
            base: Duration::from_millis(5),
            cap: Duration::from_millis(5),
            ..Retry::default()
        }
    }

    async fn collect(server: &MockServer) -> Vec<Result<Frame, ModelError>> {
        collect_from(server.uri()).await
    }

    async fn collect_from(url: String) -> Vec<Result<Frame, ModelError>> {
        let req = Request {
            provider: "test".parse().unwrap(),
            url,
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

    /// True when the call was dropped once for its silence, then gave the whole reply.
    fn dropped_once(items: &[Result<Frame, ModelError>]) -> bool {
        matches!(
            items,
            [
                Ok(Frame::Retrying {
                    attempt: 1,
                    reason: RetryReason::Timeout,
                    ..
                }),
                Ok(Frame::Text(_)),
                Ok(Frame::Usage(_)),
                Ok(Frame::Done(StopReason::End)),
            ]
        )
    }

    #[tokio::test]
    async fn a_silent_request_is_dropped_once_and_a_slow_model_still_answers() {
        let server = MockServer::start().await;
        // Every reply is slower than the silence, so a second drop would never get one.
        let slow = ResponseTemplate::new(200)
            .set_body_string(REPLY)
            .set_delay(SILENCE * 3);
        Mock::given(method("POST"))
            .respond_with(slow)
            .expect(2)
            .mount(&server)
            .await;

        let items = collect(&server).await;

        assert!(dropped_once(&items), "{items:?}");
    }

    #[tokio::test]
    async fn a_reply_with_a_head_and_no_body_is_dropped_too() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = async {
            let mut open = Vec::new();
            for body in ["", REPLY] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let _ = socket.read(&mut [0; 1024]).await.unwrap();
                let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", REPLY.len());
                socket.write_all((head + body).as_bytes()).await.unwrap();
                // A closed socket is a network error, not silence.
                open.push(socket);
            }
            open
        };

        let (_open, items) = tokio::join!(server, collect_from(url));

        assert!(dropped_once(&items), "{items:?}");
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
