//! The `chat-completions` dialect: `POST {base_url}/chat/completions`, streamed as SSE chunks of JSON.

use std::borrow::Cow;

use bytes::Bytes;
use lazyrig_core::{
    event::CredError,
    prompt::{Frame, Msg, Part, StopReason, UsageDelta},
    provider::{Effort, ProviderName, ProviderRecord},
};
use lazyrig_ports::{ModelCall, ModelError};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};

use crate::{error::http_error, send::Request};

/// Endpoint path under `base_url`.
const PATH: &str = "/chat/completions";
/// Model list path under `base_url`.
const MODELS_PATH: &str = "/models";
/// The payload that ends the stream.
const DONE: &[u8] = b"[DONE]";

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    messages: Vec<Message<'a>>,
    stream: bool,
    stream_options: StreamOptions,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'static str>,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct Message<'a> {
    role: &'static str,
    content: Cow<'a, str>,
}

/// Builds the POST for `call`: URL and JSON body. The key header comes later, from `authorize`.
pub(super) fn encode(call: &ModelCall<'_>) -> Result<Request, ModelError> {
    let body = Body {
        model: call.model,
        messages: call.messages.iter().map(message).collect(),
        stream: true,
        stream_options: StreamOptions {
            include_usage: true,
        },
        max_tokens: call.generation.max_output,
        temperature: call.generation.temperature,
        reasoning_effort: effort(call.generation.effort),
    };
    let body = serde_json::to_vec(&body)
        .map_err(|_| ModelError::Decode("request body did not encode".into()))?;

    let mut headers = HeaderMap::with_capacity(3);
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));

    Ok(Request {
        provider: call.provider.name.clone(),
        url: endpoint(call.provider, PATH),
        headers,
        body: Bytes::from(body),
    })
}

pub(super) fn models_url(record: &ProviderRecord) -> String {
    endpoint(record, MODELS_PATH)
}

/// `path` under the provider's `base_url`.
fn endpoint(record: &ProviderRecord, path: &str) -> String {
    format!("{}{path}", record.base_url.trim_end_matches('/'))
}

/// Adds `Authorization: Bearer <key>`, marked sensitive so no debug print shows it.
pub(super) fn authorize(
    provider: &ProviderName,
    headers: &mut HeaderMap,
    key: &str,
) -> Result<(), ModelError> {
    let mut auth =
        HeaderValue::try_from(format!("Bearer {key}")).map_err(|_| ModelError::Credential {
            provider: provider.clone(),
            kind: CredError::Unreadable,
        })?;
    auth.set_sensitive(true);
    headers.insert(AUTHORIZATION, auth);
    Ok(())
}

/// One message; parts join into one string, borrowed when there is one part.
fn message(msg: &Msg) -> Message<'_> {
    let (role, parts) = match msg {
        Msg::User(parts) => ("user", parts),
        Msg::Assistant(parts) => ("assistant", parts),
    };
    let content = match parts.as_slice() {
        [Part::Text { text }] => Cow::Borrowed(text.as_str()),
        parts => Cow::Owned(
            parts
                .iter()
                .map(|Part::Text { text }| text.as_str())
                .collect(),
        ),
    };
    Message { role, content }
}

/// `Medium` is the provider default, so it is not sent.
fn effort(effort: Effort) -> Option<&'static str> {
    match effort {
        Effort::Low => Some("low"),
        Effort::Medium => None,
        Effort::High | Effort::XHigh | Effort::Max => Some("high"),
    }
}

#[derive(Deserialize)]
struct Chunk<'a> {
    #[serde(default, borrow)]
    choices: Vec<Choice<'a>>,
    usage: Option<WireUsage>,
    #[serde(borrow)]
    error: Option<WireError<'a>>,
}

#[derive(Deserialize)]
struct Choice<'a> {
    #[serde(borrow)]
    delta: Option<Delta<'a>>,
    #[serde(borrow)]
    finish_reason: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct Delta<'a> {
    #[serde(borrow)]
    content: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct WireUsage {
    prompt_tokens: Option<u32>,
    completion_tokens: Option<u32>,
    prompt_tokens_details: Option<Details>,
}

#[derive(Deserialize)]
struct Details {
    cached_tokens: Option<u32>,
}

#[derive(Deserialize)]
struct WireError<'a> {
    #[serde(borrow)]
    message: Option<Cow<'a, str>>,
    code: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Envelope {
    error: OwnedError,
}

#[derive(Deserialize)]
struct OwnedError {
    message: Option<String>,
}

/// Stream state of one attempt. The stop reason and usage are held until the stream ends.
pub(crate) struct Decoder {
    provider: ProviderName,
    stop: Option<StopReason>,
    usage: Option<UsageDelta>,
    done: bool,
}

impl Decoder {
    pub(super) fn new(provider: ProviderName) -> Self {
        Self {
            provider,
            stop: None,
            usage: None,
            done: false,
        }
    }

    pub(super) fn event(&mut self, data: &[u8], out: &mut Vec<Frame>) -> Result<(), ModelError> {
        if self.done {
            return Ok(());
        }
        if data == DONE {
            self.finish(out);
            return Ok(());
        }
        // The serde message can quote the payload, so only its kind and column are kept.
        let chunk: Chunk<'_> = serde_json::from_slice(data).map_err(|e| {
            ModelError::Decode(
                format!("bad chunk: {:?} at column {}", e.classify(), e.column()).into(),
            )
        })?;
        if let Some(err) = chunk.error {
            let status = err
                .code
                .and_then(|code| code.as_u64())
                .and_then(|code| u16::try_from(code).ok())
                .filter(|code| (100..=599).contains(code));
            let message = err.message.as_deref().unwrap_or("error in stream");
            return Err(http_error(&self.provider, status, message, false, None));
        }
        if let Some(usage) = chunk.usage {
            self.usage = Some(usage_delta(&usage));
        }
        if let Some(choice) = chunk.choices.into_iter().next() {
            if let Some(text) = choice.delta.and_then(|d| d.content)
                && !text.is_empty()
            {
                out.push(Frame::Text(text.into()));
            }
            if let Some(reason) = choice.finish_reason {
                self.stop = Some(stop_reason(&reason));
            }
        }
        Ok(())
    }

    pub(super) fn end(&mut self, out: &mut Vec<Frame>) -> Result<(), ModelError> {
        if self.done {
            return Ok(());
        }
        // Some servers close after the finish chunk and send no `[DONE]`.
        if self.stop.is_some() {
            self.finish(out);
            return Ok(());
        }
        Err(ModelError::Truncated { bytes: 0 })
    }

    fn finish(&mut self, out: &mut Vec<Frame>) {
        if let Some(usage) = self.usage.take() {
            out.push(Frame::Usage(usage));
        }
        out.push(Frame::Done(self.stop.unwrap_or(StopReason::End)));
        self.done = true;
    }
}

fn usage_delta(usage: &WireUsage) -> UsageDelta {
    let prompt = usage.prompt_tokens.unwrap_or(0);
    let cached = usage
        .prompt_tokens_details
        .as_ref()
        .and_then(|d| d.cached_tokens)
        .unwrap_or(0);
    UsageDelta {
        input: prompt.saturating_sub(cached),
        output: usage.completion_tokens.unwrap_or(0),
        cache_read: cached,
        cache_write: 0,
    }
}

fn stop_reason(reason: &str) -> StopReason {
    match reason {
        "length" => StopReason::MaxTokens,
        "content_filter" => StopReason::Refusal,
        _ => StopReason::End,
    }
}

/// The provider's message from an error body: `{"error":{"message"}}` or a one-item array of it.
pub(super) fn error_message(body: &[u8]) -> Option<String> {
    // Serde also reads a struct from an array, so the shape is picked by the first byte.
    let first = body.iter().find(|b| !b.is_ascii_whitespace())?;
    let envelope = if *first == b'[' {
        serde_json::from_slice::<Vec<Envelope>>(body)
            .ok()?
            .into_iter()
            .next()?
    } else {
        serde_json::from_slice::<Envelope>(body).ok()?
    };
    envelope.error.message
}

#[cfg(test)]
mod tests {
    use lazyrig_core::provider::{Dialect, Generation};

    use super::*;

    fn gemini() -> ProviderName {
        "gemini".parse().unwrap()
    }

    fn decode(payloads: &[&str]) -> (Vec<Frame>, Result<(), ModelError>) {
        let mut decoder = Decoder::new(gemini());
        let mut out = Vec::new();
        for payload in payloads {
            if let Err(e) = decoder.event(payload.as_bytes(), &mut out) {
                return (out, Err(e));
            }
        }
        let end = decoder.end(&mut out);
        (out, end)
    }

    #[test]
    fn encode_builds_the_request() {
        let record = ProviderRecord {
            name: gemini(),
            dialect: Dialect::ChatCompletions,
            base_url: "https://x.test/v1/".into(),
        };
        let messages = [
            Msg::User(vec![Part::Text { text: "hi".into() }]),
            Msg::Assistant(vec![
                Part::Text { text: "a".into() },
                Part::Text { text: "b".into() },
            ]),
        ];
        let call = ModelCall {
            provider: &record,
            model: "m1",
            messages: &messages,
            generation: Generation {
                effort: Effort::High,
                max_output: 100,
                temperature: Some(0.5),
            },
        };

        let mut req = encode(&call).unwrap();
        authorize(&record.name, &mut req.headers, "k").unwrap();

        assert_eq!(req.url, "https://x.test/v1/chat/completions");
        assert!(req.headers[AUTHORIZATION].is_sensitive());
        assert_eq!(req.headers[AUTHORIZATION], "Bearer k");
        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "model": "m1",
                "messages": [
                    { "role": "user", "content": "hi" },
                    { "role": "assistant", "content": "ab" }
                ],
                "stream": true,
                "stream_options": { "include_usage": true },
                "max_tokens": 100,
                "temperature": 0.5,
                "reasoning_effort": "high"
            })
        );
    }

    #[test]
    fn a_stream_decodes_in_order() {
        let (frames, end) = decode(&[
            r#"{"choices":[{"delta":{"role":"assistant","content":"say \"hi\""}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":5,"prompt_tokens_details":{"cached_tokens":4}}}"#,
            "[DONE]",
        ]);

        end.unwrap();
        assert_eq!(
            frames,
            [
                Frame::Text("say \"hi\"".into()),
                Frame::Usage(UsageDelta {
                    input: 8,
                    output: 5,
                    cache_read: 4,
                    cache_write: 0
                }),
                Frame::Done(StopReason::MaxTokens),
            ]
        );
    }

    #[test]
    fn the_end_needs_a_finish() {
        let (frames, end) = decode(&[r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#]);
        end.unwrap();
        assert_eq!(frames, [Frame::Done(StopReason::End)]);

        let (_, end) = decode(&[r#"{"choices":[{"delta":{"content":"par"}}]}"#]);
        assert!(matches!(end, Err(ModelError::Truncated { .. })), "{end:?}");

        let (_, end) = decode(&[r#"{"error":{"message":"upstream down","code":502}}"#]);
        assert!(
            matches!(&end, Err(ModelError::Http { status: Some(502), retryable: false, detail, .. }) if &**detail == "upstream down"),
            "{end:?}"
        );
    }

    #[test]
    fn error_bodies_give_the_message() {
        assert_eq!(
            error_message(br#"{"error":{"message":"bad model","type":"x"}}"#).as_deref(),
            Some("bad model")
        );
        assert_eq!(
            error_message(br#"[{"error":{"code":429,"message":"quota"}}]"#).as_deref(),
            Some("quota")
        );
        assert_eq!(error_message(b"<html>"), None);
    }
}
